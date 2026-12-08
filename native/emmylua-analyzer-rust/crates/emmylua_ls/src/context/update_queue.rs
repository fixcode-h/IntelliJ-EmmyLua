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

pub fn spawn_update_queue(
    inner: Arc<ServerContextInner>,
    mut rx: mpsc::UnboundedReceiver<UpdateEvent>,
) {
    tokio::spawn(async move {
        let mut held: Option<UpdateEvent> = None;
        loop {
            let event = match held.take() {
                Some(event) => event,
                None => match rx.recv().await {
                    Some(event) => event,
                    None => break,
                },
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
        }
    });
}
