use lsp_server::{ErrorCode, Message, RequestId, Response};
use tokio::sync::mpsc;

use super::error::ExitError;
use super::transport::Outbox;

/// The client as the main loop sees it: messages in, [`Outbox`] out.
pub(super) struct ClientConnection {
    outbox: Outbox,
    receiver: mpsc::UnboundedReceiver<Message>,
}

impl ClientConnection {
    pub(super) fn new(outbox: Outbox, receiver: mpsc::UnboundedReceiver<Message>) -> Self {
        Self { outbox, receiver }
    }

    pub(super) fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    pub(super) async fn recv(&mut self) -> Option<Message> {
        self.receiver.recv().await
    }

    pub(super) fn send(&self, message: impl Into<Message>) {
        self.outbox.send(message);
    }

    /// Waits for the `initialize` request and returns its id and parameters.
    pub(super) async fn initialize_start(
        &mut self,
    ) -> Result<(RequestId, serde_json::Value), ExitError> {
        loop {
            match self.recv().await {
                Some(Message::Request(req)) if req.method == "initialize" => {
                    return Ok((req.id, req.params));
                }
                Some(Message::Request(req)) => self.send(Response::new_err(
                    req.id,
                    ErrorCode::ServerNotInitialized as i32,
                    format!("expected initialize request, got {}", req.method),
                )),
                Some(Message::Notification(notify)) if notify.method != "exit" => {}
                Some(msg) => {
                    return Err(ExitError(format!(
                        "expected initialize request, got {msg:?}"
                    )));
                }
                None => return Err(ExitError("the client closed the connection".to_owned())),
            }
        }
    }

    /// Answers `initialize` and waits for the `initialized` notification.
    pub(super) async fn initialize_finish(
        &mut self,
        id: RequestId,
        result: serde_json::Value,
    ) -> Result<(), ExitError> {
        self.outbox.reply(&id, &result);
        match self.recv().await {
            Some(Message::Notification(notify)) if notify.method == "initialized" => Ok(()),
            Some(msg) => Err(ExitError(format!(
                "expected initialized notification, got {msg:?}"
            ))),
            None => Err(ExitError("the client closed the connection".to_owned())),
        }
    }

    /// Handle shutdown request
    pub(super) async fn handle_shutdown(
        &mut self,
        req: &lsp_server::Request,
    ) -> Result<bool, ExitError> {
        if req.method != "shutdown" {
            return Ok(false);
        }
        self.outbox.reply(&req.id, &());
        match tokio::time::timeout(std::time::Duration::from_secs(30), self.recv()).await {
            Ok(Some(Message::Notification(n))) if n.method == "exit" => Ok(true),
            Ok(Some(msg)) => Err(ExitError(format!(
                "unexpected message during shutdown: {msg:?}"
            ))),
            Ok(None) => Err(ExitError(
                "channel closed while waiting for exit notification".to_owned(),
            )),
            Err(_) => Err(ExitError(
                "timed out waiting for exit notification".to_owned(),
            )),
        }
    }
}
