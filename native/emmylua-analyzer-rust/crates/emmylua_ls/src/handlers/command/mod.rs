mod commands;

use crate::context::{RequestOutcome, ServerContextSnapshot};
#[allow(unused)]
pub use commands::*;
use lsp_types::{
    ClientCapabilities, ExecuteCommandOptions, ExecuteCommandParams, ServerCapabilities,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::RegisterCapabilities;

pub async fn on_execute_command_handler(
    context: ServerContextSnapshot,
    params: ExecuteCommandParams,
    _: CancellationToken,
) -> RequestOutcome<Value> {
    let args = params.arguments;
    let command_name = params.command.as_str();
    if command_name == MEMORY_USAGE_COMMAND {
        return memory_usage(&context).await;
    }
    if command_name == PING_COMMAND {
        // The plain ping is answered by the main loop; this is the analysis one.
        return analysis_ping(&context).await;
    }
    dispatch_command(context, command_name, args).await;
    RequestOutcome::Ready(Value::Null)
}

pub struct CommandCapabilities;

impl RegisterCapabilities for CommandCapabilities {
    fn register_capabilities(server_capabilities: &mut ServerCapabilities, _: &ClientCapabilities) {
        server_capabilities.execute_command_provider = Some(ExecuteCommandOptions {
            commands: get_commands_list(),
            ..Default::default()
        });
    }
}
