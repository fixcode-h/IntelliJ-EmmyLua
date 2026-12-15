use lsp_server::Message;
use lsp_types::InitializeParams;
use std::error::Error;
use tokio::sync::oneshot;

use crate::context;

use super::connection::AsyncConnection;
use super::message_processor::ServerMessageProcessor;

/// LSP Server manages the entire server lifecycle
pub(super) struct LspServer {
    pub(super) connection: AsyncConnection,
    pub(super) server_context: context::ServerContext,
    pub(super) processor: ServerMessageProcessor,
}

impl LspServer {
    /// Create a new LSP server instance
    pub(super) fn new(
        connection: AsyncConnection,
        params: &InitializeParams,
        init_rx: oneshot::Receiver<()>,
    ) -> Self {
        let server_context =
            context::ServerContext::new(connection.connection.clone(), params.capabilities.clone());

        Self {
            connection,
            server_context,
            processor: ServerMessageProcessor::new(init_rx),
        }
    }

    /// Run the main server loop
    pub(super) async fn run(mut self) -> Result<(), Box<dyn Error + Sync + Send>> {
        // First, wait for initialization to complete while handling allowed messages
        if self.wait_for_initialization().await? {
            return Ok(()); // Shutdown requested during initialization
        }

        // Process all pending messages after initialization
        if self
            .processor
            .process_pending_messages(&mut self.connection, &mut self.server_context)
            .await?
        {
            self.server_context.close().await;
            return Ok(()); // Shutdown requested during pending message processing
        }

        // Now focus on normal message processing
        while let Some(msg) = self.connection.recv().await {
            if self
                .processor
                .process_message(msg, &mut self.connection, &mut self.server_context)
                .await?
            {
                break; // Shutdown requested
            }
        }

        self.server_context.close().await;
        Ok(())
    }

    /// Wait for initialization to complete while handling initialization-allowed messages
    /// Returns `true` when the client shut the server down before it finished loading.
    async fn wait_for_initialization(&mut self) -> Result<bool, Box<dyn Error + Sync + Send>> {
        loop {
            // Check if initialization is complete
            if self.processor.check_initialization_complete()? {
                break; // Initialization completed
            }

            // Use a short timeout to check for messages during initialization
            match tokio::time::timeout(
                tokio::time::Duration::from_millis(50),
                self.connection.recv(),
            )
            .await
            {
                Ok(Some(msg)) => {
                    // Process message if allowed during initialization, otherwise queue it
                    // IntelliJ-EmmyLua: answer shutdown right away instead of queueing
                    // it behind a workspace load that can take a minute; the IDE
                    // otherwise kills the process when stopping or restarting it.
                    if let Message::Request(req) = &msg
                        && self.connection.handle_shutdown(req).await?
                    {
                        return Ok(true);
                    }
                    // IntelliJ-EmmyLua: `emmy.ping` says the server is alive and loading
                    // instead of waiting in the queue until the workspace is loaded.
                    let ping = match &msg {
                        Message::Request(req) => crate::handlers::main_loop_ping(req, true),
                        _ => None,
                    };
                    if let Some(response) = ping {
                        self.connection.send(response.into())?;
                    } else if let Some(response) = self.processor.cancel_pending(&msg) {
                        // IntelliJ-EmmyLua: a request cancelled while still queued is
                        // answered now instead of running after the workspace loads.
                        self.connection.send(response.into())?;
                    } else if self.processor.can_process_during_init(&msg) {
                        self.processor
                            .handle_message(msg, &mut self.connection, &mut self.server_context)
                            .await?;
                    } else {
                        self.processor.pending_messages.push(msg);
                    }
                }
                Ok(None) => {
                    // Connection closed during initialization
                    return Ok(true);
                }
                Err(_) => {
                    // Timeout - continue checking for initialization completion
                    continue;
                }
            }
        }
        Ok(false)
    }
}
