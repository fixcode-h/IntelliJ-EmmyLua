use lsp_server::Message;
use std::error::Error;
use tokio::sync::oneshot;

use crate::context;
use crate::handlers::{
    main_loop_ping, on_notification_handler, on_request_handler, on_response_handler,
};

use super::connection::AsyncConnection;

/// Server initialization and message processing state
pub(super) struct ServerMessageProcessor {
    initialization_complete: bool,
    pub(super) pending_messages: Vec<Message>,
    pub(super) init_rx: oneshot::Receiver<()>,
}

impl ServerMessageProcessor {
    pub(super) fn new(init_rx: oneshot::Receiver<()>) -> Self {
        Self {
            initialization_complete: false,
            pending_messages: Vec::new(),
            init_rx,
        }
    }

    /// Check if message can be processed during initialization
    pub(super) fn can_process_during_init(&self, msg: &Message) -> bool {
        match msg {
            // Allow all responses (including configuration responses)
            Message::Response(_) => true,
            // Allow specific notifications
            Message::Notification(notify) => {
                matches!(notify.method.as_str(), "$/cancelRequest" | "initialized")
            }
            // Don't process other requests during initialization
            Message::Request(_) => false,
        }
    }

    /// IntelliJ-EmmyLua: `$/cancelRequest` for a request still queued behind
    /// initialization. The handler side only knows running requests, so without
    /// this every request the editor already gave up on (highlighting, hover,
    /// folding for each keystroke during a long workspace load) still runs once
    /// loading ends. Removes the request and returns its `RequestCanceled` reply.
    pub(super) fn cancel_pending(&mut self, msg: &Message) -> Option<lsp_server::Response> {
        let Message::Notification(notify) = msg else {
            return None;
        };
        if notify.method != "$/cancelRequest" {
            return None;
        }
        let params: lsp_types::CancelParams = serde_json::from_value(notify.params.clone()).ok()?;
        let id: lsp_server::RequestId = match params.id {
            lsp_types::NumberOrString::Number(id) => id.into(),
            lsp_types::NumberOrString::String(id) => id.into(),
        };
        let index = self
            .pending_messages
            .iter()
            .position(|pending| matches!(pending, Message::Request(req) if req.id == id))?;
        self.pending_messages.remove(index);
        Some(lsp_server::Response::new_err(
            id,
            lsp_server::ErrorCode::RequestCanceled as i32,
            "cancel".to_string(),
        ))
    }

    /// Process message during normal operation (after initialization)
    pub(super) async fn process_message(
        &mut self,
        msg: Message,
        connection: &mut AsyncConnection,
        server_context: &mut context::ServerContext,
    ) -> Result<bool, Box<dyn Error + Sync + Send>> {
        // During normal operation, process all messages
        self.handle_message(msg, connection, server_context).await
    }

    /// Check if initialization is complete and process pending messages
    pub(super) fn check_initialization_complete(
        &mut self,
    ) -> Result<bool, Box<dyn Error + Sync + Send>> {
        if !self.initialization_complete {
            match self.init_rx.try_recv() {
                Ok(_) => {
                    self.initialization_complete = true;
                    return Ok(true); // Signal to process pending messages
                }
                Err(oneshot::error::TryRecvError::Empty) => {
                    // Still initializing
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    // Initialization task closed unexpectedly
                    self.initialization_complete = true;
                    return Ok(true); // Signal to process pending messages
                }
            }
        }
        Ok(false)
    }

    /// Process all pending messages after initialization
    pub(super) async fn process_pending_messages(
        &mut self,
        connection: &mut AsyncConnection,
        server_context: &mut context::ServerContext,
    ) -> Result<bool, Box<dyn Error + Sync + Send>> {
        let messages = std::mem::take(&mut self.pending_messages);
        for msg in messages {
            if self.handle_message(msg, connection, server_context).await? {
                return Ok(true); // Shutdown requested
            }
        }
        Ok(false)
    }

    /// Handle individual message
    pub(super) async fn handle_message(
        &self,
        msg: Message,
        connection: &mut AsyncConnection,
        server_context: &mut context::ServerContext,
    ) -> Result<bool, Box<dyn Error + Sync + Send>> {
        log_message_in(&msg);
        match msg {
            Message::Request(req) => {
                // IntelliJ-EmmyLua: `emmy.ping` is answered here, ahead of the handlers.
                if let Some(response) = main_loop_ping(&req, false) {
                    connection.send(response.into())?;
                    return Ok(false);
                }
                if connection.handle_shutdown(&req).await? {
                    server_context.close().await;
                    return Ok(true); // Shutdown requested
                }
                on_request_handler(req, server_context).await?;
            }
            Message::Notification(notify) => {
                on_notification_handler(notify, server_context).await?;
            }
            Message::Response(response) => {
                on_response_handler(response, server_context).await?;
            }
        }
        Ok(false)
    }
}

/// IntelliJ-EmmyLua: `EMMYLUA_LOG_REQUESTS=1` logs each request and document
/// notification as it reaches the main loop (and each response as it leaves,
/// see `ClientProxy::send_response`), so the gap between the editor asking
/// and the server answering can be read off the log.
pub fn log_requests_enabled() -> bool {
    static ENABLED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::env::var("EMMYLUA_LOG_REQUESTS").is_ok_and(|value| value.trim() == "1")
    });
    *ENABLED
}

fn log_message_in(msg: &Message) {
    if !log_requests_enabled() {
        return;
    }
    match msg {
        Message::Request(req) => log::info!("lsp in: request {} {}", req.id, req.method),
        Message::Notification(notify) if notify.method.starts_with("textDocument/") => {
            log::info!("lsp in: notification {}", notify.method)
        }
        _ => {}
    }
}
