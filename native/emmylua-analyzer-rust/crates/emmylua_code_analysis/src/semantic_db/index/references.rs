//! Per-file reference tables and the workspace's reverse indexes over them.
//!
//! IntelliJ-EmmyLua: the tables are flat arrays and the reverse indexes only
//! name files. A file's own uses of its own locals and tables (nearly all uses)
//! are in its table alone, nothing workspace-wide repeats them.

use hashbrown::{HashMap, HashSet};
use rowan::TextRange;
use smol_str::SmolStr;
use std::hash::{Hash, Hasher};

use emmylua_parser::{LuaAstNode, LuaCallExpr, LuaExpr, LuaLiteralToken};

use crate::FileId;
use crate::semantic_db::SemanticDatabase;
use crate::semantic_db::def::{
    AccessPathRef, DeclKind, DependencyKey, LuaMemberKey, MemberPathKey, OwnerId, SemanticId,
    TypeScope,
};
use crate::semantic_db::query::{
    canonical_owner_id, module_file_from, resolve_member_id, resolve_name, resolve_owner_ids,
    resolve_type_def,
};

/// What a use resolves to: a declaration or a member, by the place it is declared at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UseTarget {
    pub(crate) file_id: FileId,
    range: TextRange,
    is_member: bool,
}

impl UseTarget {
    pub(crate) fn of(id: &SemanticId) -> Option<Self> {
        let (file_id, range, is_member) = match id {
            SemanticId::Decl(key) => (key.file_id, key.name_range, false),
            SemanticId::Member(key) => (key.file_id, key.key_range, true),
            SemanticId::TypeDef(_) | SemanticId::Signature(_) | SemanticId::Name(_) => return None,
        };
        Some(Self {
            file_id,
            range,
            is_member,
        })
    }

    fn sort_key(&self) -> (u32, u32, u32, bool) {
        (
            self.file_id.id,
            self.range.start().into(),
            self.range.end().into(),
            self.is_member,
        )
    }
}

/// The uses in one file, by what they resolve to, and what the file's
/// resolution depends on. Computed per file; editing a file recomputes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FileReferences {
    /// Sorted by target; the number is where the target's `ranges` end (they
    /// start where the previous target's end).
    targets: Box<[(UseTarget, u32)]>,
    ranges: Box<[TextRange]>,
    dependencies: Box<[DependencyHash]>,
}

impl FileReferences {
    fn new(mut uses: Vec<(UseTarget, TextRange)>, dependencies: HashSet<DependencyHash>) -> Self {
        // Stable: the uses of one target stay in the order they were found.
        uses.sort_by_key(|(target, _)| target.sort_key());
        let mut targets: Vec<(UseTarget, u32)> = Vec::new();
        for (index, (target, _)) in uses.iter().enumerate() {
            let end = index as u32 + 1;
            match targets.last_mut() {
                Some((last, last_end)) if last == target => *last_end = end,
                _ => targets.push((*target, end)),
            }
        }
        let mut dependencies: Box<[DependencyHash]> = dependencies.into_iter().collect();
        dependencies.sort_unstable();
        Self {
            targets: targets.into(),
            ranges: uses.into_iter().map(|(_, range)| range).collect(),
            dependencies,
        }
    }

    /// The uses of `target` in this file.
    pub(crate) fn uses_of(&self, target: &UseTarget) -> &[TextRange] {
        let found = self
            .targets
            .binary_search_by_key(&target.sort_key(), |(target, _)| target.sort_key());
        let Ok(index) = found else {
            return &[];
        };
        let start = match index {
            0 => 0,
            _ => self.targets[index - 1].1,
        };
        &self.ranges[start as usize..self.targets[index].1 as usize]
    }
}

/// A `DependencyKey` by its hash. Two keys with one hash make a file refresh
/// once more than it has to, nothing else, so the keys are not kept: they were
/// a quarter of the resident data.
type DependencyHash = u64;

fn dependency_hash(key: &DependencyKey) -> DependencyHash {
    let mut hasher = rustc_hash::FxHasher::default();
    key.hash(&mut hasher);
    hasher.finish()
}

/// Collects the canonical identity-level dependencies of one file.
struct DependencyCollector {
    file_id: FileId,
    keys: HashSet<DependencyHash>,
}

impl DependencyCollector {
    fn insert(&mut self, key: DependencyKey) {
        let is_private = match &key {
            DependencyKey::Member(owner, _) => self.is_private(owner),
            DependencyKey::RuntimeMember(key) => self.is_private(&key.root),
            DependencyKey::Type(TypeScope::File(file_id), _) => *file_id == self.file_id,
            _ => false,
        };
        if !is_private {
            self.keys.insert(dependency_hash(&key));
        }
    }

    /// Whether only an edit of this file can change `owner`'s members. Such an
    /// edit rebuilds the file's references anyway, so it is no dependency.
    fn is_private(&self, owner: &OwnerId) -> bool {
        let owner = match owner {
            OwnerId::Concrete(owner) => owner.file_id(),
            owner => owner.file_local().and_then(|owner| owner.file_id()),
        };
        owner == Some(self.file_id)
    }

    fn insert_runtime_member(
        &mut self,
        db: &SemanticDatabase,
        receiver: AccessPathRef<'_>,
        key: &LuaMemberKey,
    ) {
        if !receiver.is_exact() || key.is_none() {
            return;
        }
        if let Some(root) = canonical_owner_id(db, receiver.root)
            && !self.is_private(&root)
        {
            self.insert(DependencyKey::RuntimeMember(MemberPathKey::new(
                root,
                receiver.keys,
                key.clone(),
            )));
        }
    }
}

pub(crate) fn build_file_references(db: &SemanticDatabase, file_id: FileId) -> FileReferences {
    crate::crash_context::enter_db_file(db, file_id);
    let facts = db.file_facts_of(file_id).expect("file facts expect");
    let tree = db.syntax_tree_of(file_id).expect("syntax tree expect");
    let mut uses: Vec<(UseTarget, TextRange)> = Vec::new();
    let mut deps = DependencyCollector {
        file_id,
        keys: HashSet::new(),
    };

    // Name use sites -> declarations (and identity-level dependencies).
    for name_use in facts.name_uses() {
        if let Some(decl) = resolve_name(db, file_id, name_use.syntax.get_range().start()) {
            push_target_dependencies(db, &decl, &mut deps);
            uses.extend(UseTarget::of(&decl).map(|target| (target, name_use.syntax.get_range())));
        } else if let Some(type_def) = resolve_type_def(db, file_id, name_use.name.clone()) {
            // A bare name may denote a named type without a runtime declaration.
            // Record the type identity so type-surface edits refresh this file.
            push_target_dependencies(db, &type_def.id, &mut deps);
        } else {
            // Unresolved global may be defined by a later file write.
            deps.insert(DependencyKey::Global(name_use.name.clone()));
            // Negative type dependency: a later type with this name may
            // change how this unresolved use resolves.
            deps.insert(DependencyKey::TypeName(name_use.name.clone()));
        }
    }

    // Index expression use sites -> members.
    for member_use in facts.member_uses() {
        if let Some(receiver) = &member_use.receiver {
            deps.insert_runtime_member(db, receiver.borrowed(), &member_use.key);
        }
        if member_use.has_direct_owner()
            && let Some(owner) = &member_use.owner
        {
            insert_member_owner_dependencies(db, owner, &member_use.key, &mut deps);
        }
        if let Some(member_id) = resolve_member_id(db, &facts, member_use) {
            push_target_dependencies(db, &member_id, &mut deps);
            uses.extend(UseTarget::of(&member_id).map(|target| (target, member_use.key_range)));
        }
    }

    // require("mod") -> module identity dependency.
    if let Some(config) = db.config() {
        for call in tree
            .get_red_root()
            .descendants()
            .filter_map(LuaCallExpr::cast)
        {
            if !call.is_require() {
                continue;
            }
            let Some(module_name) = require_module_name_from_call(&call) else {
                continue;
            };
            // Negative dependency: keep the literal (and its last segment)
            // even when resolution fails, so a later module add or rename can
            // refresh this consumer require alias and reference index.
            deps.insert(DependencyKey::ModuleName(module_name.clone()));
            let last_segment = module_name
                .rsplit(['.', '/', '\\'])
                .next()
                .unwrap_or(module_name.as_str());
            if last_segment != module_name.as_str() {
                deps.insert(DependencyKey::ModuleName(SmolStr::new(last_segment)));
            }
            if let Some(module_file) = module_file_from(db, config, &module_name, file_id) {
                deps.insert(DependencyKey::Module(module_file));
            }
        }
    }

    FileReferences::new(uses, deps.keys)
}

/// `require("mod")` literal argument -> module name.
fn require_module_name_from_call(call: &LuaCallExpr) -> Option<SmolStr> {
    let arg = call.get_args_list()?.get_args().next()?;
    let LuaExpr::LiteralExpr(literal) = arg else {
        return None;
    };
    let LuaLiteralToken::String(token) = literal.get_literal()? else {
        return None;
    };
    Some(SmolStr::new(token.get_value()))
}

/// Record canonical dependencies for a resolved semantic target.
fn push_target_dependencies(
    db: &SemanticDatabase,
    target: &SemanticId,
    deps: &mut DependencyCollector,
) {
    match target {
        SemanticId::Name(name) => deps.insert(DependencyKey::Global(SmolStr::new(name.as_str()))),
        SemanticId::TypeDef(key) => {
            deps.insert(DependencyKey::Type(key.scope, key.full_name.clone()));
            deps.insert(DependencyKey::RuntimeValue(key.full_name.clone()));
        }
        SemanticId::Decl(key) => {
            if let Some(facts) = db.file_facts_of(key.file_id)
                && let Some(decl) = facts.decl_by_id(target)
                && matches!(decl.kind, DeclKind::Global)
            {
                deps.insert(DependencyKey::Global(decl.name.clone()));
            }
        }
        SemanticId::Member(key) => {
            if let Some(facts) = db.file_facts_of(key.file_id)
                && let Some(member) = facts.member_by_id(target)
            {
                if let Some(receiver) = member.receiver() {
                    deps.insert_runtime_member(db, receiver, &member.key);
                }
                if member.is_direct() {
                    insert_member_owner_dependencies(db, &member.owner, &member.key, deps);
                }
            }
        }
        SemanticId::Signature(_) => {}
    }
}

/// Record member-key dependencies for every canonical owner identity that may
/// denote the raw owner (global name, named type, module export, local/table owner).
fn insert_member_owner_dependencies(
    db: &SemanticDatabase,
    owner: &SemanticId,
    key: &LuaMemberKey,
    deps: &mut DependencyCollector,
) {
    let mut inserted = false;
    let mut saw_type_owner = false;
    for owner_id in resolve_owner_ids(db, owner) {
        if matches!(&owner_id, OwnerId::Type(..)) {
            saw_type_owner = true;
        }
        deps.insert(DependencyKey::Member(owner_id, key.clone()));
        inserted = true;
    }
    if !inserted {
        deps.insert(DependencyKey::Member(
            OwnerId::Concrete(owner.clone()),
            key.clone(),
        ));
    }
    if !saw_type_owner && let SemanticId::Name(name) = owner {
        deps.insert(DependencyKey::TypeName(SmolStr::new(name.as_str())));
    }
}

/// The files that refer to each key. Nearly every key has one, so that one is
/// kept in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FilesByKey<K: Eq + Hash>(HashMap<K, FileSet>);

#[derive(Debug, Clone, PartialEq, Eq)]
enum FileSet {
    One(FileId),
    Many(Box<HashSet<FileId>>),
}

impl<K: Clone + Eq + Hash> FilesByKey<K> {
    fn insert(&mut self, key: K, file_id: FileId) {
        self.0
            .entry(key)
            .and_modify(|files| match files {
                FileSet::One(one) if *one == file_id => {}
                FileSet::One(one) => {
                    *files = FileSet::Many(Box::new(HashSet::from_iter([*one, file_id])));
                }
                FileSet::Many(many) => {
                    many.insert(file_id);
                }
            })
            .or_insert(FileSet::One(file_id));
    }

    fn remove(&mut self, key: &K, file_id: FileId) {
        let Some(files) = self.0.get_mut(key) else {
            return;
        };
        let is_empty = match files {
            FileSet::One(one) => *one == file_id,
            FileSet::Many(many) => {
                many.remove(&file_id);
                many.is_empty()
            }
        };
        if is_empty {
            self.0.remove(key);
        }
    }

    fn get(&self, key: &K) -> Vec<FileId> {
        match self.0.get(key) {
            None => Vec::new(),
            Some(FileSet::One(one)) => vec![*one],
            Some(FileSet::Many(many)) => many.iter().copied().collect(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// Heap bytes (see `semantic_db::memory`).
    pub(crate) fn memory_bytes(&self) -> u64 {
        crate::semantic_db::memory::map_heap(&self.0)
    }
}

/// The reverse of every file's `FileReferences`, for all workspaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReferenceIndex {
    /// The files that use a declaration or member of another file.
    pub(crate) users: FilesByKey<UseTarget>,
    /// The files whose resolution depends on a canonical key.
    pub(crate) dependents: FilesByKey<DependencyHash>,
}

impl Default for ReferenceIndex {
    fn default() -> Self {
        Self {
            users: FilesByKey(HashMap::new()),
            dependents: FilesByKey(HashMap::new()),
        }
    }
}

impl FilesByKey<UseTarget> {
    fn add_users(&mut self, file_id: FileId, references: &FileReferences) {
        for (target, _) in &references.targets {
            if target.file_id != file_id {
                self.insert(*target, file_id);
            }
        }
    }
}

impl FilesByKey<DependencyHash> {
    fn add_dependencies(&mut self, file_id: FileId, references: &FileReferences) {
        for key in &references.dependencies {
            self.insert(*key, file_id);
        }
    }
}

impl ReferenceIndex {
    /// The index of these files, its two halves side by side.
    pub(crate) fn build(files: &[(FileId, &FileReferences)]) -> Self {
        let (users, dependents) = rayon::join(
            || {
                let mut users = FilesByKey(HashMap::new());
                for (file_id, references) in files {
                    users.add_users(*file_id, references);
                }
                users
            },
            || {
                let mut dependents = FilesByKey(HashMap::new());
                for (file_id, references) in files {
                    dependents.add_dependencies(*file_id, references);
                }
                dependents
            },
        );
        Self { users, dependents }
    }

    pub(crate) fn add_file(&mut self, file_id: FileId, references: &FileReferences) {
        self.users.add_users(file_id, references);
        self.dependents.add_dependencies(file_id, references);
    }

    /// Removes what `add_file` added for `references`.
    pub(crate) fn remove_file(&mut self, file_id: FileId, references: &FileReferences) {
        for (target, _) in &references.targets {
            if target.file_id != file_id {
                self.users.remove(target, file_id);
            }
        }
        for key in &references.dependencies {
            self.dependents.remove(key, file_id);
        }
    }

    /// The files that may use `target`, its own file among them.
    pub(crate) fn files_using(&self, target: &UseTarget) -> Vec<FileId> {
        let mut files = self.users.get(target);
        files.push(target.file_id);
        files
    }

    /// The files to refresh when `key` changed.
    pub(crate) fn dependents_of(&self, key: &DependencyKey) -> Vec<FileId> {
        self.dependents.get(&dependency_hash(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(file: u32, at: u32) -> UseTarget {
        UseTarget::of(&SemanticId::decl(FileId::new(file), range(at))).unwrap()
    }

    fn range(at: u32) -> TextRange {
        TextRange::at(at.into(), 1.into())
    }

    fn references(uses: &[(UseTarget, u32)], dependencies: &[DependencyHash]) -> FileReferences {
        FileReferences::new(
            uses.iter()
                .map(|(target, at)| (*target, range(*at)))
                .collect(),
            dependencies.iter().copied().collect(),
        )
    }

    #[test]
    fn uses_are_grouped_by_target_in_the_order_found() {
        let (a, b, c) = (target(1, 5), target(2, 0), target(1, 40));
        let table = references(&[(b, 9), (a, 7), (b, 3), (a, 8), (c, 1)], &[]);
        assert_eq!(table.uses_of(&a), [range(7), range(8)]);
        assert_eq!(table.uses_of(&b), [range(9), range(3)]);
        assert_eq!(table.uses_of(&c), [range(1)]);
        assert!(table.uses_of(&target(3, 5)).is_empty());
        // A member and a declaration can start at one place.
        let member = UseTarget::of(&SemanticId::member(FileId::new(1), range(5))).unwrap();
        assert!(table.uses_of(&member).is_empty());
        assert!(FileReferences::default().uses_of(&a).is_empty());
    }

    #[test]
    fn the_index_names_other_files_only_and_forgets_removed_ones() {
        let sorted = |mut files: Vec<FileId>| {
            files.sort();
            files.into_iter().map(|file| file.id).collect::<Vec<_>>()
        };
        let shared = target(1, 5);
        let (own, one, two) = (
            references(&[(shared, 1), (target(1, 9), 2)], &[7]),
            references(&[(shared, 1)], &[7, 8]),
            references(&[(shared, 4)], &[7]),
        );
        let mut index = ReferenceIndex::default();
        index.add_file(FileId::new(1), &own);
        assert_eq!(index.users.len(), 0, "a file's uses of its own locals");
        index.add_file(FileId::new(2), &one);
        index.add_file(FileId::new(3), &two);
        assert_eq!(sorted(index.files_using(&shared)), [1, 2, 3]);
        assert_eq!(sorted(index.dependents.get(&7)), [1, 2, 3]);
        assert_eq!(sorted(index.dependents.get(&8)), [2]);

        index.remove_file(FileId::new(2), &one);
        assert_eq!(sorted(index.files_using(&shared)), [1, 3]);
        assert!(index.dependents.get(&8).is_empty());
        index.remove_file(FileId::new(3), &two);
        index.remove_file(FileId::new(1), &own);
        assert_eq!(index, ReferenceIndex::default());
    }
}
