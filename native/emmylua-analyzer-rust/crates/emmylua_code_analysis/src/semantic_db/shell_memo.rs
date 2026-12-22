//! IntelliJ-EmmyLua: memo and cycle guard of the structural inference layer
//! (`expr_type_of` and the loop-variable slots in `query`).
//!
//! Those queries are pure functions of the database, so while a semantic model
//! borrows the database on this thread their results stay valid and are shared
//! by everything that model asks. Without a model (index building) they are
//! only shared within one outermost query.

use std::cell::RefCell;
use std::marker::PhantomData;

use emmylua_parser::LuaSyntaxId;

use super::SemanticDatabase;
use super::def::SemanticId;
use super::types::TypeShell;
use crate::FileId;
use crate::cycle_memo::CycleMemo;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum ShellKey {
    Expr(FileId, LuaSyntaxId),
    /// Loop variable of a generic `for` (`iter_slot_type`).
    IterSlot(FileId, SemanticId),
    /// Return slots of a function (`signature_returns`).
    Returns(FileId, LuaSyntaxId),
}

#[derive(Clone)]
enum Shells {
    One(Option<TypeShell>),
    Slots(Vec<TypeShell>),
}

type ShellMemo = CycleMemo<ShellKey, Shells>;

#[derive(Default)]
struct State {
    /// Database borrowed by the open scopes, and how many there are.
    db: usize,
    scopes: usize,
    memo: ShellMemo,
    /// Queries on a database without an open scope.
    transient: ShellMemo,
}

impl State {
    fn is_scoped(&self, db: &SemanticDatabase) -> bool {
        self.scopes > 0 && self.db == address(db)
    }

    fn memo(&mut self, db: &SemanticDatabase) -> &mut ShellMemo {
        if self.is_scoped(db) {
            &mut self.memo
        } else {
            &mut self.transient
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

fn address(db: &SemanticDatabase) -> usize {
    db as *const SemanticDatabase as usize
}

/// Keeps results alive for as long as a semantic model borrows the database:
/// it cannot change while the model exists. Only one database at a time.
pub(crate) struct ShellMemoScope {
    open: bool,
    /// Tied to the thread it was opened on.
    _not_send: PhantomData<*const ()>,
}

impl ShellMemoScope {
    pub(crate) fn new(db: &SemanticDatabase) -> Self {
        let open = STATE.with_borrow_mut(|state| {
            if state.scopes == 0 {
                state.db = address(db);
            } else if state.db != address(db) {
                return false;
            }
            state.scopes += 1;
            true
        });
        Self {
            open,
            _not_send: PhantomData,
        }
    }
}

impl Drop for ShellMemoScope {
    fn drop(&mut self) {
        if !self.open {
            return;
        }
        // The thread may be shutting down.
        let _ = STATE.try_with(|state| {
            let mut state = state.borrow_mut();
            state.scopes -= 1;
            if state.scopes == 0 {
                state.memo = ShellMemo::default();
            }
        });
    }
}

/// Answer `key` from the memo or with `infer`; `None` when it is already being
/// answered further up the stack.
pub(super) fn memoized(
    db: &SemanticDatabase,
    key: ShellKey,
    infer: impl FnOnce() -> Option<TypeShell>,
) -> Option<TypeShell> {
    let frame = {
        let known = STATE.with_borrow_mut(|state| {
            let memo = state.memo(db);
            if let Some(Shells::One(known)) = memo.get(&key) {
                Err(known)
            } else if memo.cut_at(&key) {
                Err(None)
            } else {
                Ok(memo.enter(key.clone()))
            }
        });
        match known {
            Ok(frame) => frame,
            Err(known) => return known,
        }
    };
    let result = infer();
    STATE.with_borrow_mut(|state| {
        let scoped = state.is_scoped(db);
        let memo = state.memo(db);
        memo.leave(key, frame, Some(Shells::One(result.clone())));
        if !scoped && memo.is_idle() {
            *memo = ShellMemo::default();
        }
    });
    result
}

/// Return slots of a function. Asking again while they are being inferred is
/// fine: the cycle is cut at the `return` expression, not at the function.
pub(super) fn shared_returns(
    db: &SemanticDatabase,
    file_id: FileId,
    closure: LuaSyntaxId,
    infer: impl FnOnce() -> Vec<TypeShell>,
) -> Vec<TypeShell> {
    let key = ShellKey::Returns(file_id, closure);
    let known = STATE.with_borrow_mut(|state| {
        let memo = state.memo(db);
        if let Some(Shells::Slots(slots)) = memo.get(&key) {
            Err(slots)
        } else {
            Ok(memo.observe())
        }
    });
    let frame = match known {
        Ok(frame) => frame,
        Err(slots) => return slots,
    };
    let slots = infer();
    STATE.with_borrow_mut(|state| {
        let scoped = state.is_scoped(db);
        let memo = state.memo(db);
        memo.share(key, frame, Shells::Slots(slots.clone()));
        if !scoped && memo.is_idle() {
            *memo = ShellMemo::default();
        }
    });
    slots
}

/// The current query gave up because the stack budget is used up.
pub(super) fn gave_up(db: &SemanticDatabase) {
    STATE.with_borrow_mut(|state| state.memo(db).cut_at_outermost());
}
