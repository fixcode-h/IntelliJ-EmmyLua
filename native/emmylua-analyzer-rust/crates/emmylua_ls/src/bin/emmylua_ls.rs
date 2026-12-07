use clap::Parser;
use emmylua_ls::cmd_args::CmdArgs;
use mimalloc::MiMalloc;
use std::error::Error;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

fn main() -> Result<(), Box<dyn Error + Sync + Send>> {
    let cmd_args = CmdArgs::parse();
    // IntelliJ-EmmyLua: analysis recurses over expressions and types; a stack
    // overflow cannot be caught and kills the server (highlighting disappears
    // until the IDE restarts it). Give runtime and blocking threads 16 MB
    // instead of the 2 MB default; it is only reserved, not committed.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(16 * 1024 * 1024)
        .build()?;
    let result = runtime.block_on(emmylua_ls::run_ls(cmd_args));
    // IntelliJ-EmmyLua: exit now. Returning drops the runtime, which waits for
    // every running blocking task (a workspace load or workspace diagnostics),
    // so the process lingered after `exit` until the IDE killed it.
    let code = match &result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("emmylua_ls: {err}");
            1
        }
    };
    std::process::exit(code)
}
