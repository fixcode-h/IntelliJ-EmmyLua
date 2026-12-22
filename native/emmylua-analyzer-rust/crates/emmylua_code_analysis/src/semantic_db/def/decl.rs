use emmylua_parser::{LuaSyntaxId, LuaVersionCondition};
use rowan::{TextRange, TextSize};
use smol_str::SmolStr;
use thin_vec::ThinVec;

use crate::FileId;

use super::SemanticId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeclKind {
    /// `local x` / `local x <const>` / for-loop variables.
    /// `is_const`: `<const>` attribute; `is_iter`: `for` loop variable (old `LocalAttribute::IterConst`).
    Local {
        is_const: bool,
        is_iter: bool,
    },
    Param,
    Global,
}

impl DeclKind {
    pub fn is_local(&self) -> bool {
        matches!(self, DeclKind::Local { .. } | DeclKind::Param)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Decl {
    pub file_id: FileId,
    pub name: SmolStr,
    pub kind: DeclKind,
    /// Name token range.
    pub name_range: TextRange,
    /// Initializer expression (uniquely identified by `LuaSyntaxId`; position alone cannot distinguish parent/child expressions).
    pub value_expr_syntax: Option<LuaSyntaxId>,
    /// Multi-return assignment slot (`payload = 1` for `local ok, payload = f()`).
    pub multi_return_index: Option<u32>,
    /// Owning statement (uniquely identified by `LuaSyntaxId`; doc-comment ownership key).
    pub owner_syntax: Option<LuaSyntaxId>,
    /// True for the implicit `self` parameter of colon-defined methods.
    /// Its name range points at the colon so unused-self diagnostics can grey out the colon.
    pub is_implicit_self: bool,
    /// `---@type` annotation type node (uniquely identified by `LuaSyntaxId`).
    pub doc_type_syntax: Option<LuaSyntaxId>,
    /// `---@deprecated` (same comment block as the declaration).
    pub deprecated: bool,
    /// `---@readonly` (annotation owned by this declaration).
    pub readonly: bool,
    /// `---@[lsp_optimization("delayed_definition")]`: type resolution is deferred to a later assignment.
    pub delayed_definition: bool,
    pub(crate) extras: Option<Box<DeclExtras>>,
}

/// What few declarations have. Boxed: a workspace keeps hundreds of thousands
/// of declarations, so a field on `Decl` itself is paid for by all of them.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub(crate) struct DeclExtras {
    pub(crate) module_path: Option<SmolStr>,
    pub(crate) version_conds: ThinVec<LuaVersionCondition>,
}

impl Decl {
    /// Globally unique identity (file + name range).
    pub fn id(&self) -> SemanticId {
        SemanticId::decl(self.file_id, self.name_range)
    }

    /// Module name from `---@module "name"` (resolved as ModuleRef type).
    pub fn module_path(&self) -> Option<&SmolStr> {
        self.extras.as_ref()?.module_path.as_ref()
    }

    /// `---@version` conditions owned by this declaration (works for non-function
    /// declarations such as `bit = {}` as well as closures).
    pub fn version_conds(&self) -> &[LuaVersionCondition] {
        self.extras
            .as_ref()
            .map_or(&[], |extras| extras.version_conds.as_slice())
    }

    pub fn name_offset(&self) -> TextSize {
        self.name_range.start()
    }

    pub fn new(file_id: FileId, name: SmolStr, kind: DeclKind, name_range: TextRange) -> Self {
        Decl {
            file_id,
            name,
            kind,
            name_range,
            value_expr_syntax: None,
            multi_return_index: None,
            owner_syntax: None,
            doc_type_syntax: None,
            is_implicit_self: false,
            deprecated: false,
            readonly: false,
            delayed_definition: false,
            extras: None,
        }
    }
}
