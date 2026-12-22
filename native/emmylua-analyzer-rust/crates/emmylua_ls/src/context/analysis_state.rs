//! # AnalysisState — shared analysis state protected by a read-write lock
//!
//! Reads are served directly from the live `EmmyLuaAnalysis` under a
//! read lock; writes take the write lock exclusively. We do not clone the whole
//! analysis to run queries.

use std::sync::{Arc, RwLock, RwLockReadGuard};
use tokio::sync::Semaphore;

use emmylua_code_analysis::EmmyLuaAnalysis;

use crate::context::{RequestOutcome, workspace_diagnostics_enabled};

pub struct AnalysisState {
    inner: Arc<RwLock<EmmyLuaAnalysis>>,
    blocking_permits: Arc<Semaphore>,
    /// Separate, smaller pool for whole-workspace work (IntelliJ-EmmyLua): with
    /// one shared pool, workspace diagnostics keep every permit busy and each
    /// editor request (highlighting, hover, completion) waits behind them.
    background_permits: Arc<Semaphore>,
    gate: Arc<tokio::sync::RwLock<()>>,
    /// IntelliJ-EmmyLua: documents open in the editor. Their syntax trees, flow
    /// trees and use sites are kept when caches are released: switching back to
    /// a tab re-requests highlighting, and rebuilding them made it flash.
    open_files: std::sync::Mutex<std::collections::HashSet<lsp_types::Uri>>,
    /// IntelliJ-EmmyLua: counts the writes to the analysis. A result computed
    /// at one revision is still right while the revision stays the same.
    revision: Arc<std::sync::atomic::AtomicU64>,
    /// IntelliJ-EmmyLua: the last semantic tokens of each open document, with
    /// the revision they were computed at (see `on_semantic_token_handler`).
    semantic_tokens: std::sync::Mutex<
        std::collections::HashMap<lsp_types::Uri, (u64, lsp_types::SemanticTokensResult)>,
    >,
    /// IntelliJ-EmmyLua: document changes received but not applied yet (see
    /// `wait_for_queued_updates`).
    queued_updates: std::sync::atomic::AtomicUsize,
    updates_applied: tokio::sync::Notify,
    /// IntelliJ-EmmyLua: a task that releases the trees a search parsed is waiting.
    release_pending: std::sync::atomic::AtomicBool,
}

/// Source size of re-parsed files that is worth releasing: their trees take some 50 MB.
const REBUILT_TREES_LIMIT: usize = 2 << 20;

/// How long re-parsed trees are kept for the next search.
const REBUILT_TREES_KEPT: std::time::Duration = std::time::Duration::from_secs(10);

impl AnalysisState {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new({
                let mut analysis = EmmyLuaAnalysis::new();
                // IntelliJ-EmmyLua: typing in a widely required module leaves
                // dependents' reference tables for `flush_stale_references`.
                analysis.db.set_defer_dependent_references(true);
                analysis
            })),
            gate: Arc::new(tokio::sync::RwLock::new(())),
            blocking_permits: Arc::new(Semaphore::new(Self::analysis_parallelism())),
            background_permits: Arc::new(Semaphore::new(Self::background_parallelism())),
            open_files: Default::default(),
            revision: Default::default(),
            semantic_tokens: Default::default(),
            queued_updates: Default::default(),
            updates_applied: tokio::sync::Notify::new(),
            release_pending: Default::default(),
        }
    }

    /// IntelliJ-EmmyLua: searching the workspace (references, rename) parses the files that
    /// mention the name again. Called after every request; when their trees have added up,
    /// they are released a little later. A workspace diagnosis releases its own as it goes.
    pub fn release_rebuilt_trees_later(self: &Arc<Self>) {
        use std::sync::atomic::Ordering;
        let Ok(analysis) = self.inner.try_read() else {
            return;
        };
        if analysis.db.rebuilt_tree_bytes() < REBUILT_TREES_LIMIT
            || workspace_diagnostics_enabled()
            || self.release_pending.swap(true, Ordering::AcqRel)
        {
            return;
        }
        let state = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(REBUILT_TREES_KEPT).await;
            state.release_pending.store(false, Ordering::Release);
            state.release_file_caches(true).await;
        });
    }

    pub fn set_file_open(&self, uri: &lsp_types::Uri, open: bool) {
        let mut open_files = self
            .open_files
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if open {
            open_files.insert(uri.clone());
        } else {
            open_files.remove(uri);
            drop(open_files);
            self.semantic_tokens
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(uri);
        }
    }

    /// A document change was put on the update queue.
    pub fn update_queued(&self) {
        self.queued_updates
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    /// A queued document change was applied (or merged into a newer one).
    pub fn update_applied(&self) {
        let left = self
            .queued_updates
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        if left <= 1 {
            self.updates_applied.notify_waiters();
        }
    }

    /// Wait until the changes received before this call are applied. The
    /// update queue applies them on its own task, so a request that follows a
    /// `didChange` can otherwise be answered from the text before the change.
    pub async fn wait_for_queued_updates(&self) {
        loop {
            let applied = self.updates_applied.notified();
            tokio::pin!(applied);
            applied.as_mut().enable();
            if self
                .queued_updates
                .load(std::sync::atomic::Ordering::Acquire)
                == 0
            {
                return;
            }
            applied.await;
        }
    }

    /// The number of writes so far. Read it inside a query (under the read
    /// lock) to get the revision the query's result belongs to.
    pub fn revision(&self) -> u64 {
        self.revision.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The semantic tokens last computed for `uri`, if nothing was written since.
    pub fn cached_semantic_tokens(
        &self,
        uri: &lsp_types::Uri,
    ) -> Option<lsp_types::SemanticTokensResult> {
        let revision = self.revision();
        let cache = self
            .semantic_tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache
            .get(uri)
            .filter(|(computed_at, _)| *computed_at == revision)
            .map(|(_, tokens)| tokens.clone())
    }

    /// Remember `tokens`, computed at `revision`; results of older revisions are dropped.
    pub fn cache_semantic_tokens(
        &self,
        uri: lsp_types::Uri,
        revision: u64,
        tokens: lsp_types::SemanticTokensResult,
    ) {
        let mut cache = self
            .semantic_tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.retain(|_, (computed_at, _)| *computed_at >= revision);
        cache.insert(uri, (revision, tokens));
    }

    /// The open documents that `analysis` knows, for the `keep` argument of
    /// `release_file_caches` / `release_all_file_caches`.
    pub fn open_file_ids(&self, analysis: &EmmyLuaAnalysis) -> Vec<emmylua_code_analysis::FileId> {
        self.open_files
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter_map(|uri| analysis.get_file_id(uri))
            .collect()
    }

    /// Releases what can be rebuilt from the text for every file that is not
    /// open in the editor (`all`: `release_all_file_caches`).
    pub async fn release_file_caches(&self, all: bool) -> usize {
        self.update(|analysis| {
            let keep = self.open_file_ids(analysis);
            if all {
                analysis.release_all_file_caches(&keep)
            } else {
                analysis.release_file_caches(&keep)
            }
        })
        .await
    }

    /// IntelliJ-EmmyLua: rebuild the reference tables that edits deferred.
    /// Called once typing pauses and before requests that read cross-file
    /// references (find references, rename, code lens, call hierarchy…).
    pub async fn flush_stale_references(&self) {
        if self.with_snapshot(|analysis| analysis.db.has_stale_references()) == Some(true) {
            self.update(|analysis| {
                analysis.db.flush_stale_references();
            })
            .await;
        }
    }

    /// Like `flush_stale_references`, but only when this file's own table is
    /// out of date (document highlight reads only same-file references).
    pub async fn flush_stale_references_for(&self, uri: &lsp_types::Uri) {
        let stale = self.with_snapshot(|analysis| {
            analysis
                .get_file_id(uri)
                .is_some_and(|file_id| analysis.db.is_reference_stale(file_id))
        });
        if stale == Some(true) {
            self.flush_stale_references().await;
        }
    }

    pub fn with_snapshot<T>(&self, f: impl FnOnce(&EmmyLuaAnalysis) -> T) -> Option<T> {
        let analysis = self.read();
        Some(f(&analysis))
    }

    pub fn try_with_snapshot<R>(&self, f: impl FnOnce(&EmmyLuaAnalysis) -> Option<R>) -> Option<R> {
        let analysis = self.read();
        f(&analysis)
    }

    /// Logical parallelism used by the analysis blocking pool.
    pub fn analysis_parallelism() -> usize {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
    }

    /// Workers for whole-workspace background work: half the cores, at least one,
    /// so editor requests always find free cores.
    pub fn background_parallelism() -> usize {
        (Self::analysis_parallelism() / 2).max(1)
    }

    pub async fn run_blocking<R, F>(&self, f: F) -> Option<R>
    where
        R: Send + 'static,
        F: FnOnce(&EmmyLuaAnalysis) -> Option<R> + Send + 'static,
    {
        let permit = self.blocking_permits.clone().acquire_owned().await.ok()?;
        self.run_blocking_with(permit, f).await
    }

    /// Like [`Self::run_blocking`], for whole-workspace background work: takes a
    /// permit from the background pool instead of the editor-request pool.
    pub async fn run_background_blocking<R, F>(&self, f: F) -> Option<R>
    where
        R: Send + 'static,
        F: FnOnce(&EmmyLuaAnalysis) -> Option<R> + Send + 'static,
    {
        let permit = self.background_permits.clone().acquire_owned().await.ok()?;
        self.run_blocking_with(permit, f).await
    }

    async fn run_blocking_with<R, F>(
        &self,
        _permit: tokio::sync::OwnedSemaphorePermit,
        f: F,
    ) -> Option<R>
    where
        R: Send + 'static,
        F: FnOnce(&EmmyLuaAnalysis) -> Option<R> + Send + 'static,
    {
        let inner = self.inner.clone();
        let gate = self.gate.clone().read_owned().await;
        let result = tokio::task::spawn_blocking(move || {
            let analysis = inner
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            drop(gate);
            f(&analysis)
        })
        .await;
        match result {
            Ok(value) => value,
            Err(err) => {
                if err.is_panic() {
                    std::panic::resume_unwind(err.into_panic());
                }
                None
            }
        }
    }

    pub async fn query_blocking<R, F>(&self, f: F) -> RequestOutcome<R>
    where
        R: Send + 'static,
        F: FnOnce(&EmmyLuaAnalysis) -> Option<R> + Send + 'static,
    {
        match self.run_blocking(f).await {
            Some(value) => RequestOutcome::Ready(value),
            None => RequestOutcome::Missing,
        }
    }

    pub async fn update<R>(&self, f: impl FnOnce(&mut EmmyLuaAnalysis) -> R) -> R {
        let inner = self.inner.clone();
        let gate = self.gate.clone().write_owned().await;
        let revision = self.revision.clone();
        let run = move || {
            let mut analysis = inner
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            drop(gate);
            revision.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            f(&mut analysis)
        };
        if tokio::runtime::Handle::try_current()
            .map(|handle| handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
            .unwrap_or(false)
        {
            tokio::task::block_in_place(run)
        } else {
            run()
        }
    }

    fn read(&self) -> RwLockReadGuard<'_, EmmyLuaAnalysis> {
        self.inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Default for AnalysisState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[tokio::test]
    async fn update_broadcasts_analysis_state() {
        let state = AnalysisState::new();
        let uri = lsp_types::Uri::from_str("file:///C:/ws/snapshot.lua").unwrap();

        state
            .update(|analysis| {
                analysis.update_file_by_uri(&uri, Some("local x = 1".to_string()));
            })
            .await;

        // Read path uses the live analysis under a read lock.
        let result = state.try_with_snapshot(|analysis| {
            let file_id = analysis.get_file_id(&uri)?;
            let model = analysis.semantic_model(file_id);
            let decls = model.decls()?;
            Some((decls.len(), decls[0].name.as_str().to_string()))
        });
        assert_eq!(result, Some((1, "x".to_string())));
    }
    #[tokio::test]
    async fn blocking_query_and_update_complete() {
        let state = Arc::new(AnalysisState::new());
        let read_state = state.clone();
        let read = tokio::spawn(async move { read_state.run_blocking(|_| Some(1)).await });
        let write_state = state.clone();
        let write = tokio::spawn(async move { write_state.update(|_| 2).await });
        assert_eq!(read.await.unwrap(), Some(1));
        assert_eq!(write.await.unwrap(), 2);
    }

    #[tokio::test]
    async fn requests_wait_for_changes_received_before_them() {
        let state = Arc::new(AnalysisState::new());
        state.update_queued();
        let waiting_state = state.clone();
        let waiting = tokio::spawn(async move { waiting_state.wait_for_queued_updates().await });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            !waiting.is_finished(),
            "a request must not run before the queued change"
        );
        state.update_applied();
        tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
            .await
            .expect("the request runs once the change is applied")
            .unwrap();
    }
}
