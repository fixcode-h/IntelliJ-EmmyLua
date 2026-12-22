//! IntelliJ-EmmyLua: inferred return types of functions without `---@return`.
//!
//! A function is typed by inferring its `return` expressions, and those call
//! other unannotated functions; see `cycle_memo` for how the answers are shared.

use emmylua_parser::LuaSyntaxId;

use super::SemanticModel;
use super::cache::QueryCacheScope;
use crate::cycle_memo::CycleMemo;
use crate::{FileId, LuaType};

#[derive(Clone)]
pub(super) struct ClosureReturn {
    ty: LuaType,
    /// Whether every other query it read was finished. Unfinished results are
    /// dropped with the outermost query, like the other provisional entries.
    pub(super) complete: bool,
}

pub(super) type ClosureReturnMemo = CycleMemo<(FileId, LuaSyntaxId), ClosureReturn>;

impl SemanticModel<'_> {
    /// Whether the function's return type is being inferred right now. The
    /// asker gets no answer, so its own result depends on that function.
    pub(crate) fn is_closure_return_in_progress(&self, closure_syntax: LuaSyntaxId) -> bool {
        let key = (self.file_id(), closure_syntax);
        self.cache.borrow_mut().closure_returns.cut_at(&key)
    }

    /// Return type of a function on its own (no call-site argument types).
    pub(crate) fn closure_return_cached(
        &self,
        closure_syntax: LuaSyntaxId,
        infer: impl FnOnce() -> LuaType,
    ) -> LuaType {
        {
            let mut cache = self.cache.borrow_mut();
            if let Some(known) = cache.closure_returns.get(&(self.file_id(), closure_syntax)) {
                if !known.complete {
                    cache.mark_incomplete();
                }
                return known.ty;
            }
        }
        self.infer_closure_return(closure_syntax, true, infer)
    }

    /// Return type of a function under one call's argument types.
    pub(crate) fn closure_return_for_call(
        &self,
        closure_syntax: LuaSyntaxId,
        infer: impl FnOnce() -> LuaType,
    ) -> LuaType {
        self.infer_closure_return(closure_syntax, false, infer)
    }

    fn infer_closure_return(
        &self,
        closure_syntax: LuaSyntaxId,
        remember: bool,
        infer: impl FnOnce() -> LuaType,
    ) -> LuaType {
        if self.is_closure_return_in_progress(closure_syntax) {
            return LuaType::Unknown;
        }
        let key = (self.file_id(), closure_syntax);
        let _query = QueryCacheScope::new(&self.cache);
        let (frame, revision) = {
            let mut cache = self.cache.borrow_mut();
            (cache.closure_returns.enter(key), cache.revision())
        };
        let ty = infer();
        let mut cache = self.cache.borrow_mut();
        let complete = cache.is_complete(revision);
        let result = remember.then(|| ClosureReturn {
            ty: ty.clone(),
            complete,
        });
        cache.closure_returns.leave(key, frame, result);
        ty
    }
}
