//! IntelliJ-EmmyLua: a breakdown of what the database keeps in memory, for the
//! IDE's memory window. Sizes are measured, not estimated from struct layouts:
//! the program that owns the allocator registers a per-thread byte counter
//! (`set_allocation_meter`) and the heap size of a value is what cloning it
//! allocates. Without a meter (tests, `emmylua_check`) the sizes are zero.

use std::hash::Hash;
use std::mem::size_of;
use std::sync::OnceLock;

use hashbrown::HashMap;
use rayon::prelude::*;
use serde::Serialize;

use super::SemanticDatabase;
use crate::WorkspaceId;

#[derive(Clone, Copy)]
struct Meter {
    /// Bytes allocated so far by the calling thread.
    allocated: fn() -> u64,
    enable: fn(bool),
}

static METER: OnceLock<Meter> = OnceLock::new();

/// `allocated` returns the bytes the calling thread has allocated while
/// counting is enabled; `enable` turns the counting on and off.
pub fn set_allocation_meter(allocated: fn() -> u64, enable: fn(bool)) {
    let _ = METER.set(Meter { allocated, enable });
}

static RESIDENT: OnceLock<fn(bool) -> bool> = OnceLock::new();

/// IntelliJ-EmmyLua: `set(true)` makes the calling thread allocate from a heap
/// of its own, kept for data that stays for good; `set(false)` goes back to
/// the ordinary heap. It returns the previous state.
///
/// The allocator fills the free slots of pages that are already in use
/// before it takes a new page. Indexing leaves most of its pages partly free,
/// so copies made to tidy up the resident data (`compact_file_caches`) went
/// into those slots and kept all of those pages resident.
pub fn set_resident_allocator(set: fn(bool) -> bool) {
    let _ = RESIDENT.set(set);
}

/// Runs `f` with the calling thread allocating from its resident heap.
pub(crate) fn resident<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(fn(bool) -> bool, bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            (self.0)(self.1);
        }
    }
    let Some(set) = RESIDENT.get().copied() else {
        return f();
    };
    let _restore = Restore(set, set(true));
    f()
}

/// Heap bytes owned by `value` (what a clone of it allocates). Data behind an
/// `Arc` is shared by the clone and therefore not counted.
pub(crate) fn heap_of<T: Clone>(value: &T) -> u64 {
    let Some(meter) = METER.get() else {
        return 0;
    };
    let before = (meter.allocated)();
    let copy = value.clone();
    let after = (meter.allocated)();
    drop(copy);
    after.saturating_sub(before)
}

/// Like `heap_of` for a map, one entry at a time, so that measuring a large
/// index does not need a second copy of it.
pub(crate) fn map_heap<K: Clone + Eq + Hash, V: Clone>(map: &HashMap<K, V>) -> u64 {
    let table = map.capacity() as u64 * (size_of::<(K, V)>() as u64 + 1);
    table
        + map
            .iter()
            .map(|(key, value)| heap_of(key) + heap_of(value))
            .sum::<u64>()
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryReport {
    pub files: usize,
    pub text_bytes: u64,
    pub sections: Vec<MemorySection>,
    pub workspaces: Vec<WorkspaceMemory>,
    /// The files that keep the most data, largest first.
    pub top_files: Vec<FileMemory>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySection {
    pub id: &'static str,
    pub bytes: u64,
    /// How many items the section holds (files, loaded trees, ...).
    pub count: usize,
    /// The size is derived from the source size, not measured.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub estimated: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceMemory {
    /// `main`, `std` or `library`.
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    pub files: usize,
    pub text_bytes: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMemory {
    pub path: String,
    pub text_bytes: u64,
    pub bytes: u64,
}

#[derive(Default, Clone, Copy)]
struct PerFile {
    text: u64,
    tree: u64,
    has_tree: bool,
    flow: u64,
    has_flow: bool,
    facts: u64,
    uses: u64,
    has_uses: bool,
    exports: u64,
    references: u64,
}

impl PerFile {
    fn kept(&self) -> u64 {
        self.text + self.tree + self.flow + self.facts + self.uses + self.exports + self.references
    }
}

/// A syntax tree is shared, reference-counted nodes and cannot be measured by
/// cloning; this is its measured average size relative to the source text.
const TREE_BYTES_PER_TEXT_BYTE: u64 = 7;
const TOP_FILES: usize = 100;

impl SemanticDatabase {
    pub(crate) fn memory_report(&self) -> MemoryReport {
        let meter = METER.get().copied();
        if let Some(meter) = meter {
            (meter.enable)(true);
        }
        let report = self.build_memory_report();
        if let Some(meter) = meter {
            (meter.enable)(false);
        }
        report
    }

    fn build_memory_report(&self) -> MemoryReport {
        let file_ids: Vec<_> = self.files.keys().copied().collect();
        let per_file: Vec<_> = file_ids
            .par_iter()
            .filter_map(|&file_id| {
                let cache = self.files.get(&file_id)?;
                let data = self.vfs.file(file_id)?;
                let text = data.text.len() as u64;
                let has_tree = data.tree.get().is_some();
                let flow = cache.flow.get();
                let (facts, uses, has_uses) = cache.facts.memory_bytes();
                let stats = PerFile {
                    text,
                    tree: if has_tree {
                        text * TREE_BYTES_PER_TEXT_BYTE
                    } else {
                        0
                    },
                    has_tree,
                    flow: flow.map(heap_of).unwrap_or(0),
                    has_flow: flow.is_some(),
                    facts,
                    uses,
                    has_uses,
                    exports: heap_of(cache.exports.as_ref()),
                    references: heap_of(cache.references.as_ref()),
                };
                Some((file_id, cache.workspace_id, stats))
            })
            .collect();

        let mut total = PerFile::default();
        let (mut trees, mut flows, mut uses) = (0, 0, 0);
        let mut by_workspace: HashMap<WorkspaceId, WorkspaceMemory> = HashMap::new();
        for (_, workspace_id, stats) in &per_file {
            total.text += stats.text;
            total.tree += stats.tree;
            total.flow += stats.flow;
            total.facts += stats.facts;
            total.uses += stats.uses;
            total.exports += stats.exports;
            total.references += stats.references;
            trees += stats.has_tree as usize;
            flows += stats.has_flow as usize;
            uses += stats.has_uses as usize;
            let workspace_id = workspace_id.unwrap_or(WorkspaceId::Main);
            let entry = by_workspace
                .entry(workspace_id)
                .or_insert_with(|| WorkspaceMemory {
                    kind: match workspace_id {
                        WorkspaceId::Std => "std",
                        WorkspaceId::Main => "main",
                        WorkspaceId::Library(_) => "library",
                    },
                    root: self
                        .workspace_roots
                        .iter()
                        .find(|root| root.id == workspace_id)
                        .map(|root| root.root.to_string_lossy().into_owned()),
                    ..Default::default()
                });
            entry.files += 1;
            entry.text_bytes += stats.text;
            entry.bytes += stats.kept();
        }
        let mut workspaces: Vec<_> = by_workspace.into_values().collect();
        workspaces.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.root.cmp(&b.root)));

        let mut largest: Vec<_> = per_file
            .iter()
            .map(|(file_id, _, stats)| (*file_id, stats.text, stats.kept()))
            .collect();
        largest.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        largest.truncate(TOP_FILES);
        let top_files = largest
            .into_iter()
            .filter_map(|(file_id, text_bytes, bytes)| {
                Some(FileMemory {
                    path: self.file_path(file_id)?.to_string_lossy().into_owned(),
                    text_bytes,
                    bytes,
                })
            })
            .collect();

        let files = per_file.len();
        let index = &self.workspace_index;
        let section = |id, bytes, count| MemorySection {
            id,
            bytes,
            count,
            estimated: false,
        };
        let sections = vec![
            section("text", total.text, files),
            MemorySection {
                id: "syntaxTrees",
                bytes: total.tree,
                count: trees,
                estimated: true,
            },
            section("flow", total.flow, flows),
            section("facts", total.facts, files),
            section("uses", total.uses, uses),
            section("exports", total.exports, files),
            section("references", total.references, files),
            section(
                "memberIndex",
                index
                    .members
                    .values()
                    .map(|members| members.memory_bytes())
                    .sum::<u64>()
                    + map_heap(&index.owner_members)
                    + map_heap(&index.owner_members_named),
                index.members.len(),
            ),
            section(
                "typeIndex",
                index.types.values().map(heap_of).sum::<u64>() + map_heap(&index.global_types),
                index.types.len(),
            ),
            section(
                "declIndex",
                index.decls.values().map(heap_of).sum(),
                index.decls.len(),
            ),
            section(
                "moduleIndex",
                index.modules.values().map(heap_of).sum::<u64>()
                    + index.deprecated.values().map(heap_of).sum::<u64>(),
                index.modules.len(),
            ),
            section(
                "referenceIndex",
                index
                    .references
                    .values()
                    .map(|references| references.memory_bytes())
                    .sum(),
                index.references.len(),
            ),
            section(
                "dependencyIndex",
                map_heap(&self.dependency_index),
                self.dependency_index.len(),
            ),
        ];
        MemoryReport {
            files,
            text_bytes: total.text,
            sections,
            workspaces,
            top_files,
        }
    }
}
