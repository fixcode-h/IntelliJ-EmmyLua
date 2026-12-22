pub(crate) mod cache;
pub mod flow;
pub mod index_signature;
pub mod infer;
pub mod member;
pub mod render;
pub(crate) mod result_pack;
pub(crate) mod table_constructor;
pub(crate) mod table_value;
pub mod type_check;
pub mod type_eval;

mod access;
mod builtin;
mod closure_return;
mod doc_types;
mod prelude;
mod signature;
mod types;

#[cfg(test)]
mod legacy_visibility_tests;

use std::cell::{Ref, RefCell, RefMut};
use std::rc::Rc;

use emmylua_parser::{LuaSyntaxId, VisibilityKind};
use smol_str::SmolStr;

use crate::semantic_db::def::{AccessPath, LuaMemberKey, SemanticId};
use crate::semantic_db::{AnalysisView, FileView, SemanticDatabase, ShellMemoScope};
use crate::{FileId, LuaFunctionType, LuaType};

/// Lazily allocated query cache shared by a model and its file views.
///
/// A typical `SemanticModel` query only touches a few cache maps (or none at
/// all). Keeping `SemanticLocalCache` inline makes every model ~1KB; this
/// wrapper keeps the model small and allocates the cache on first use.
struct LazyCache {
    inner: RefCell<Option<Box<cache::SemanticLocalCache>>>,
    /// Structural inference results are shared for as long as this cache lives.
    _shells: ShellMemoScope,
}

impl LazyCache {
    fn new(db: &SemanticDatabase) -> Self {
        Self {
            inner: RefCell::default(),
            _shells: ShellMemoScope::new(db),
        }
    }

    fn ensure(&self) {
        if self.inner.borrow().is_none() {
            *self.inner.borrow_mut() = Some(Box::new(cache::SemanticLocalCache::default()));
        }
    }

    fn borrow(&self) -> Ref<'_, cache::SemanticLocalCache> {
        self.ensure();
        Ref::map(self.inner.borrow(), |inner| {
            inner.as_deref().expect("lazy cache initialized")
        })
    }

    fn borrow_mut(&self) -> RefMut<'_, cache::SemanticLocalCache> {
        self.ensure();
        RefMut::map(self.inner.borrow_mut(), |inner| {
            inner.as_deref_mut().expect("lazy cache initialized")
        })
    }

    /// Publish an already computed result only if its dependencies completed.
    fn publish_if_complete(
        &self,
        revision: u64,
        publish: impl FnOnce(&mut cache::SemanticLocalCache),
    ) {
        let mut cache = self.borrow_mut();
        if cache.is_complete(revision) {
            publish(&mut cache);
        }
    }
}

/// Semantic model: a per-file access handle, only through the semantic analysis layer.
pub struct SemanticModel<'db> {
    view: FileView<'db>,

    /// Query results and recursion state shared across `model_for` file views.
    cache: Rc<LazyCache>,
}

/// Member-reference resolution result: index expression -> actual member declaration.
#[derive(Debug, Clone)]
pub struct ResolvedMember {
    /// Member declaration id (`None` when no declaration resolved).
    pub member_id: Option<SemanticId>,
    /// File containing the member declaration (always present when `member_id` has a value).
    pub file_id: Option<FileId>,
    /// Owner before resolution (`SemanticId`).
    pub owner: SemanticId,
    pub receiver: Option<AccessPath>,
    pub key: LuaMemberKey,
    /// Member name.
    pub name: SmolStr,
    /// Member declaration type (`type_of_member` projection).
    pub member_type: Option<LuaType>,
    /// Member visibility (@field/@private tags).
    pub visibility: Option<VisibilityKind>,
    /// Whether this is a method definition (runtime closure signature `is_method`).
    pub is_method: bool,
}

impl ResolvedMember {
    /// Lazy member type (avoids re-entrant recursion between resolve_member and type_of_member).
    pub fn member_type(&self, model: &SemanticModel<'_>) -> Option<LuaType> {
        let member_id = self.member_id.as_ref()?;
        model.type_of_member(member_id)
    }
}

/// Semantic info at a syntax location (node / token): type + semantic declaration identity.
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticInfo {
    /// Type at this location (`Unknown` = no type / inference failed).
    pub typ: LuaType,
    /// Semantic declaration identity (Decl / Member / TypeDef).
    pub decl: Option<SemanticId>,
}

/// Shared call-site analysis computed once per Lua call expression during a file check.
#[derive(Clone)]
pub(crate) struct CallSiteAnalysis {
    /// Callable signatures extracted from the callee (including overloads and member fallbacks).
    pub(crate) candidates: Vec<LuaFunctionType>,
    /// Flow-sensitive types of the actual call arguments.
    pub(crate) arg_types: Vec<LuaType>,
    /// Whether the call uses `:` syntax.
    pub(crate) colon_call: bool,
    /// Type of the implicit receiver for colon calls (`Unknown` otherwise).
    pub(crate) receiver_ty: LuaType,
    /// Explicit generic arguments written in call syntax (`f<T>(...)`).
    pub(crate) explicit_generics: Vec<LuaSyntaxId>,
}

impl<'db> SemanticModel<'db> {
    pub fn new(db: &'db SemanticDatabase, file_id: FileId) -> Self {
        crate::crash_context::note_stack_top();
        Self {
            view: AnalysisView::new(db).file(file_id),
            cache: Rc::new(LazyCache::new(db)),
        }
    }

    pub(crate) fn db(&self) -> &'db SemanticDatabase {
        self.view.db()
    }
    pub(crate) fn analysis(&self) -> AnalysisView<'db> {
        self.view.analysis()
    }
}

#[cfg(test)]
mod size_tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn semantic_model_stays_small() {
        let size = size_of::<SemanticModel<'static>>();
        assert!(
            size <= 64,
            "SemanticModel grew to {size} bytes; keep heavy caches boxed/lazy"
        );
    }
}
