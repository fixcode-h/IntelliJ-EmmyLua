//! # File update queue
//!
//! All filesystem changes are enqueued and processed serially by one worker, guaranteeing:
//! - open/change/close/watch/rename ordering;
//! - the notification loop never blocks;
//! - `$/cancelRequest` is always handled promptly.

use std::sync::Arc;

use lsp_types::{
    DidChangeTextDocumentParams, DidChangeWatchedFilesParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, RenameFilesParams,
};
use tokio::sync::mpsc;

use crate::handlers;

use super::snapshot::{ServerContextInner, ServerContextSnapshot};

pub enum UpdateEvent {
    DidOpen(DidOpenTextDocumentParams),
    DidChange(DidChangeTextDocumentParams),
    DidClose(DidCloseTextDocumentParams),
    DidChangeWatchedFiles(DidChangeWatchedFilesParams),
    DidRenameFiles(RenameFilesParams),
    Shutdown,
}

/// How long the queue must stay quiet before deferred reference tables are rebuilt.
const STALE_REFERENCES_IDLE: std::time::Duration = std::time::Duration::from_millis(400);

pub fn spawn_update_queue(
    inner: Arc<ServerContextInner>,
    mut rx: mpsc::UnboundedReceiver<UpdateEvent>,
) {
    tokio::spawn(async move {
        let mut held: Option<UpdateEvent> = None;
        loop {
            let event = match held.take() {
                Some(event) => event,
                None => {
                    // IntelliJ-EmmyLua: edits leave dependents' reference tables
                    // stale while the user keeps typing; rebuild them once the
                    // queue has been quiet for a moment.
                    let stale = inner
                        .analysis
                        .with_snapshot(|analysis| analysis.db.has_stale_references())
                        == Some(true);
                    let next = if stale {
                        match tokio::time::timeout(STALE_REFERENCES_IDLE, rx.recv()).await {
                            Ok(next) => next,
                            Err(_) => {
                                inner.analysis.flush_stale_references().await;
                                continue;
                            }
                        }
                    } else {
                        rx.recv().await
                    };
                    match next {
                        Some(event) => event,
                        None => break,
                    }
                }
            };
            // IntelliJ-EmmyLua: changes are full-text, so when the editor has sent
            // more edits of the same document while the previous update ran, only
            // the newest text needs analysing. Fast typing in a widely required
            // module otherwise queued one full update per keystroke.
            let event = match event {
                UpdateEvent::DidChange(mut params) => {
                    while let Ok(next) = rx.try_recv() {
                        match next {
                            UpdateEvent::DidChange(next_params)
                                if next_params.text_document.uri == params.text_document.uri =>
                            {
                                params = next_params;
                                inner.analysis.update_applied();
                            }
                            other => {
                                held = Some(other);
                                break;
                            }
                        }
                    }
                    UpdateEvent::DidChange(params)
                }
                other => other,
            };
            let snapshot = ServerContextSnapshot::new(inner.clone());
            let started = std::time::Instant::now();
            let kind = match &event {
                UpdateEvent::DidOpen(_) => "didOpen",
                UpdateEvent::DidChange(_) => "didChange",
                UpdateEvent::DidClose(_) => "didClose",
                UpdateEvent::DidChangeWatchedFiles(_) => "didChangeWatchedFiles",
                UpdateEvent::DidRenameFiles(_) => "didRenameFiles",
                UpdateEvent::Shutdown => "shutdown",
            };
            match event {
                UpdateEvent::DidOpen(params) => {
                    handlers::process_did_open_text_document(snapshot, params).await;
                }
                UpdateEvent::DidChange(params) => {
                    handlers::process_did_change_text_document(snapshot, params).await;
                }
                UpdateEvent::DidClose(params) => {
                    handlers::process_did_close_document(snapshot, params).await;
                }
                UpdateEvent::DidChangeWatchedFiles(params) => {
                    handlers::process_did_change_watched_files(snapshot, params).await;
                }
                UpdateEvent::DidRenameFiles(params) => {
                    handlers::process_did_rename_files_handler(snapshot, params).await;
                }
                UpdateEvent::Shutdown => {
                    break;
                }
            }
            inner.analysis.update_applied();
            if crate::server::log_requests_enabled() {
                log::info!("update queue: {kind} done in {:?}", started.elapsed());
            }
        }
    });
}
