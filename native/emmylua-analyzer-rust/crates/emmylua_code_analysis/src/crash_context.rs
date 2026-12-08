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
