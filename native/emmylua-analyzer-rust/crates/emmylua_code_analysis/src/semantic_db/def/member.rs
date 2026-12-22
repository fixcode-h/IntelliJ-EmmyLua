use std::sync::{Arc, OnceLock};

use emmylua_parser::{LuaSyntaxId, VisibilityKind};
use rowan::TextRange;
use smol_str::SmolStr;

use crate::FileId;

use super::{LuaMemberKey, OwnerId, SemanticId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemberSource {
    DocField,
    TableField { key_expr: Option<LuaSyntaxId> },
    Runtime { access: LuaSyntaxId },
}

/// Cross-file member reference: a member of an owner, declared in `file_id`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MemberRef {
    pub file_id: FileId,
    /// Member declaration identity (`SemanticId::Member`).
    pub id: SemanticId,
    /// Member name (the `x` in `T.x`).
    pub name: SmolStr,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Member {
    pub file_id: FileId,
    /// Member-key token range.
    pub key_range: TextRange,
    /// File-independent lookup key: `Name("Field")` / `Integer(1)`.
    pub key: LuaMemberKey,
    /// Owner (resolved association): `Decl(local)` / `TypeDef(@field)` / `Name(global, resolved in phase 2)` / `Member(nested a.b.c)`.
    pub owner: SemanticId,
    pub source: MemberSource,
    /// Value: `TypeDef` members = doc type nodes; others = expressions.
    pub value_syntax: Option<LuaSyntaxId>,
    /// Inline `---@type` annotation on a table field (`{ ---@type number? vvv = 1 }`).
    pub doc_type_syntax: Option<LuaSyntaxId>,
    /// Where a runtime member is written, when that is not on `owner` itself:
    /// `a.b.c = 1` writes `c` on `a` + `[b]`, and `t.x.y = 1` with a local `t` on
    /// `t` + `[x]` (see [`Member::receiver`]). Boxed: few members have one.
    pub(crate) nested_receiver: Option<Box<AccessPath>>,
    /// Method definition (`:`).
    pub is_method: bool,
    /// Written through an implicit `self`. Record the syntax id of the function in which it is located.
    pub implicit_self: Option<LuaSyntaxId>,
    /// `---@deprecated` (same comment block as `@field`).
    pub deprecated: bool,
    /// Access visibility annotation (`@public`/`@protected`/`@private`/`@package`/`@internal`; default Public).
    pub visibility: VisibilityKind,
    /// `---@readonly` (annotation owned by this member).
    pub readonly: bool,
    /// `---@field x? string` nullable field.
    pub is_nullable: bool,
    pub(crate) extras: Option<Box<MemberExtras>>,
}

/// What few members have, boxed like [`super::decl::DeclExtras`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub(crate) struct MemberExtras {
    pub(crate) module_path: Option<SmolStr>,
    pub(crate) index_key_syntax: Option<LuaSyntaxId>,
}

impl Member {
    /// Globally unique identity = declaration location (file + member-key token range).
    pub fn id(&self) -> SemanticId {
        SemanticId::member(self.file_id, self.key_range)
    }

    /// Module name from `---@module "name"` (resolved as ModuleRef type).
    pub fn module_path(&self) -> Option<&SmolStr> {
        self.extras.as_ref()?.module_path.as_ref()
    }

    /// `---@field [string] any` index signature.
    pub fn index_key_syntax(&self) -> Option<LuaSyntaxId> {
        self.extras.as_ref()?.index_key_syntax
    }

    pub fn new(
        file_id: FileId,
        key_range: TextRange,
        key: LuaMemberKey,
        owner: SemanticId,
        source: MemberSource,
    ) -> Self {
        Member {
            file_id,
            key_range,
            key,
            owner,
            source,
            value_syntax: None,
            doc_type_syntax: None,
            nested_receiver: None,
            is_method: false,
            implicit_self: None,
            deprecated: false,
            visibility: VisibilityKind::Public,
            readonly: false,
            is_nullable: false,
            extras: None,
        }
    }

    pub fn is_runtime(&self) -> bool {
        matches!(self.source, MemberSource::Runtime { .. })
    }

    /// The access path a runtime member is written on (`a.b` of `a.b.c = 1`).
    pub fn receiver(&self) -> Option<AccessPathRef<'_>> {
        self.is_runtime().then(|| match &self.nested_receiver {
            Some(path) => path.as_ref().borrowed(),
            None => AccessPathRef {
                root: &self.owner,
                keys: &[],
            },
        })
    }

    /// 成员是否直接属于根容器; 局部变量的嵌套写入 (`local t; t.a.b = 1`) 只算接收者上的成员.
    pub fn is_direct(&self) -> bool {
        self.receiver()
            .is_none_or(|receiver| receiver.is_exact() && receiver.has_direct_owner())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AccessPath {
    pub root: SemanticId,
    pub keys: Vec<LuaMemberKey>,
}

impl AccessPath {
    pub fn borrowed(&self) -> AccessPathRef<'_> {
        AccessPathRef {
            root: &self.root,
            keys: &self.keys,
        }
    }

    pub fn is_exact(&self) -> bool {
        self.borrowed().is_exact()
    }

    pub fn has_direct_owner(&self) -> bool {
        self.borrowed().has_direct_owner()
    }
}

/// A borrowed [`AccessPath`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AccessPathRef<'a> {
    pub root: &'a SemanticId,
    pub keys: &'a [LuaMemberKey],
}

impl AccessPathRef<'_> {
    pub fn is_exact(&self) -> bool {
        !self.keys.iter().any(LuaMemberKey::is_none)
    }

    pub fn has_direct_owner(&self) -> bool {
        self.keys.is_empty() || matches!(self.root, SemanticId::Name(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberUse {
    pub syntax: LuaSyntaxId,
    pub key: LuaMemberKey,
    pub key_range: TextRange,
    pub key_expr: Option<LuaSyntaxId>,
    pub root_syntax: Option<LuaSyntaxId>,
    pub access_path: Option<AccessPath>,
    pub receiver: Option<AccessPath>,
    pub owner: Option<SemanticId>,
}

impl MemberUse {
    pub fn has_direct_owner(&self) -> bool {
        self.receiver
            .as_ref()
            .is_some_and(AccessPath::has_direct_owner)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MemberPathKey {
    pub root: OwnerId,
    pub path: Arc<[LuaMemberKey]>,
    pub key: LuaMemberKey,
}

impl MemberPathKey {
    pub fn new(root: OwnerId, path: &[LuaMemberKey], key: LuaMemberKey) -> Self {
        MemberPathKey {
            root,
            path: if path.is_empty() {
                static EMPTY: OnceLock<Arc<[LuaMemberKey]>> = OnceLock::new();
                Arc::clone(EMPTY.get_or_init(|| Arc::from(Vec::new())))
            } else {
                Arc::from(path)
            },
            key,
        }
    }
}
