//! # What a file shows the rest of the workspace
//!
//! Corresponds to rust-analyzer's DefMap/public surface above ItemTree: the
//! types, globals, members and module value other files can see, as identities;
//! declaration and member types are not computed here (type queries execute
//! lazily by SemanticId).
//!
//! IntelliJ-EmmyLua: nearly all of it is in the file's `FileFacts` already, so
//! it is read from there when a file is added to or removed from the workspace
//! indexes ([`FileSurface`]) instead of being kept as a second copy. Only what
//! the facts cannot give is stored ([`FileExports`]).

use emmylua_parser::{
    LuaAstNode, LuaCallExpr, LuaExpr, LuaLiteralToken, LuaNameExpr, LuaParenExpr, LuaSingleArgExpr,
};

use hashbrown::HashMap;
use smol_str::SmolStr;

use crate::semantic_db::def::{
    Decl, DeclKind, DependencyKey, LuaMemberKey, Member, MemberPathKey, ModuleExport, OwnerId,
    SemanticId, TypeDef, TypeScope,
};
use crate::{Emmyrc, FileId};

use super::SemanticDatabase;
use super::facts::FileFacts;
use super::query::{self};

/// The part of a file's surface that needs more than its own facts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FileExports {
    /// Local `require` aliases (`local M = require("mod")`, `local N = M`).
    ///
    /// The alias target is what makes `function M.extra() end` in another file
    /// attach its member contribution to `OwnerId::Module(mod_file)` instead of
    /// a consumer-local owner.
    pub(crate) aliases: Box<[RequireAlias]>,
    /// Source text of the `---@field [K]` keys, by position in
    /// `FileFacts.members`: an edit of the same length changes nothing else.
    index_key_texts: Box<[(u32, SmolStr)]>,
}

/// One local declaration bound to a required module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RequireAlias {
    /// Alias declaration (`local M` / `local N = M`).
    pub(crate) decl: SemanticId,
    /// Required module file.
    pub(crate) module_file: FileId,
}

impl RequireAlias {
    pub(crate) fn owner_id(&self) -> OwnerId {
        OwnerId::Module(self.module_file)
    }
}

/// Everything a file contributes to the workspace indexes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FileSurface<'a> {
    pub(crate) facts: &'a FileFacts,
    pub(crate) exports: &'a FileExports,
}

impl<'a> FileSurface<'a> {
    pub(crate) fn file_id(&self) -> FileId {
        self.facts.file_id
    }

    /// Types defined in this file (including private ones; the type index uses their scope).
    pub(crate) fn types(&self) -> &'a [TypeDef] {
        &self.facts.type_defs
    }

    /// Global declarations.
    pub(crate) fn globals(&self) -> impl Iterator<Item = &'a Decl> + use<'a> {
        self.facts
            .decls
            .iter()
            .filter(|decl| matches!(decl.kind, DeclKind::Global))
    }

    /// Runtime value identities: `(bare type name, same-name declaration id)`
    /// (`local M = {}` implements `@class M`).
    pub(crate) fn runtime_values(&self) -> impl Iterator<Item = (&'a SmolStr, &'a SemanticId)> {
        let facts = self.facts;
        facts
            .type_defs
            .iter()
            .filter_map(|def| Some((&def.name, &facts.decl_named(def.name.as_str())?.id)))
    }

    /// Module export (top-level `return M`).
    pub(crate) fn module(&self) -> Option<&'a ModuleExport> {
        Some(&self.facts.module_export).filter(|export| !matches!(export, ModuleExport::None))
    }

    /// Members in source order. Overloads are never merged here: every
    /// declaration stays a separate `MemberExport`.
    pub(crate) fn members(self) -> impl Iterator<Item = MemberExport<'a>> {
        let mut index_key_texts = self.exports.index_key_texts.iter().peekable();
        self.facts
            .members
            .iter()
            .enumerate()
            .map(move |(order, member)| {
                let owner_id = self.canonical_owner_id(&member.owner);
                let receiver = member
                    .receiver()
                    .filter(|receiver| receiver.is_exact() && !member.key.is_none());
                let path = receiver.map(|receiver| {
                    let root = match *receiver.root == member.owner {
                        true => owner_id.clone(),
                        false => self.canonical_owner_id(receiver.root),
                    };
                    (root, receiver.keys)
                });
                MemberExport {
                    member,
                    order: order as u32,
                    owner_id,
                    path,
                    index_key_text: index_key_texts
                        .next_if(|(index, _)| *index == order as u32)
                        .map(|(_, text)| text),
                }
            })
    }

    /// Canonical `OwnerId` for a member owner.
    ///
    /// - members of the file's module export target become `OwnerId::Module(file_id)`;
    /// - members reached through a `require` alias become `OwnerId::Module(target_file)`;
    /// - everything else keeps the raw identity mapping.
    fn canonical_owner_id(&self, owner: &SemanticId) -> OwnerId {
        if let Some(module_file) = module_export_owner_file(self.facts, self.file_id(), owner) {
            return OwnerId::Module(module_file);
        }
        if let Some(alias) = self
            .exports
            .aliases
            .iter()
            .find(|alias| &alias.decl == owner)
        {
            return alias.owner_id();
        }
        owner_id_from_semantic_id(self.facts, owner)
    }
}

/// One member as the rest of the workspace sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MemberExport<'a> {
    pub(crate) member: &'a Member,
    /// Source order inside `FileFacts.members`; preserved so overloads stay stable.
    order: u32,
    /// Canonical owner identity.
    pub(crate) owner_id: OwnerId,
    /// 运行时成员的完整路径（根的规范身份和各级键）, 与静态 owner 关联分别给出.
    pub(crate) path: Option<(OwnerId, &'a [LuaMemberKey])>,
    index_key_text: Option<&'a SmolStr>,
}

impl MemberExport<'_> {
    /// The keys a file that resolves to this member depends on.
    pub(crate) fn dependency_keys(&self) -> impl Iterator<Item = DependencyKey> {
        let key = &self.member.key;
        let runtime = self.path.as_ref().map(|(root, path)| {
            DependencyKey::RuntimeMember(MemberPathKey::new(root.clone(), path, key.clone()))
        });
        let owned = (runtime.is_none() || self.member.is_direct())
            .then(|| DependencyKey::Member(self.owner_id.clone(), key.clone()));
        runtime.into_iter().chain(owned)
    }

    /// Whether other files resolve to this member as they did to `old`. The
    /// value is not part of that (`M.x = 1` -> `M.x = 100`): it is read by id.
    pub(crate) fn surface_eq(&self, old: &MemberExport<'_>) -> bool {
        let (new, old_member) = (self.member, old.member);
        self.order == old.order
            && self.owner_id == old.owner_id
            && self.path == old.path
            && self.index_key_text == old.index_key_text
            && new.id == old_member.id
            && new.owner == old_member.owner
            && new.key == old_member.key
            && new.index_key_syntax == old_member.index_key_syntax
            && new.is_direct() == old_member.is_direct()
            && new.is_method == old_member.is_method
            && new.visibility == old_member.visibility
            && new.deprecated == old_member.deprecated
    }
}

/// Convert a raw `SemanticId` owner into a canonical `OwnerId`.
///
/// `Decl` / `Member` are file-local concrete identities; global declarations are
/// normalized to `OwnerId::Global`, and nested table owners to `OwnerId::Table`.
pub(crate) fn owner_id_from_semantic_id(facts: &FileFacts, owner: &SemanticId) -> OwnerId {
    match owner {
        SemanticId::Name(name) => OwnerId::Global(SmolStr::new(name.as_str())),
        SemanticId::TypeDef(key) => OwnerId::Type(key.scope, key.full_name.clone()),
        SemanticId::Decl(key) => match facts.decl_by_id(owner) {
            Some(decl) if matches!(decl.kind, DeclKind::Global) => {
                OwnerId::Global(decl.name.clone())
            }
            _ => OwnerId::Local(key.file_id, key.name_range),
        },
        SemanticId::Member(key) => OwnerId::Table(key.file_id, key.key_range),
        SemanticId::Signature(_) => OwnerId::Concrete(owner.clone()),
    }
}

/// `(scope, full name)` under which the workspace knows a type definition.
pub(crate) fn type_export_key(def: &TypeDef) -> (TypeScope, SmolStr) {
    match &def.id {
        SemanticId::TypeDef(key) => (key.scope, key.full_name.clone()),
        _ => (TypeScope::File(def.file_id), def.full_name.clone()),
    }
}

pub(super) fn build_file_exports(db: &SemanticDatabase, file_id: FileId) -> FileExports {
    crate::crash_context::enter_db_file(db, file_id);
    let facts = db.file_facts_of(file_id).expect("file facts must exist");
    let index_key_texts = facts
        .members
        .iter()
        .enumerate()
        .filter_map(|(order, member)| {
            let root = db.syntax_tree_of(file_id)?.get_red_root();
            let node = member.index_key_syntax?.to_node_from_root(&root)?;
            Some((order as u32, node.text().to_string().into()))
        })
        .collect();
    FileExports {
        aliases: build_require_aliases(db, file_id),
        index_key_texts,
    }
}

/// If `owner` is the raw owner of this file's top-level module export, return the file id.
pub(crate) fn module_export_owner_file(
    facts: &FileFacts,
    file_id: FileId,
    owner: &SemanticId,
) -> Option<FileId> {
    match &facts.module_export {
        ModuleExport::Decl { decl, .. } if decl == owner => Some(file_id),
        ModuleExport::Expr { value_syntax } => match owner {
            SemanticId::Member(key) if key.key_range == value_syntax.get_range() => Some(file_id),
            _ => None,
        },
        _ => None,
    }
}

/// Collect `local M = require("mod")` aliases (including simple local alias chains).
///
/// Uses a fixed-point pass so source order does not matter:
/// `local N = M` resolves once `M` has a known target.
fn build_require_aliases(db: &SemanticDatabase, file_id: FileId) -> Box<[RequireAlias]> {
    let Some(config) = db.config() else {
        return Box::default();
    };
    let facts = db.file_facts_of(file_id).expect("file facts must exist");
    if facts.decls.is_empty() {
        return Box::default();
    }
    let Some(tree) = db.syntax_tree_of(file_id) else {
        return Box::default();
    };
    let root = tree.get_red_root();
    let candidates: Vec<(&Decl, LuaExpr)> = facts
        .decls
        .iter()
        .filter(|decl| decl.kind.is_local())
        .filter_map(|decl| {
            let syntax = decl.value_expr_syntax?;
            let kind = syntax.get_kind();
            // The kinds `require_alias_target` can follow.
            let may_alias = LuaCallExpr::can_cast(kind)
                || LuaParenExpr::can_cast(kind)
                || LuaNameExpr::can_cast(kind);
            let node = may_alias.then(|| syntax.to_node_from_root(&root))??;
            Some((decl, LuaExpr::cast(node)?))
        })
        .collect();
    let mut targets: HashMap<SemanticId, FileId> = HashMap::new();

    // Fixed point: a chain `local A = require(...); local B = A` may be
    // visited in any declaration order.
    let mut changed = true;
    while changed {
        changed = false;
        for (decl, expr) in &candidates {
            if !targets.contains_key(&decl.id)
                && let Some(module_file) = require_alias_target(db, config, facts, expr, &targets)
            {
                targets.insert(decl.id.clone(), module_file);
                changed = true;
            }
        }
    }

    candidates
        .iter()
        .filter_map(|(decl, _)| {
            Some(RequireAlias {
                module_file: targets.remove(&decl.id)?,
                decl: decl.id.clone(),
            })
        })
        .collect()
}

fn require_alias_target(
    db: &SemanticDatabase,
    config: &Emmyrc,
    facts: &FileFacts,
    expr: &LuaExpr,
    targets: &HashMap<SemanticId, FileId>,
) -> Option<FileId> {
    match expr {
        LuaExpr::CallExpr(call) => require_module_file_from_call(db, config, facts.file_id, call),
        LuaExpr::ParenExpr(paren) => {
            require_alias_target(db, config, facts, &paren.get_expr()?, targets)
        }
        LuaExpr::NameExpr(name) => {
            let name_text = name.get_name_text()?;
            let decl = facts.find_visible_decl_before_offset(&name_text, name.get_position())?;
            targets.get(&decl.id).copied()
        }
        _ => None,
    }
}

fn require_module_file_from_call(
    db: &SemanticDatabase,
    config: &Emmyrc,
    caller: FileId,
    call: &LuaCallExpr,
) -> Option<FileId> {
    if !call.is_require() {
        return None;
    }
    let arg = call.get_args_list()?.get_single_arg_expr()?;
    let LuaSingleArgExpr::LiteralExpr(literal) = arg else {
        return None;
    };
    let LuaLiteralToken::String(token) = literal.get_literal()? else {
        return None;
    };
    query::module_file_from(db, config, &token.get_value(), caller)
}
