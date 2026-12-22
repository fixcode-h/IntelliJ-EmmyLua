mod connection;
mod error;
mod lsp_server;
mod main_loop;
mod message_processor;
mod transport;

pub use error::ExitError;
pub use message_processor::log_requests_enabled;
pub use transport::Outbox;
#[cfg(all(test, feature = "slow-tests"))]
pub use transport::next_message;

use lsp_types::InitializeParams;
use std::error::Error;

use crate::cmd_args::{self, CmdArgs};
use crate::handlers::server_capabilities;

use connection::ClientConnection;

const CRATE_NAME: &str = env!("CARGO_PKG_NAME");
const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");

#[allow(unused)]
pub async fn run_ls(cmd_args: CmdArgs) -> Result<(), Box<dyn Error + Sync + Send>> {
    let (outbox, receiver, threads) = match cmd_args.communication {
        cmd_args::Communication::Stdio => transport::stdio()?,
        cmd_args::Communication::Tcp => transport::listen((cmd_args.ip.as_str(), cmd_args.port))?,
    };
    let mut connection = ClientConnection::new(outbox, receiver);

    let (id, params) = connection.initialize_start().await?;
    let initialization_params: InitializeParams = serde_json::from_value(params).unwrap();
    let mut server_capabilities =
        serde_json::to_value(server_capabilities(&initialization_params.capabilities))?;
    // lsp_types has the requests but no field for the capability.
    server_capabilities["typeHierarchyProvider"] = true.into();
    let initialize_data = serde_json::json!({
        "capabilities": server_capabilities,
        "serverInfo": {
            "name": CRATE_NAME,
            "version": CRATE_VERSION
        }
    });

    connection.initialize_finish(id, initialize_data).await?;

    main_loop::main_loop(connection, initialization_params, cmd_args).await?;
    // IntelliJ-EmmyLua: the writer thread only ends once every sender is gone,
    // and a workspace load still running after an early shutdown keeps one.
    // The client already has the shutdown reply, so wait briefly, not forever.
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(threads.join());
    });
    if let Ok(joined) = done_rx.recv_timeout(std::time::Duration::from_secs(2)) {
        joined?;
    }

    eprintln!("Server shutting down.");
    Ok(())
}
