use std::{
    collections::HashMap,
    sync::Arc,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use emmylua_code_analysis::FileId;
use log::{debug, info};
use lsp_types::{Diagnostic, PublishDiagnosticsParams, Uri};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use super::{AnalysisState, ClientProxy, ProgressTask, StatusBar};

pub struct DiagnosticService {
    analysis: Arc<AnalysisState>,
    client: Arc<ClientProxy>,
    status_bar: Arc<StatusBar>,
    diagnostic_tokens: Arc<Mutex<HashMap<FileId, CancellationToken>>>,
    workspace_diagnostic_token: Arc<Mutex<Option<CancellationToken>>>,
    workspace_run_lock: Arc<Mutex<()>>,
    workspace_diagnostic_done: AtomicBool,
    last_workspace_version: Arc<Mutex<Option<i64>>>,
}

impl DiagnosticService {
    pub fn new(
        analysis: Arc<AnalysisState>,
        status_bar: Arc<StatusBar>,
        client: Arc<ClientProxy>,
    ) -> Self {
        Self {
            analysis,
            client,
            diagnostic_tokens: Arc::new(Mutex::new(HashMap::new())),
            workspace_diagnostic_token: Arc::new(Mutex::new(None)),
            workspace_run_lock: Arc::new(Mutex::new(())),
            workspace_diagnostic_done: AtomicBool::new(false),
            last_workspace_version: Arc::new(Mutex::new(None)),
            status_bar,
        }
    }

    pub async fn add_diagnostic_task(&self, file_id: FileId, interval: u64) {
        let mut tokens = self.diagnostic_tokens.lock().await;

        if let Some(token) = tokens.get(&file_id) {
            token.cancel();
            debug!("cancel diagnostic: {:?}", file_id);
        }

        // create new token
        let cancel_token = CancellationToken::new();
        tokens.insert(file_id, cancel_token.clone());
        drop(tokens); // free the lock

        let analysis = self.analysis.clone();
        let client = self.client.clone();
        let diagnostic_tokens = self.diagnostic_tokens.clone();
        let file_id_clone = file_id;
        let diagnostic_token = cancel_token.clone();

        // Spawn a new task to perform diagnostic
        tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(interval)) => {
                    let result = analysis.run_blocking(move |analysis| {
                        let uri = analysis.get_uri(file_id_clone)?;
                        let diagnostics = analysis.diagnose_file(file_id_clone, diagnostic_token)?;
                        Some((uri, diagnostics))
                    })
                    .await;
                    if let Some((uri, diagnostics)) = result {
                        client.publish_diagnostics(PublishDiagnosticsParams {
                            uri,
                            diagnostics,
                            version: None,
                        });
                    } else {
                        info!("file not found or cancelled: {:?}", file_id_clone);
                    }
                    // After completion, remove from HashMap
                    let mut tokens = diagnostic_tokens.lock().await;
                    tokens.remove(&file_id_clone);
                }
                _ = cancel_token.cancelled() => {
                    debug!("cancel diagnostic: {:?}", file_id_clone);
                }
            }
        });
    }

    // todo add message show
    pub async fn add_files_diagnostic_task(&self, file_ids: Vec<FileId>, interval: u64) {
        for file_id in file_ids {
            self.add_diagnostic_task(file_id, interval).await;
        }
    }

    /// Clear diagnostics for the given file.
    pub fn clear_push_file_diagnostics(&self, uri: Uri) {
        let diagnostic_param = PublishDiagnosticsParams {
            uri,
            diagnostics: vec![],
            version: None,
        };
        self.client.publish_diagnostics(diagnostic_param);
    }

    pub async fn add_workspace_diagnostic_task(&self, interval: u64, silent: bool) {
        if !workspace_diagnostics_enabled() {
            log::info!("workspace diagnostics are off: only open files are diagnosed");
            return;
        }
        let mut token = self.workspace_diagnostic_token.lock().await;
        if let Some(token) = token.as_ref() {
            token.cancel();
            debug!("cancel workspace diagnostic");
        }

        let cancel_token = CancellationToken::new();
        token.replace(cancel_token.clone());
        drop(token);

        let analysis = self.analysis.clone();
        let client_proxy = self.client.clone();
        let status_bar = self.status_bar.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(interval)) => {
                    let file_ids = analysis
                        .try_with_snapshot(|analysis| {
                            Some(analysis.db.main_workspace_file_ids())
                        })
                        .unwrap_or_default();
                    // Full-workspace diagnostics can be cancelled by semantic's pending-write
                    // (`cancel_others` triggered by Open/DidChange). Don't give up on a required
                    // full pass: after cancellation, wait and rerun with the latest snapshot until done or cancelled.
                    loop {
                        if cancel_token.is_cancelled() {
                            break;
                        }
                        let (result, completed) = run_workspace_batch(
                            analysis.clone(),
                            client_proxy.clone(),
                            status_bar.clone(),
                            file_ids.clone(),
                            cancel_token.clone(),
                            true,
                            !silent,
                        )
                        .await;
                        if completed {
                            let _ = result;
                        }
                        if completed || cancel_token.is_cancelled() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(interval)).await;
                    }
                }
                _ = cancel_token.cancelled() => {
                    log::info!("cancel workspace diagnostic");
                }
            }
        });
    }

    #[allow(unused)]
    pub async fn cancel_all(&self) {
        let mut tokens = self.diagnostic_tokens.lock().await;
        for token in tokens.values() {
            token.cancel();
        }
        tokens.clear();
    }

    pub async fn cancel_workspace_diagnostic(&self) {
        let mut token = self.workspace_diagnostic_token.lock().await;
        if let Some(token) = token.as_ref() {
            token.cancel();
            debug!("cancel workspace diagnostic");
        }
        token.take();
    }

    pub fn mark_workspace_diagnostic_done(&self) {
        self.workspace_diagnostic_done
            .store(true, Ordering::Release);
    }

    pub fn has_workspace_diagnostic_done(&self) -> bool {
        self.workspace_diagnostic_done.load(Ordering::Acquire)
    }

    pub async fn get_last_workspace_version(&self) -> Option<i64> {
        *self.last_workspace_version.lock().await
    }

    pub async fn set_last_workspace_version(&self, version: i64) {
        *self.last_workspace_version.lock().await = Some(version);
    }

    pub async fn pull_workspace_diagnostics_slow(
        &self,
        cancel_token: CancellationToken,
    ) -> Option<Vec<(Uri, Vec<Diagnostic>)>> {
        let mut token = self.workspace_diagnostic_token.lock().await;
        if let Some(token) = token.as_ref() {
            token.cancel();
            debug!("cancel workspace diagnostic");
        }
        token.replace(cancel_token.clone());
        drop(token);

        // Only one workspace diagnostic runner may run at a time; fast replaces slow.
        let _guard = self.workspace_run_lock.lock().await;

        let mut result = Vec::new();
        let main_workspace_file_ids = self
            .analysis
            .try_with_snapshot(|analysis| Some(analysis.db.main_workspace_file_ids()))
            .unwrap_or_default();

        for file_id in main_workspace_file_ids {
            if cancel_token.is_cancelled() {
                return None;
            }
            let token = cancel_token.clone();
            let (uri, diagnostics) = self
                .analysis
                .run_background_blocking(move |analysis| {
                    let uri = analysis.get_uri(file_id)?;
                    let diagnostics = analysis.diagnose_file(file_id, token)?;
                    Some((uri, diagnostics))
                })
                .await?;
            result.push((uri, diagnostics));
        }

        Some(result)
    }

    pub async fn pull_workspace_diagnostics_fast(
        &self,
        cancel_token: CancellationToken,
    ) -> Option<Vec<(Uri, Vec<Diagnostic>)>> {
        let mut token = self.workspace_diagnostic_token.lock().await;
        if let Some(token) = token.as_ref() {
            token.cancel();
            debug!("cancel workspace diagnostic");
        }
        token.replace(cancel_token.clone());
        drop(token);

        // Only one workspace diagnostic runner may run at a time; fast replaces slow.
        let _guard = self.workspace_run_lock.lock().await;

        let main_workspace_file_ids = self
            .analysis
            .try_with_snapshot(|analysis| Some(analysis.db.main_workspace_file_ids()))
            .unwrap_or_default();

        let (result, completed) = run_workspace_batch(
            self.analysis.clone(),
            self.client.clone(),
            self.status_bar.clone(),
            main_workspace_file_ids,
            cancel_token,
            false,
            true,
        )
        .await;

        if completed { Some(result) } else { None }
    }
}

/// IntelliJ-EmmyLua: `EMMYLUA_WORKSPACE_DIAGNOSTICS=0` (set by the IntelliJ
/// plugin unless the user asks for it) skips the pass that diagnoses every
/// workspace file after loading and after a configuration reload; open files
/// are still diagnosed as they are opened and edited.
pub fn workspace_diagnostics_enabled() -> bool {
    static ENABLED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::env::var("EMMYLUA_WORKSPACE_DIAGNOSTICS").map_or(true, |value| value.trim() != "0")
    });
    *ENABLED
}

/// Syntax and flow trees are released after this many files of a workspace diagnosis.
const RELEASE_EVERY: usize = 2000;

/// Files slower than this are logged by name during workspace diagnostics.
const SLOW_FILE: Duration = Duration::from_secs(2);

async fn run_workspace_batch(
    analysis: Arc<AnalysisState>,
    client: Arc<ClientProxy>,
    status_bar: Arc<StatusBar>,
    file_ids: Vec<FileId>,
    cancel_token: CancellationToken,
    publish: bool,
    progress: bool,
) -> (Vec<(Uri, Vec<Diagnostic>)>, bool) {
    let valid_file_count = file_ids.len();
    let started = std::time::Instant::now();
    if progress {
        emmylua_code_analysis::crash_context::reset_stack_report();
        log::info!(
            "diagnose workspace: {} files, {} workers",
            valid_file_count,
            AnalysisState::background_parallelism()
        );
    }
    if progress {
        status_bar
            .create_progress_task(ProgressTask::DiagnoseWorkspace)
            .await;
    }

    let (tx, mut rx) = tokio::sync::mpsc::channel::<Option<(Uri, Vec<Diagnostic>)>>(100);
    let mut result = Vec::new();

    let queue = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from(
        file_ids,
    )));
    let worker_count = AnalysisState::background_parallelism();
    for _ in 0..worker_count {
        let analysis = analysis.clone();
        let token = cancel_token.clone();
        let client = client.clone();
        let tx = tx.clone();
        let queue = queue.clone();
        tokio::spawn(async move {
            loop {
                let file_id = {
                    let mut queue = queue
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    queue.pop_front()
                };
                let Some(file_id) = file_id else {
                    break;
                };
                if token.is_cancelled() {
                    break;
                }
                let file_token = token.clone();
                let file_started = std::time::Instant::now();
                let result = analysis
                    .run_background_blocking(move |analysis| {
                        let diagnostics = analysis.diagnose_file(file_id, file_token)?;
                        let uri = analysis.get_uri(file_id)?;
                        Some((uri, diagnostics))
                    })
                    .await;
                // IntelliJ-EmmyLua: name the files that make workspace diagnostics slow.
                let elapsed = file_started.elapsed();
                if elapsed >= SLOW_FILE {
                    let name = result
                        .as_ref()
                        .map(|(uri, _)| uri.as_str().to_string())
                        .unwrap_or_else(|| format!("file #{}", file_id.id));
                    log::warn!("diagnose workspace: {name} took {elapsed:.2?}");
                }
                let Some((uri, diagnostics)) = result else {
                    let _ = tx.send(None).await;
                    continue;
                };
                if publish {
                    client.publish_diagnostics(PublishDiagnosticsParams {
                        uri: uri.clone(),
                        diagnostics: diagnostics.clone(),
                        version: None,
                    });
                }
                let _ = tx.send(Some((uri, diagnostics))).await;
            }
        });
    }
    drop(tx);

    let mut count = 0;
    if valid_file_count != 0 {
        if progress {
            let mut last_percentage = 0;
            while let Some(item) = rx.recv().await {
                if cancel_token.is_cancelled() {
                    break;
                }
                if let Some((uri, diagnostics)) = item {
                    result.push((uri, diagnostics));
                }
                count += 1;
                // IntelliJ-EmmyLua: every file diagnosed leaves its syntax tree and flow
                // tree behind; drop them now and then so a workspace diagnosis does not
                // end up holding them for the whole workspace.
                if count % RELEASE_EVERY == 0 && count != valid_file_count {
                    analysis.release_file_caches(false).await;
                }
                let percentage_done = ((count as f32 / valid_file_count as f32) * 100.0) as u32;
                if last_percentage != percentage_done {
                    last_percentage = percentage_done;
                    status_bar.update_progress_task(
                        ProgressTask::DiagnoseWorkspace,
                        Some(percentage_done),
                        Some(format!("diagnostic {}%", percentage_done)),
                    );
                }
                if count == valid_file_count {
                    break;
                }
            }
        } else {
            while rx.recv().await.is_some() {
                count += 1;
                if count == valid_file_count {
                    break;
                }
            }
        }
    }

    if progress {
        let released = analysis.release_file_caches(true).await;
        log::info!("released syntax and flow trees of {released} files after diagnosing");
        status_bar.finish_progress_task(
            ProgressTask::DiagnoseWorkspace,
            Some("Diagnosis complete".to_string()),
        );
        let problems: usize = result
            .iter()
            .map(|(_, diagnostics)| diagnostics.len())
            .sum();
        let files_with_problems = result.iter().filter(|(_, d)| !d.is_empty()).count();
        log::info!(
            "diagnose workspace {}: {}/{} files in {:.2?}, {} problems in {} files",
            if count == valid_file_count {
                "finished"
            } else {
                "cancelled"
            },
            count,
            valid_file_count,
            started.elapsed(),
            problems,
            files_with_problems
        );
    }

    (result, count == valid_file_count)
}
