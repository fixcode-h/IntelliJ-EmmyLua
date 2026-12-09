//! Workspace member index: owner -> member references.

use hashbrown::{HashMap, HashSet};
use std::mem::size_of;
use std::sync::{Arc, OnceLock};

use smol_str::SmolStr;

use crate::WorkspaceId;
use crate::semantic_db::SemanticDatabase;
use crate::semantic_db::def::{LuaMemberKey, MemberRef, OwnerId, SemanticId};
use crate::semantic_db::exports::FileExports;
use crate::semantic_db::query::file_matches_workspace_id;

/// Workspace-level member index: owner -> member references.
///
/// Each owner bucket keeps the declarations in source order, so overloads stay
/// stable, and a per-file key list makes remove/add O(file contribution).
///
/// Aggregate lists (`all` / `by_key`) are stored as `Arc<[MemberRef]>` and
/// rebuilt once per owner after a file add/remove batch; queries clone the
/// `Arc` instead of re-collecting the bucket on every call.
///
/// Memory (IntelliJ-EmmyLua): most owners are small (a table literal, a class
/// with a few fields), and a large workspace has hundreds of thousands of them.
/// The bucket therefore keeps one `entries` list as the source of truth; the
/// id lookup map and the per-key lists are only built for buckets with more
/// than [`SMALL_BUCKET`] members, small buckets scan `entries` instead.
#[derive(Debug, Clone, Default)]
pub(crate) struct OwnerMembers {
    /// Source of truth, in insertion (source) order: member id and key. The
    /// `MemberRef` handed out is rebuilt from them (IntelliJ-EmmyLua: storing
    /// it repeated the file, which is in the id, and the name, which is the key;
    /// 80 bytes an entry instead of 48).
    entries: Vec<(SemanticId, LuaMemberKey)>,
    /// Lookup maps, only for large buckets. Boxed: nearly all buckets are
    /// small, and two inline maps made the empty bucket 128 bytes.
    lookup: Option<Box<BucketLookup>>,
    /// All members, built on first query: most buckets are never listed whole,
    /// so an eager copy would double the index for nothing.
    all: OnceLock<Arc<[MemberRef]>>,
}

/// The `MemberRef` `add_file_inner` makes for a member id and key.
fn member_ref(id: &SemanticId, key: &LuaMemberKey) -> MemberRef {
    let file_id = match id {
        SemanticId::Member(key) => key.file_id,
        _ => unreachable!("member index entries are member ids"),
    };
    MemberRef {
        file_id,
        id: id.clone(),
        name: match key {
            LuaMemberKey::Name(name) => name.clone(),
            key => key.to_path().into(),
        },
    }
}

#[derive(Debug, Clone, Default)]
struct BucketLookup {
    /// `member id -> position in entries`.
    positions: HashMap<SemanticId, usize>,
    /// Per-key lists (see `keyed`), built by `rebuild_caches`.
    by_key: Option<HashMap<LuaMemberKey, Arc<[MemberRef]>>>,
}

/// Buckets up to this size have no lookup maps; linear scans are cheaper than
/// the maps' memory at this size.
const SMALL_BUCKET: usize = 16;

impl PartialEq for OwnerMembers {
    fn eq(&self, other: &Self) -> bool {
        // Everything else is derived from `entries`.
        self.entries == other.entries
    }
}

impl Eq for OwnerMembers {}

impl OwnerMembers {
    /// Heap bytes, shared lists included (see `semantic_db::memory`).
    fn memory_bytes(&self) -> u64 {
        use crate::semantic_db::memory::{heap_of, map_heap};
        let list = |members: &Arc<[MemberRef]>| {
            (members.len() * size_of::<MemberRef>()) as u64
                + members.iter().map(heap_of).sum::<u64>()
        };
        heap_of(&self.entries)
            + self.all.get().map(list).unwrap_or(0)
            + self
                .lookup
                .as_ref()
                .map(|lookup| {
                    size_of::<BucketLookup>() as u64
                        + map_heap(&lookup.positions)
                        + lookup
                            .by_key
                            .as_ref()
                            .map(|by_key| map_heap(by_key) + by_key.values().map(list).sum::<u64>())
                            .unwrap_or(0)
                })
                .unwrap_or(0)
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn position(&self, member_id: &SemanticId) -> Option<usize> {
        match &self.lookup {
            Some(lookup) => lookup.positions.get(member_id).copied(),
            None => self.entries.iter().position(|(id, _)| id == member_id),
        }
    }

    fn insert(&mut self, member_id: SemanticId, member: MemberRef, key: LuaMemberKey) -> bool {
        if self.position(&member_id).is_some() {
            return false;
        }
        debug_assert!(member.id == member_id && member_ref(&member_id, &key) == member);
        self.entries.push((member_id.clone(), key));
        if let Some(lookup) = &mut self.lookup {
            lookup.positions.insert(member_id, self.entries.len() - 1);
        } else if self.entries.len() > SMALL_BUCKET {
            self.rebuild_positions();
        }
        true
    }

    fn remove(&mut self, member_id: &SemanticId) -> bool {
        let Some(index) = self.position(member_id) else {
            return false;
        };
        self.entries.remove(index);
        if self.entries.len() > SMALL_BUCKET {
            self.rebuild_positions();
        } else {
            // Small again: `keyed` scans `entries`, as `rebuild_caches` would
            // have it.
            self.lookup = None;
        }
        true
    }

    fn rebuild_positions(&mut self) {
        let positions = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, (id, _))| (id.clone(), index))
            .collect();
        self.lookup.get_or_insert_with(Default::default).positions = positions;
    }

    /// Rebuild the shared aggregate lists after this bucket changed.
    fn rebuild_caches(&mut self) {
        self.all = OnceLock::new();

        if self.entries.len() <= SMALL_BUCKET {
            if let Some(lookup) = &mut self.lookup {
                lookup.by_key = None;
            }
            return;
        }
        let mut grouped: HashMap<&LuaMemberKey, Vec<MemberRef>> = HashMap::new();
        for (id, key) in &self.entries {
            if !key.is_none() {
                grouped.entry(key).or_default().push(member_ref(id, key));
            }
        }
        let by_key = grouped
            .into_iter()
            .map(|(key, members)| (key.clone(), Arc::from(members)))
            .collect();
        self.lookup.get_or_insert_with(Default::default).by_key = Some(by_key);
    }

    fn all(&self) -> Arc<[MemberRef]> {
        Arc::clone(self.all.get_or_init(|| {
            self.entries
                .iter()
                .map(|(id, key)| member_ref(id, key))
                .collect()
        }))
    }

    fn named(&self, name: &str) -> Option<Arc<[MemberRef]>> {
        self.keyed(&LuaMemberKey::Name(SmolStr::new(name)))
    }

    fn keyed(&self, key: &LuaMemberKey) -> Option<Arc<[MemberRef]>> {
        if key.is_none() {
            return None;
        }
        if let Some(by_key) = self
            .lookup
            .as_ref()
            .and_then(|lookup| lookup.by_key.as_ref())
        {
            return by_key.get(key).cloned();
        }
        let members: Vec<MemberRef> = self
            .entries
            .iter()
            .filter(|(_, member_key)| member_key == key)
            .map(|(id, key)| member_ref(id, key))
            .collect();
        (!members.is_empty()).then(|| Arc::from(members))
    }

    /// Distinct non-empty keys of this bucket.
    fn keys(&self) -> impl Iterator<Item = &LuaMemberKey> + '_ {
        let mut seen: HashSet<&LuaMemberKey> = HashSet::new();
        self.entries
            .iter()
            .map(|(_, key)| key)
            .filter(move |key| !key.is_none() && seen.insert(*key))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceMemberIndex {
    owners: HashMap<SemanticId, OwnerMembers>,
    /// Canonical `OwnerId` buckets. Module export / require alias members attach
    /// here so `require("mod").extra` can see members contributed by other files.
    owners_by_id: HashMap<OwnerId, OwnerMembers>,
    paths: HashMap<OwnerId, HashMap<Arc<[LuaMemberKey]>, OwnerMembers>>,
    // IntelliJ-EmmyLua: no per-file key lists. A file leaves with the exports
    // it was added with (the cache's, see `update::apply_file_to_workspace_indexes`),
    // which name the same buckets; the lists were a quarter of the index.
}

impl WorkspaceMemberIndex {
    /// IntelliJ-EmmyLua: drops the whole-bucket lists built on first query.
    /// They are allocated in the middle of an analysis, between its
    /// short-lived tables, and keep those pages from being returned.
    pub(crate) fn release_lists(&mut self) {
        for bucket in self
            .owners
            .values_mut()
            .chain(self.owners_by_id.values_mut())
        {
            bucket.all.take();
        }
    }

    pub(crate) fn memory_bytes(&self) -> u64 {
        let buckets = |bucket: &OwnerMembers| bucket.memory_bytes();
        let table = |len: usize, entry: usize| (len * (entry + 1)) as u64;
        table(
            self.owners.capacity(),
            size_of::<(SemanticId, OwnerMembers)>(),
        ) + self.owners.values().map(buckets).sum::<u64>()
            + table(
                self.owners_by_id.capacity(),
                size_of::<(OwnerId, OwnerMembers)>(),
            )
            + self.owners_by_id.values().map(buckets).sum::<u64>()
            + self
                .paths
                .values()
                .map(|paths| {
                    table(
                        paths.capacity(),
                        size_of::<(Arc<[LuaMemberKey]>, OwnerMembers)>(),
                    ) + paths.values().map(buckets).sum::<u64>()
                })
                .sum::<u64>()
    }

    pub(crate) fn members_of_receiver_key(
        &self,
        root: &OwnerId,
        path: &[LuaMemberKey],
        key: &LuaMemberKey,
    ) -> Option<Arc<[MemberRef]>> {
        let bucket = self.paths.get(root)?.get(path)?;
        bucket.keyed(key)
    }

    fn rebuild_path_caches(&mut self, touched: HashSet<(OwnerId, Arc<[LuaMemberKey]>)>) {
        for (root, path) in touched {
            let Some(paths) = self.paths.get_mut(&root) else {
                continue;
            };
            if let Some(bucket) = paths.get_mut(&path) {
                if bucket.is_empty() {
                    paths.remove(&path);
                } else {
                    bucket.rebuild_caches();
                }
            }
            if paths.is_empty() {
                self.paths.remove(&root);
            }
        }
    }

    fn rebuild_owner_caches<T: Eq + std::hash::Hash>(
        owners: &mut HashMap<T, OwnerMembers>,
        touched: HashSet<T>,
    ) {
        for owner in touched {
            let is_empty = owners.get(&owner).is_none_or(|bucket| bucket.is_empty());
            if is_empty {
                owners.remove(&owner);
            } else if let Some(bucket) = owners.get_mut(&owner) {
                bucket.rebuild_caches();
            }
        }
    }

    pub(crate) fn members_of_owner(&self, owner: &SemanticId) -> Option<Arc<[MemberRef]>> {
        self.owners.get(owner).map(OwnerMembers::all)
    }

    pub(crate) fn members_of_owner_named(
        &self,
        owner: &SemanticId,
        name: &str,
    ) -> Option<Arc<[MemberRef]>> {
        self.owners.get(owner).and_then(|bucket| bucket.named(name))
    }

    pub(crate) fn members_of_owner_id(&self, owner: &OwnerId) -> Option<Arc<[MemberRef]>> {
        self.owners_by_id.get(owner).map(OwnerMembers::all)
    }

    pub(crate) fn members_of_owner_id_named(
        &self,
        owner: &OwnerId,
        name: &str,
    ) -> Option<Arc<[MemberRef]>> {
        self.owners_by_id
            .get(owner)
            .and_then(|bucket| bucket.named(name))
    }

    /// Removes what `add_file` added for `exports`.
    pub(crate) fn remove_file(&mut self, exports: &FileExports) {
        let mut touched_paths = HashSet::new();
        let mut touched_raw: HashSet<SemanticId> = HashSet::new();
        let mut touched_canonical: HashSet<OwnerId> = HashSet::new();
        for member in &exports.members {
            let member_id = &member.member;
            if let Some(key) = &member.path_key
                && let Some(bucket) = self
                    .paths
                    .get_mut(&key.root)
                    .and_then(|paths| paths.get_mut(&key.path))
                && bucket.remove(member_id)
            {
                touched_paths.insert((key.root.clone(), key.path.clone()));
            }
            if !member.is_direct {
                continue;
            }
            if let Some(bucket) = self.owners.get_mut(&member.owner)
                && bucket.remove(member_id)
            {
                touched_raw.insert(member.owner.clone());
            }
            if let Some(bucket) = self.owners_by_id.get_mut(&member.owner_id)
                && bucket.remove(member_id)
            {
                touched_canonical.insert(member.owner_id.clone());
            }
        }
        self.rebuild_path_caches(touched_paths);
        self.rebuild_touched_caches(touched_raw, touched_canonical);
    }

    /// Insert one file's member contributions without rebuilding aggregate caches.
    ///
    /// Returns the `by_file` key lists; callers that batch many files (full
    /// workspace build) call [`Self::rebuild_touched_caches`] once at the end.
    fn add_file_inner(
        &mut self,
        exports: &FileExports,
        touched_raw: &mut HashSet<SemanticId>,
        touched_canonical: &mut HashSet<OwnerId>,
        touched_paths: &mut HashSet<(OwnerId, Arc<[LuaMemberKey]>)>,
    ) {
        for member in &exports.members {
            let member_id = member.member.clone();
            let member_ref = MemberRef {
                file_id: member.file_id,
                id: member_id.clone(),
                name: match &member.key {
                    LuaMemberKey::Name(name) => name.clone(),
                    key => key.to_path().into(),
                },
            };

            if let Some(key) = &member.path_key {
                let bucket = self
                    .paths
                    .entry_ref(&key.root)
                    .or_default()
                    .entry_ref(&key.path)
                    .or_default();
                if bucket.insert(member_id.clone(), member_ref.clone(), key.key.clone()) {
                    touched_paths.insert((key.root.clone(), key.path.clone()));
                }
            }
            if !member.is_direct {
                continue;
            }

            let owner = member.owner.clone();
            let bucket = self.owners.entry(owner.clone()).or_default();
            if bucket.insert(member_id.clone(), member_ref.clone(), member.key.clone()) {
                touched_raw.insert(owner);
            }

            let canonical_owner = member.owner_id.clone();
            let canonical_bucket = self
                .owners_by_id
                .entry(canonical_owner.clone())
                .or_default();
            if canonical_bucket.insert(member_id, member_ref, member.key.clone()) {
                touched_canonical.insert(canonical_owner);
            }
        }
    }

    fn rebuild_touched_caches(
        &mut self,
        touched_raw: HashSet<SemanticId>,
        touched_canonical: HashSet<OwnerId>,
    ) {
        Self::rebuild_owner_caches(&mut self.owners, touched_raw);
        Self::rebuild_owner_caches(&mut self.owners_by_id, touched_canonical);
    }

    /// Raw owner identities present in this workspace bucket.
    fn owner_ids(&self) -> impl Iterator<Item = SemanticId> + '_ {
        self.owners.keys().cloned()
    }

    /// Raw `(owner, name)` keys of one owner in this workspace bucket.
    fn owner_name_keys_of<'a>(
        &'a self,
        owner: &'a SemanticId,
    ) -> impl Iterator<Item = (SemanticId, SmolStr)> + 'a {
        self.owners.get(owner).into_iter().flat_map(move |bucket| {
            bucket
                .keys()
                .filter_map(move |key| key.name().map(|name| (owner.clone(), SmolStr::new(name))))
        })
    }

    pub(crate) fn add_file(&mut self, exports: &FileExports) {
        let mut touched_raw: HashSet<SemanticId> = HashSet::new();
        let mut touched_canonical: HashSet<OwnerId> = HashSet::new();
        let mut touched_paths = HashSet::new();
        self.add_file_inner(
            exports,
            &mut touched_raw,
            &mut touched_canonical,
            &mut touched_paths,
        );
        self.rebuild_touched_caches(touched_raw, touched_canonical);
        self.rebuild_path_caches(touched_paths);
    }
}

/// Member index scoped to a single workspace.
pub(crate) fn build_workspace_member_index(
    db: &SemanticDatabase,
    ws_id: WorkspaceId,
) -> WorkspaceMemberIndex {
    let mut index = WorkspaceMemberIndex::default();
    let mut touched_raw: HashSet<SemanticId> = HashSet::new();
    let mut touched_canonical: HashSet<OwnerId> = HashSet::new();
    let mut touched_paths = HashSet::new();
    for file_id in db.vfs().file_ids() {
        let Some(cache) = db.file_cache(file_id) else {
            continue;
        };
        let exports = cache.exports.as_ref();
        if !file_matches_workspace_id(db, file_id, ws_id) {
            continue;
        }
        index.add_file_inner(
            exports,
            &mut touched_raw,
            &mut touched_canonical,
            &mut touched_paths,
        );
    }
    index.rebuild_touched_caches(touched_raw, touched_canonical);
    index.rebuild_path_caches(touched_paths);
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
    let mut merged: Vec<MemberRef> = Vec::new();
    let mut contributing = 0;
    for &ws_id in ws_ids {
        let Some(index) = members.get(&ws_id) else {
            continue;
        };
        let bucket = match named {
            Some(name) => index.members_of_owner_named(owner, name),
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
        for owner in index.owner_ids() {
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
            if let Some(index) = members.get(&ws_id) {
                name_keys.extend(index.owner_name_keys_of(owner));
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
    /// Every `(bucket, member)` pair, ignoring order: an edited file's members
    /// go to the end of shared buckets, a full build adds files in id order.
    pub(crate) fn contents(&self) -> std::collections::BTreeSet<String> {
        let mut out = std::collections::BTreeSet::new();
        for (owner, bucket) in &self.owners {
            for (member, key) in &bucket.entries {
                out.insert(format!("raw {owner:?} {member:?} {key:?}"));
            }
        }
        for (owner, bucket) in &self.owners_by_id {
            for (member, key) in &bucket.entries {
                out.insert(format!("id {owner:?} {member:?} {key:?}"));
            }
        }
        for (root, paths) in &self.paths {
            for (path, bucket) in paths {
                for (member, key) in &bucket.entries {
                    out.insert(format!("path {root:?} {path:?} {member:?} {key:?}"));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod owner_members_tests {
    use super::*;
    use crate::FileId;
    use rowan::{TextRange, TextSize};

    fn member(file: u32, at: u32, name: &str) -> (SemanticId, MemberRef, LuaMemberKey) {
        let file_id = FileId::new(file);
        let id = SemanticId::member(file_id, TextRange::at(TextSize::new(at), TextSize::new(1)));
        let member = MemberRef {
            file_id,
            id: id.clone(),
            name: name.into(),
        };
        (id, member, LuaMemberKey::Name(name.into()))
    }

    fn names(members: &[MemberRef]) -> Vec<&str> {
        members.iter().map(|member| member.name.as_str()).collect()
    }

    /// Small and large buckets answer the same queries; only the lookup maps differ.
    #[test]
    fn small_and_large_buckets_keep_order_keys_and_dedup() {
        for count in [3, SMALL_BUCKET, SMALL_BUCKET + 5, 100] {
            let mut bucket = OwnerMembers::default();
            for i in 0..count {
                let name = if i % 2 == 0 { "even" } else { "odd" };
                let (id, member, key) = member(1, i as u32 * 10, name);
                assert!(bucket.insert(id.clone(), member.clone(), key.clone()));
                assert!(!bucket.insert(id, member, key), "duplicate id is ignored");
            }
            bucket.rebuild_caches();
            assert_eq!(bucket.all().len(), count);
            assert_eq!(
                bucket.named("even").map(|m| m.len()),
                Some(count.div_ceil(2))
            );
            assert_eq!(bucket.named("odd").map(|m| m.len()), Some(count / 2));
            assert!(bucket.named("missing").is_none());
            assert_eq!(bucket.keys().count(), 2);

            let (first, _, _) = member(1, 0, "even");
            assert!(bucket.remove(&first));
            assert!(!bucket.remove(&first));
            bucket.rebuild_caches();
            assert_eq!(bucket.all().len(), count - 1);
            assert_eq!(names(&bucket.all())[0], "odd", "source order kept");
            assert_eq!(bucket.lookup.is_some(), count - 1 > SMALL_BUCKET);
            let by_key = bucket.lookup.as_ref().and_then(|l| l.by_key.as_ref());
            assert_eq!(by_key.is_some(), count - 1 > SMALL_BUCKET);
        }
    }

    /// A bucket found in one workspace is not copied into the aggregate cache;
    /// one found in two is merged in workspace order.
    #[test]
    fn aggregates_only_keep_owners_shared_by_workspaces() {
        let owner = SemanticId::Name("Shared".into());
        let only_main = SemanticId::Name("OnlyMain".into());
        let mut main = WorkspaceMemberIndex::default();
        let mut lib = WorkspaceMemberIndex::default();
        let add = |index: &mut WorkspaceMemberIndex, owner: &SemanticId, file: u32, name: &str| {
            let (id, member, key) = member(file, 0, name);
            index
                .owners
                .entry(owner.clone())
                .or_default()
                .insert(id, member, key);
            index.owners.get_mut(owner).unwrap().rebuild_caches();
        };
        add(&mut main, &owner, 1, "a");
        add(&mut lib, &owner, 2, "b");
        add(&mut lib, &owner, 4, "a");
        add(&mut main, &only_main, 3, "c");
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
