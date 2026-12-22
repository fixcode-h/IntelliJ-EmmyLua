use clap::Parser;
use emmylua_check::{cmd_args::CmdArgs, run_check};
use emmylua_code_analysis::crash_context;
use mimalloc::MiMalloc;
use std::error::Error;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

fn main() -> Result<(), Box<dyn Error + Sync + Send>> {
    let cmd_args = CmdArgs::parse();
    // IntelliJ-EmmyLua: the same stack as in the language server. With the 2 MB default,
    // deeply nested code runs into the stack budget here and not there, and the
    // regression gate would compare results the editor never shows.
    crash_context::set_up_analysis_threads();
    let run = move || {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_stack_size(crash_context::THREAD_STACK_SIZE)
            .build()?
            .block_on(run_check(cmd_args))
    };
    std::thread::Builder::new()
        .stack_size(crash_context::THREAD_STACK_SIZE)
        .spawn(run)?
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}
