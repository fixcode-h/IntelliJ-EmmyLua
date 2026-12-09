use clap::Parser;
use emmylua_ls::cmd_args::CmdArgs;
use mimalloc::MiMalloc;
use std::alloc::{GlobalAlloc, Layout};
use std::cell::Cell;
use std::error::Error;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

/// IntelliJ-EmmyLua: mimalloc plus, only while a memory report is being built
/// (`emmy.memoryUsage`), a per-thread count of the bytes allocated. The report
/// measures a structure by what cloning it allocates.
struct CountingAlloc;

static COUNTING: AtomicBool = AtomicBool::new(false);

thread_local! {
    static ALLOCATED: Cell<u64> = const { Cell::new(0) };
    /// See `set_resident`.
    static RESIDENT: Cell<bool> = const { Cell::new(false) };
    static RESIDENT_HEAP: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
}

/// The calling thread's heap for resident data while `set_resident(true)` is
/// in effect, else null (allocate from the ordinary heap).
fn resident_heap() -> *mut c_void {
    if !RESIDENT.try_with(Cell::get).unwrap_or(false) {
        return std::ptr::null_mut();
    }
    RESIDENT_HEAP
        .try_with(|heap| {
            if heap.get().is_null() {
                heap.set(unsafe { mi_heap_new() });
            }
            heap.get()
        })
        .unwrap_or(std::ptr::null_mut())
}

/// IntelliJ-EmmyLua: see `emmylua_code_analysis::set_resident_allocator`. A
/// heap of mimalloc takes pages of its own, so the copies the analysis makes
/// of its resident data do not fill the free slots that indexing left in the
/// ordinary heap's pages, and those pages can go back to the system.
fn set_resident(on: bool) -> bool {
    RESIDENT
        .try_with(|resident| resident.replace(on))
        .unwrap_or(false)
}

fn count(bytes: usize) {
    if COUNTING.load(Ordering::Relaxed) {
        let _ = ALLOCATED.try_with(|allocated| allocated.set(allocated.get() + bytes as u64));
    }
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        let heap = resident_heap();
        if !heap.is_null() {
            return unsafe { mi_heap_malloc_aligned(heap, layout.size(), layout.align()) }.cast();
        }
        unsafe { MiMalloc.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        let heap = resident_heap();
        if !heap.is_null() {
            return unsafe { mi_heap_zalloc_aligned(heap, layout.size(), layout.align()) }.cast();
        }
        unsafe { MiMalloc.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { MiMalloc.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size.saturating_sub(layout.size()));
        let heap = resident_heap();
        if !heap.is_null() {
            return unsafe { mi_heap_realloc_aligned(heap, ptr.cast(), new_size, layout.align()) }
                .cast();
        }
        unsafe { MiMalloc.realloc(ptr, layout, new_size) }
    }
}

fn allocated_by_this_thread() -> u64 {
    ALLOCATED.with(Cell::get)
}

fn set_counting(on: bool) {
    COUNTING.store(on, Ordering::Relaxed);
}

fn process_memory() -> emmylua_ls::ProcessMemory {
    let mut sizes = [0usize; 8];
    let [
        elapsed,
        user,
        system,
        resident,
        peak_resident,
        committed,
        peak_committed,
        faults,
    ] = &mut sizes;
    unsafe {
        mi_process_info(
            elapsed,
            user,
            system,
            resident,
            peak_resident,
            committed,
            peak_committed,
            faults,
        );
    }
    // mimalloc has no resident size on Linux and reports the committed one.
    #[cfg(target_os = "linux")]
    if let Some(pages) = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|statm| statm.split_whitespace().nth(1)?.parse::<usize>().ok())
    {
        *resident = pages * 4096;
        *peak_resident = (*peak_resident).max(*resident);
    }
    emmylua_ls::ProcessMemory {
        resident: *resident as u64,
        peak_resident: *peak_resident as u64,
        committed: *committed as u64,
        peak_committed: *peak_committed as u64,
    }
}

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
    fn mi_heap_new() -> *mut c_void;
    fn mi_heap_malloc_aligned(heap: *mut c_void, size: usize, alignment: usize) -> *mut c_void;
    fn mi_heap_zalloc_aligned(heap: *mut c_void, size: usize, alignment: usize) -> *mut c_void;
    fn mi_heap_realloc_aligned(
        heap: *mut c_void,
        ptr: *mut c_void,
        new_size: usize,
        alignment: usize,
    ) -> *mut c_void;
    /// mimalloc: free what this thread's heap no longer uses back to the system.
    fn mi_collect(force: bool);
    /// mimalloc: process times and sizes; every pointer may be null.
    fn mi_process_info(
        elapsed_msecs: *mut usize,
        user_msecs: *mut usize,
        system_msecs: *mut usize,
        current_rss: *mut usize,
        peak_rss: *mut usize,
        current_commit: *mut usize,
        peak_commit: *mut usize,
        page_faults: *mut usize,
    );
}

/// IntelliJ-EmmyLua: a thread's heap gives its free pages back only when it
/// is asked to; the analysis runs this on every thread that holds its data.
fn return_freed_memory() {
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
    emmylua_code_analysis::set_allocation_meter(allocated_by_this_thread, set_counting);
    if std::env::var_os("EMMYLUA_NO_RESIDENT_HEAP").is_none() {
        emmylua_code_analysis::set_resident_allocator(set_resident);
    }
    emmylua_ls::set_process_memory_reader(process_memory);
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
