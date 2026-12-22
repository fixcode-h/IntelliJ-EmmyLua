//! Workspace member index: owner -> member references.
//!
//! IntelliJ-EmmyLua: only owners that several files can declare members of are
//! in here (named types, global names, module exports). The members of a local
//! or of a table literal, nearly all owners there are, can only be declared in
//! the file that owns it, and are looked up in that file's facts
//! (`query::members_of_owner`).

use hashbrown::{HashMap, HashSet};
use rayon::prelude::*;
use rowan::TextRange;
use smol_str::SmolStr;
use std::hash::Hash;
use std::mem::size_of;
use std::sync::{Arc, OnceLock};

use crate::semantic_db::SemanticDatabase;
use crate::semantic_db::def::{LuaMemberKey, Member, MemberRef, OwnerId, SemanticId};
use crate::semantic_db::exports::FileSurface;
use crate::semantic_db::position_index::{MultiIndex, key_hash};
use crate::semantic_db::query::file_matches_workspace_id;
use crate::{FileId, WorkspaceId};

/// A member as the index keeps it; the `MemberRef` handed out is made from it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    key: LuaMemberKey,
    file_id: FileId,
    key_range: TextRange,
    /// Written on the owner itself (`M.x = 1`), not declared (`@field`, table field).
    is_runtime: bool,
}

impl Entry {
    fn new(member: &Member) -> Self {
        Self {
            key: member.key.clone(),
            file_id: member.file_id,
            key_range: member.key_range,
            is_runtime: member.is_runtime(),
        }
    }

    fn member_ref(&self) -> MemberRef {
        MemberRef {
            file_id: self.file_id,
            id: SemanticId::member(self.file_id, self.key_range),
            name: self.key.to_path().into(),
        }
    }
}

/// The members of one owner, by file and in source order within a file, so
/// overloads stay stable whatever order the files are edited in.
#[derive(Debug, Clone, Default)]
pub(crate) struct OwnerMembers {
    entries: Vec<Entry>,
    /// Entries by key, for buckets larger than [`SMALL_BUCKET`].
    by_key: Option<MultiIndex>,
    /// All members, built on first query and shared by the ones after it.
    all: OnceLock<Arc<[MemberRef]>>,
}

/// Up to this size a linear scan is cheaper than a table.
const SMALL_BUCKET: usize = 16;

impl PartialEq for OwnerMembers {
    fn eq(&self, other: &Self) -> bool {
        // Everything else is derived from `entries`.
        self.entries == other.entries
    }
}

impl Eq for OwnerMembers {}

impl OwnerMembers {
    /// Heap bytes, the shared list included (see `semantic_db::memory`).
    fn memory_bytes(&self) -> u64 {
        use crate::semantic_db::memory::heap_of;
        let all = self.all.get().map_or(0, |members| {
            (members.len() * size_of::<MemberRef>()) as u64
                + members.iter().map(heap_of).sum::<u64>()
        });
        heap_of(&self.entries) + heap_of(&self.by_key) + all
    }

    /// Replaces the members `file_id` declares with `entries`.
    fn set_file(&mut self, file_id: FileId, entries: Vec<Entry>) {
        let start = self
            .entries
            .partition_point(|entry| entry.file_id < file_id);
        let count = self.entries[start..].partition_point(|entry| entry.file_id == file_id);
        self.entries.splice(start..start + count, entries);
    }

    /// Brings the derived data up to date after `set_file`.
    fn finish(&mut self) {
        self.entries.shrink_to_fit();
        self.all = OnceLock::new();
        self.by_key = (self.entries.len() > SMALL_BUCKET).then(|| {
            MultiIndex::build(
                self.entries
                    .iter()
                    .enumerate()
                    .filter(|(_, entry)| !entry.key.is_none())
                    .map(|(index, entry)| (key_hash(&entry.key), index)),
            )
        });
    }

    fn all(&self) -> Arc<[MemberRef]> {
        Arc::clone(
            self.all
                .get_or_init(|| self.entries.iter().map(Entry::member_ref).collect()),
        )
    }

    /// The members with this key, only the runtime ones with `runtime`.
    fn keyed(&self, key: &LuaMemberKey, runtime: bool) -> Option<Arc<[MemberRef]>> {
        if key.is_none() {
            return None;
        }
        let matches = |entry: &&Entry| entry.key == *key && (entry.is_runtime || !runtime);
        let members: Vec<MemberRef> = match &self.by_key {
            Some(by_key) => by_key
                .candidates(key_hash(key))
                .map(|index| &self.entries[index])
                .filter(matches)
                .map(Entry::member_ref)
                .collect(),
            None => self
                .entries
                .iter()
                .filter(matches)
                .map(Entry::member_ref)
                .collect(),
        };
        (!members.is_empty()).then(|| Arc::from(members))
    }

    /// Names of this bucket's members, repeated as often as they are declared.
    fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().filter_map(|entry| entry.key.name())
    }
}

type MemberPath = Vec<LuaMemberKey>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceMemberIndex {
    /// Members written on an unresolved global name, by that name (`SemanticId::Name`).
    by_name: HashMap<SmolStr, OwnerMembers>,
    /// Members of named types, globals and module exports, by canonical owner.
    /// The global ones are in `by_name` as well when written through the name:
    /// `GlobalT.k = 1` belongs to both, a field of `GlobalT = { j = 1 }` is
    /// only here.
    by_owner: HashMap<OwnerId, OwnerMembers>,
    /// Members written below such an owner (`M.sub.x = 1`), by the way there.
    by_path: HashMap<OwnerId, HashMap<MemberPath, OwnerMembers>>,
    /// Methods that cast their receiver (`---@return_cast self T`), by name:
    /// the first one of every file that has any, in file order.
    self_casts: HashMap<SmolStr, Vec<(FileId, SemanticId)>>,
}

/// What one file adds to the index.
#[derive(Default)]
struct FileMembers {
    by_name: HashMap<SmolStr, Vec<Entry>>,
    by_owner: HashMap<OwnerId, Vec<Entry>>,
    by_path: HashMap<OwnerId, HashMap<MemberPath, Vec<Entry>>>,
    self_casts: HashMap<SmolStr, SemanticId>,
}

impl FileMembers {
    fn new(surface: FileSurface<'_>) -> Self {
        let mut out = Self::default();
        for export in surface.members() {
            let member = export.member;
            let entry = Entry::new(member);
            // A path without keys is the owner itself: `by_owner` answers for it.
            if let Some((root, path)) = export.path
                && !path.is_empty()
                && root.file_local().is_none()
            {
                out.by_path
                    .entry(root)
                    .or_default()
                    .entry_ref(path)
                    .or_insert_with(Vec::new)
                    .push(entry.clone());
            }
            if !member.is_direct() {
                continue;
            }
            if let SemanticId::Name(name) = &member.owner {
                let name = SmolStr::new(name.as_str());
                out.by_name.entry(name).or_default().push(entry.clone());
            }
            if export.owner_id.file_local().is_none() {
                out.by_owner.entry(export.owner_id).or_default().push(entry);
            }
        }
        for signature in &surface.facts.signatures {
            let docs = signature.docs.as_ref();
            let cast = docs.and_then(|docs| docs.return_cast.as_ref());
            if !cast.is_some_and(|cast| cast.name == "self") {
                continue;
            }
            for member in &surface.facts.members {
                if member.value_syntax == Some(signature.closure_syntax)
                    && let Some(name) = member.key.name()
                {
                    let first = out.self_casts.entry(name.into());
                    first.or_insert_with(|| member.id());
                }
            }
        }
        out
    }
}

/// Adds one file's members to their buckets. A bulk load leaves `finish` for
/// after its last file.
fn add_to<K: Eq + Hash>(
    buckets: &mut HashMap<K, OwnerMembers>,
    file_id: FileId,
    members: HashMap<K, Vec<Entry>>,
    finish: bool,
) {
    for (owner, entries) in members {
        let bucket = buckets.entry(owner).or_default();
        bucket.set_file(file_id, entries);
        if finish {
            bucket.finish();
        }
    }
}

/// Removes one file's members from the buckets they are in.
fn remove_from<K: Eq + Hash>(
    buckets: &mut HashMap<K, OwnerMembers>,
    file_id: FileId,
    members: HashMap<K, Vec<Entry>>,
) {
    for owner in members.into_keys() {
        let Some(bucket) = buckets.get_mut(&owner) else {
            continue;
        };
        bucket.set_file(file_id, Vec::new());
        if bucket.entries.is_empty() {
            buckets.remove(&owner);
        } else {
            bucket.finish();
        }
    }
}

impl WorkspaceMemberIndex {
    fn buckets_mut(&mut self) -> impl Iterator<Item = &mut OwnerMembers> {
        self.by_name
            .values_mut()
            .chain(self.by_owner.values_mut())
            .chain(self.by_path.values_mut().flat_map(HashMap::values_mut))
    }

    /// IntelliJ-EmmyLua: drops the whole-bucket lists built on first query.
    /// They are allocated in the middle of an analysis, between its
    /// short-lived tables, and keep those pages from being returned.
    pub(crate) fn release_lists(&mut self) {
        for bucket in self.buckets_mut() {
            bucket.all.take();
        }
    }

    pub(crate) fn memory_bytes(&self) -> u64 {
        fn table<K, V>(map: &HashMap<K, V>) -> u64 {
            (map.capacity() * (size_of::<(K, V)>() + 1)) as u64
        }
        let paths = || self.by_path.values();
        let buckets = self.by_name.values().chain(self.by_owner.values());
        table(&self.by_name)
            + table(&self.by_owner)
            + table(&self.by_path)
            + paths().map(table).sum::<u64>()
            + buckets
                .chain(paths().flat_map(HashMap::values))
                .map(OwnerMembers::memory_bytes)
                .sum::<u64>()
    }

    /// The members written as `root.path.key`, for a root that is not local to
    /// a file.
    pub(crate) fn members_of_receiver_key(
        &self,
        root: &OwnerId,
        path: &[LuaMemberKey],
        key: &LuaMemberKey,
    ) -> Option<Arc<[MemberRef]>> {
        let bucket = match path {
            [] => self.by_owner.get(root)?,
            _ => self.by_path.get(root)?.get(path)?,
        };
        bucket.keyed(key, true)
    }

    /// The bucket of a named type or an unresolved global name.
    fn raw_bucket(&self, owner: &SemanticId) -> Option<&OwnerMembers> {
        match owner {
            SemanticId::Name(name) => self.by_name.get(name),
            SemanticId::TypeDef(key) => self
                .by_owner
                .get(&OwnerId::Type(key.scope, key.full_name.clone())),
            _ => None,
        }
    }

    pub(crate) fn members_of_owner(&self, owner: &SemanticId) -> Option<Arc<[MemberRef]>> {
        self.raw_bucket(owner).map(OwnerMembers::all)
    }

    pub(crate) fn members_of_owner_key(
        &self,
        owner: &SemanticId,
        key: &LuaMemberKey,
    ) -> Option<Arc<[MemberRef]>> {
        self.raw_bucket(owner)?.keyed(key, false)
    }

    pub(crate) fn members_of_owner_id(&self, owner: &OwnerId) -> Option<Arc<[MemberRef]>> {
        self.by_owner.get(owner).map(OwnerMembers::all)
    }

    pub(crate) fn members_of_owner_id_key(
        &self,
        owner: &OwnerId,
        key: &LuaMemberKey,
    ) -> Option<Arc<[MemberRef]>> {
        self.by_owner.get(owner)?.keyed(key, false)
    }

    /// Removes what `add_file` added for the same surface.
    pub(crate) fn remove_file(&mut self, surface: FileSurface<'_>) {
        let file_id = surface.file_id();
        let members = FileMembers::new(surface);
        for name in members.self_casts.keys() {
            if let Some(casts) = self.self_casts.get_mut(name) {
                casts.retain(|(file, _)| *file != file_id);
                if casts.is_empty() {
                    self.self_casts.remove(name);
                }
            }
        }
        remove_from(&mut self.by_name, file_id, members.by_name);
        remove_from(&mut self.by_owner, file_id, members.by_owner);
        for (root, paths) in members.by_path {
            if let Some(buckets) = self.by_path.get_mut(&root) {
                remove_from(buckets, file_id, paths);
                if buckets.is_empty() {
                    self.by_path.remove(&root);
                }
            }
        }
    }

    pub(crate) fn add_file(&mut self, surface: FileSurface<'_>) {
        self.add_members(surface.file_id(), FileMembers::new(surface), true);
    }

    fn add_members(&mut self, file_id: FileId, members: FileMembers, finish: bool) {
        add_to(&mut self.by_name, file_id, members.by_name, finish);
        add_to(&mut self.by_owner, file_id, members.by_owner, finish);
        for (root, paths) in members.by_path {
            let buckets = self.by_path.entry(root).or_default();
            add_to(buckets, file_id, paths, finish);
        }
        for (name, member) in members.self_casts {
            let casts = self.self_casts.entry(name).or_default();
            let position = casts.partition_point(|(file, _)| *file < file_id);
            casts.insert(position, (file_id, member));
        }
    }

    /// The first method of this name, by file, that casts its receiver.
    pub(crate) fn self_cast_member(&self, name: &str) -> Option<&(FileId, SemanticId)> {
        self.self_casts.get(name)?.first()
    }

    /// Owners in this workspace that another workspace can add members to.
    fn shared_owner_ids(&self) -> impl Iterator<Item = SemanticId> {
        let types = self.by_owner.keys().filter_map(|owner| match owner {
            OwnerId::Type(scope, name) => Some(SemanticId::type_def(*scope, name.clone())),
            _ => None,
        });
        self.by_name
            .keys()
            .cloned()
            .map(SemanticId::name)
            .chain(types)
    }
}

/// How many files' members are held at a time, besides the index, while it is built.
const FILES_AT_ONCE: usize = 2048;

/// Member index scoped to a single workspace.
pub(crate) fn build_workspace_member_index(
    db: &SemanticDatabase,
    ws_id: WorkspaceId,
) -> WorkspaceMemberIndex {
    let mut index = WorkspaceMemberIndex::default();
    // Sorted out file by file on all cores, then put together in file order.
    for file_ids in db.vfs().file_ids().chunks(FILES_AT_ONCE) {
        let members: Vec<(FileId, FileMembers)> = file_ids
            .par_iter()
            .filter(|&&file_id| file_matches_workspace_id(db, file_id, ws_id))
            .filter_map(|&file_id| Some((file_id, FileMembers::new(db.file_surface(file_id)?))))
            .collect();
        for (file_id, members) in members {
            index.add_members(file_id, members, false);
        }
    }
    let mut buckets: Vec<&mut OwnerMembers> = index.buckets_mut().collect();
    buckets.par_iter_mut().for_each(|bucket| bucket.finish());
    index
}

/// Merge one raw owner bucket across workspaces.
///
/// Returns `None` unless at least two workspaces contribute: a bucket that
/// lives in one workspace is read straight from that workspace's index (see
/// `query::members_from_workspaces`), so caching it again here only costs
/// memory (IntelliJ-EmmyLua: one entry per owner and per owner+name, over a
/// million entries in a large UE project).
pub(crate) fn aggregate_member_bucket(
    ws_ids: &[WorkspaceId],
    members: &HashMap<WorkspaceId, WorkspaceMemberIndex>,
    owner: &SemanticId,
    named: Option<&str>,
) -> Option<Arc<[MemberRef]>> {
    let key = named.map(|name| LuaMemberKey::Name(SmolStr::new(name)));
    let mut merged: Vec<MemberRef> = Vec::new();
    let mut contributing = 0;
    for &ws_id in ws_ids {
        let Some(index) = members.get(&ws_id) else {
            continue;
        };
        let bucket = match &key {
            Some(key) => index.members_of_owner_key(owner, key),
            None => index.members_of_owner(owner),
        };
        let Some(bucket) = bucket else {
            continue;
        };
        if bucket.is_empty() {
            continue;
        }
        contributing += 1;
        merged.extend(bucket.iter().cloned());
    }
    (contributing >= 2).then(|| Arc::from(merged))
}

/// Build cross-workspace raw owner / named owner aggregate caches.
pub(crate) fn build_member_aggregates(
    ws_ids: &[WorkspaceId],
    members: &HashMap<WorkspaceId, WorkspaceMemberIndex>,
) -> (
    HashMap<SemanticId, Arc<[MemberRef]>>,
    HashMap<(SemanticId, SmolStr), Arc<[MemberRef]>>,
) {
    // Only owners seen in two or more workspaces can need a merged bucket.
    let mut owner_seen: HashMap<SemanticId, usize> = HashMap::new();
    for &ws_id in ws_ids {
        let Some(index) = members.get(&ws_id) else {
            continue;
        };
        for owner in index.shared_owner_ids() {
            *owner_seen.entry(owner).or_default() += 1;
        }
    }
    let shared_owners: Vec<SemanticId> = owner_seen
        .into_iter()
        .filter_map(|(owner, count)| (count >= 2).then_some(owner))
        .collect();
    let mut name_keys: HashSet<(SemanticId, SmolStr)> = HashSet::new();
    for owner in &shared_owners {
        for &ws_id in ws_ids {
            if let Some(bucket) = members
                .get(&ws_id)
                .and_then(|index| index.raw_bucket(owner))
            {
                name_keys.extend(
                    bucket
                        .names()
                        .map(|name| (owner.clone(), SmolStr::new(name))),
                );
            }
        }
    }
    let owner_keys = shared_owners;

    let owner_members = owner_keys
        .into_iter()
        .filter_map(|owner| {
            aggregate_member_bucket(ws_ids, members, &owner, None).map(|bucket| (owner, bucket))
        })
        .collect();

    let owner_members_named = name_keys
        .into_iter()
        .filter_map(|key| {
            aggregate_member_bucket(ws_ids, members, &key.0, Some(key.1.as_str()))
                .map(|bucket| (key, bucket))
        })
        .collect();

    (owner_members, owner_members_named)
}

#[cfg(test)]
impl WorkspaceMemberIndex {
    /// Every bucket with its members, in a comparable form.
    pub(crate) fn contents(&self) -> std::collections::BTreeMap<String, String> {
        let show = |bucket: &OwnerMembers| format!("{:?}", bucket.entries);
        let names = self.by_name.iter();
        let owners = self.by_owner.iter();
        let paths = self
            .by_path
            .iter()
            .flat_map(|(root, paths)| paths.iter().map(move |(path, bucket)| (root, path, bucket)));
        names
            .map(|(name, bucket)| (format!("name {name}"), show(bucket)))
            .chain(owners.map(|(owner, bucket)| (format!("owner {owner:?}"), show(bucket))))
            .chain(
                paths.map(|(root, path, bucket)| (format!("path {root:?} {path:?}"), show(bucket))),
            )
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(file: u32, at: u32, name: &str) -> Entry {
        Entry {
            key: name.into(),
            file_id: FileId::new(file),
            key_range: TextRange::at(at.into(), 1.into()),
            is_runtime: name == "runtime",
        }
    }

    fn names(members: &[MemberRef]) -> Vec<&str> {
        members.iter().map(|member| member.name.as_str()).collect()
    }

    /// Small and large buckets answer the same queries; only the lookup differs.
    #[test]
    fn small_and_large_buckets_answer_alike() {
        for count in [3, SMALL_BUCKET, SMALL_BUCKET + 5, 100] {
            let mut bucket = OwnerMembers::default();
            let entries = (0..count).map(|i| {
                let name = if i % 2 == 0 { "declared" } else { "runtime" };
                entry(1, i as u32 * 10, name)
            });
            bucket.set_file(FileId::new(1), entries.collect());
            bucket.finish();
            assert_eq!(bucket.by_key.is_some(), count > SMALL_BUCKET);
            assert_eq!(bucket.all().len(), count);
            let len = |members: Option<Arc<[MemberRef]>>| members.map(|members| members.len());
            assert_eq!(
                len(bucket.keyed(&LuaMemberKey::Name(SmolStr::new("declared")), false)),
                Some(count.div_ceil(2))
            );
            assert_eq!(
                len(bucket.keyed(&LuaMemberKey::Name(SmolStr::new("runtime")), false)),
                Some(count / 2)
            );
            assert_eq!(len(bucket.keyed(&"runtime".into(), true)), Some(count / 2));
            assert_eq!(len(bucket.keyed(&"declared".into(), true)), None);
            assert_eq!(
                len(bucket.keyed(&LuaMemberKey::Name(SmolStr::new("missing")), false)),
                None
            );
        }
    }

    /// An edited file's members stay where the file is, not behind the others.
    #[test]
    fn members_are_in_file_order_whatever_is_edited_last() {
        let mut bucket = OwnerMembers::default();
        bucket.set_file(FileId::new(2), vec![entry(2, 0, "c")]);
        bucket.set_file(FileId::new(1), vec![entry(1, 0, "a"), entry(1, 5, "b")]);
        bucket.set_file(FileId::new(3), vec![entry(3, 0, "d")]);
        bucket.finish();
        assert_eq!(names(&bucket.all()), ["a", "b", "c", "d"]);
        bucket.set_file(FileId::new(1), vec![entry(1, 7, "e")]);
        bucket.finish();
        assert_eq!(names(&bucket.all()), ["e", "c", "d"]);
        bucket.set_file(FileId::new(2), Vec::new());
        bucket.finish();
        assert_eq!(names(&bucket.all()), ["e", "d"]);
    }

    /// A bucket found in one workspace is not copied into the aggregate cache;
    /// one found in two is merged in workspace order.
    #[test]
    fn aggregates_only_keep_owners_shared_by_workspaces() {
        let owner = SemanticId::Name("Shared".into());
        let only_main = SemanticId::Name("OnlyMain".into());
        let mut main = WorkspaceMemberIndex::default();
        let mut lib = WorkspaceMemberIndex::default();
        let add = |index: &mut WorkspaceMemberIndex, owner: &str, file: u32, name: &str| {
            let bucket = index.by_name.entry(owner.into()).or_default();
            bucket.set_file(FileId::new(file), vec![entry(file, 0, name)]);
        };
        add(&mut main, "Shared", 1, "a");
        add(&mut lib, "Shared", 2, "b");
        add(&mut lib, "Shared", 4, "a");
        add(&mut main, "OnlyMain", 3, "c");
        let ws_ids = [WorkspaceId::Main, WorkspaceId::Library(0)];
        let members = HashMap::from([(ws_ids[0], main), (ws_ids[1], lib)]);

        let (owners, named) = build_member_aggregates(&ws_ids, &members);
        assert_eq!(owners.len(), 1);
        assert_eq!(names(&owners[&owner]), ["a", "b", "a"]);
        // `b` lives in one workspace only: read from that workspace, not cached.
        assert_eq!(named.len(), 1);
        assert_eq!(
            names(&named[&(owner.clone(), SmolStr::new("a"))]),
            ["a", "a"]
        );
        assert!(aggregate_member_bucket(&ws_ids, &members, &only_main, None).is_none());
    }
}
