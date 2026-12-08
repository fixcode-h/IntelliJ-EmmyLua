use clap::Parser;
use emmylua_ls::cmd_args::CmdArgs;
use mimalloc::MiMalloc;
use std::error::Error;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

const STACK_SIZE: usize = 64 * 1024 * 1024;

/// IntelliJ-EmmyLua: the runtime only prints "thread 'x' has overflowed its
/// stack", which says nothing about the Lua file that caused it. This handler
/// runs first and writes the file the crashing thread was analysing to stderr
/// (the IDE copies stderr into idea.log).
#[cfg(windows)]
mod overflow_report {
    use emmylua_code_analysis::crash_context::{LAST_FILE_CAPACITY, last_file};
    use windows_sys::Win32::Foundation::{EXCEPTION_STACK_OVERFLOW, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::WriteFile;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, EXCEPTION_POINTERS,
    };

    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

    unsafe fn write(handle: HANDLE, bytes: &[u8]) {
        let mut written = 0u32;
        unsafe {
            WriteFile(
                handle,
                bytes.as_ptr(),
                bytes.len() as u32,
                &mut written,
                std::ptr::null_mut(),
            );
        }
    }

    unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
        unsafe {
            let record = (*info).ExceptionRecord;
            if record.is_null() || (*record).ExceptionCode != EXCEPTION_STACK_OVERFLOW {
                return EXCEPTION_CONTINUE_SEARCH;
            }
            let mut buf = [0u8; LAST_FILE_CAPACITY];
            let len = last_file(&mut buf);
            let handle = GetStdHandle(STD_ERROR_HANDLE);
            write(
                handle,
                b"emmylua_ls: stack overflow, last file on this thread: ",
            );
            write(handle, &buf[..len]);
            write(handle, b"\n");
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    pub fn install() {
        unsafe {
            AddVectoredExceptionHandler(1, Some(handler));
        }
    }
}

unsafe extern "C" {
    /// mimalloc: free what this thread's heap no longer uses back to the system.
    fn mi_collect(force: bool);
}

/// IntelliJ-EmmyLua: syntax and flow trees are built on the worker threads and
/// released from another one; each worker's heap gives its pages back only when
/// it is asked to.
fn return_freed_memory() {
    rayon::broadcast(|_| unsafe { mi_collect(true) });
    unsafe { mi_collect(true) };
}

fn main() -> Result<(), Box<dyn Error + Sync + Send>> {
    let cmd_args = CmdArgs::parse();
    #[cfg(windows)]
    overflow_report::install();
    // IntelliJ-EmmyLua: analysis recurses over expressions and types; a stack
    // overflow cannot be caught and kills the server (highlighting disappears
    // until the IDE restarts it). Give runtime, blocking and rayon threads
    // 64 MB instead of the 2 MB default; it is only reserved, not committed.
    // Analysis gives up (unknown type) once a thread has used 48 MB, well
    // before the 64 MB stack runs out (crash_context::stack_exhausted).
    emmylua_code_analysis::crash_context::set_stack_budget(STACK_SIZE / 4 * 3);
    emmylua_code_analysis::set_memory_released_hook(return_freed_memory);
    let _ = rayon::ThreadPoolBuilder::new()
        .stack_size(STACK_SIZE)
        .thread_name(|index| format!("emmylua-worker-{index}"))
        .build_global();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(STACK_SIZE)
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
