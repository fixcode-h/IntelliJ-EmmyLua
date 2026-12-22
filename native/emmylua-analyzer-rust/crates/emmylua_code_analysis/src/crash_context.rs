//! IntelliJ-EmmyLua: which file each thread is analysing, for crash reports.
//!
//! A stack overflow cannot be caught and only prints the thread name, so a
//! project that crashes the server says nothing about the file that does it.
//! The language server's overflow handler (Windows) prints `last_file()` of
//! the crashing thread. Kept in a fixed buffer so reading it needs no
//! allocation and no lock.

use std::cell::Cell;
use std::path::Path;

const CAPACITY: usize = 512;

thread_local! {
    static PATH: Cell<[u8; CAPACITY]> = const { Cell::new([0; CAPACITY]) };
    static LEN: Cell<usize> = const { Cell::new(0) };
}

/// Remember the file this thread is about to analyse.
pub fn enter_file(path: &Path) {
    note_stack_top();
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    // Keep the end of a long path: the file name matters most.
    let start = bytes.len().saturating_sub(CAPACITY);
    let tail = &bytes[start..];
    let mut buf = [0u8; CAPACITY];
    buf[..tail.len()].copy_from_slice(tail);
    PATH.with(|cell| cell.set(buf));
    LEN.with(|cell| cell.set(tail.len()));
}

/// `enter_file` for a file of the database (no-op for files without a path).
pub(crate) fn enter_db_file(db: &crate::semantic_db::SemanticDatabase, file_id: crate::FileId) {
    if let Some(path) = db.file_data(file_id).and_then(|data| data.path.as_deref()) {
        enter_file(path);
    }
}

/// Copy the last file this thread entered into `out`; returns the byte count.
/// Safe to call from a stack overflow handler (no allocation, no locks).
pub fn last_file(out: &mut [u8; CAPACITY]) -> usize {
    let len = LEN.try_with(|cell| cell.get()).unwrap_or(0);
    if let Ok(buf) = PATH.try_with(|cell| cell.get()) {
        *out = buf;
    }
    len.min(CAPACITY)
}

pub const LAST_FILE_CAPACITY: usize = CAPACITY;

// ── Stack budget ──
//
// Recursive inference over user types (self-referencing aliases, class/metatable
// cycles, generated code nested thousands deep) used to run until the thread's
// stack overflowed, which aborts the whole server. The central recursive entry
// points call `stack_exhausted()` and give up (unknown type) once this thread
// has used more than the budget, so one pathological file costs a degraded
// result instead of a crash.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Default fits the 2 MB threads of tests and command-line tools; the language
/// server raises it to match its 64 MB threads.
static STACK_BUDGET: AtomicUsize = AtomicUsize::new(1536 * 1024);
static REPORTED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static STACK_TOP: Cell<usize> = const { Cell::new(0) };
}

/// Stack of every thread that runs the analysis in the language server and in the
/// tools that have to give the same results. Only reserved, not committed.
pub const THREAD_STACK_SIZE: usize = 64 * 1024 * 1024;

/// How much stack (bytes) analysis may use on one thread before giving up.
pub fn set_stack_budget(bytes: usize) {
    STACK_BUDGET.store(bytes, Ordering::Relaxed);
}

/// Gives the rayon threads `THREAD_STACK_SIZE` and lets analysis use three quarters
/// of it. Call once at start, before any analysis; the caller's own threads that
/// analyse need the same stack size.
pub fn set_up_analysis_threads() {
    set_stack_budget(THREAD_STACK_SIZE / 4 * 3);
    let _ = rayon::ThreadPoolBuilder::new()
        .stack_size(THREAD_STACK_SIZE)
        .thread_name(|index| format!("emmylua-worker-{index}"))
        .build_global();
}

#[inline(always)]
fn stack_pointer() -> usize {
    let marker = 0u8;
    std::hint::black_box(&marker) as *const u8 as usize
}

/// Record the shallowest stack position seen on this thread (stacks grow down,
/// so the highest address). Called where analysis starts.
#[inline]
pub(crate) fn note_stack_top() {
    let sp = stack_pointer();
    let _ = STACK_TOP.try_with(|top| {
        if sp > top.get() {
            top.set(sp);
        }
    });
}

/// Whether this thread has used up its analysis stack budget.
#[inline]
pub(crate) fn stack_exhausted() -> bool {
    let sp = stack_pointer();
    let top = STACK_TOP.try_with(|top| top.get()).unwrap_or(0);
    if top == 0 || top <= sp {
        return false;
    }
    let exhausted = top - sp > STACK_BUDGET.load(Ordering::Relaxed);
    if exhausted && !REPORTED.swap(true, Ordering::Relaxed) {
        let mut buf = [0u8; CAPACITY];
        let len = last_file(&mut buf);
        log::warn!(
            "analysis recursed too deep and gave up (recursive types?) in {}",
            String::from_utf8_lossy(&buf[..len])
        );
    }
    exhausted
}

/// Allow the "gave up" warning to be logged again (once per workspace diagnosis).
pub fn reset_stack_report() {
    REPORTED.store(false, Ordering::Relaxed);
}
