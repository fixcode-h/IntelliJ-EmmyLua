//! redefined_local: repeated same-name local declarations in the same scope.

use std::collections::HashMap;

use emmylua_parser::LuaAstNode;
use rowan::TextRange;
use smol_str::SmolStr;

use crate::semantic_db::def::{DeclKind, Scope, ScopeKind};
use crate::semantic_model::SemanticModel;
use crate::{DiagnosticCode, FileFacts};

use super::{CheckContext, Checker};

pub struct RedefinedLocalChecker;

impl Checker for RedefinedLocalChecker {
    const CODES: &[DiagnosticCode] = &[DiagnosticCode::RedefinedLocal];

    fn check(context: &mut CheckContext<'_>, semantic_model: &SemanticModel<'_>) {
        let Some(facts) = semantic_model.file_facts() else {
            return;
        };
        let scopes = ScopeTree {
            scopes: facts.scopes(),
            children: ByScope::new(
                facts.scopes().len(),
                facts.scopes().iter().map(|scope| scope.parent),
            ),
            decls: ByScope::new(
                facts.scopes().len(),
                facts.decl_scopes().iter().copied().map(Some),
            ),
        };
        let mut locals = VisibleLocals::default();
        check_scope(context, semantic_model, facts, &scopes, 0, &mut locals);
    }
}

/// The locals visible where the check is, by name, as positions in
/// `FileFacts::decls`. Leaving a scope takes back what it declared.
#[derive(Default)]
struct VisibleLocals {
    by_name: HashMap<SmolStr, u32>,
    /// What each declaration since the start of the file hid.
    hidden: Vec<(SmolStr, Option<u32>)>,
}

impl VisibleLocals {
    fn declare(&mut self, name: SmolStr, decl: u32) {
        let hidden = self.by_name.insert(name.clone(), decl);
        self.hidden.push((name, hidden));
    }

    fn leave_scope(&mut self, declared_before: usize) {
        for (name, hidden) in self.hidden.drain(declared_before..).rev() {
            match hidden {
                Some(decl) => self.by_name.insert(name, decl),
                None => self.by_name.remove(&name),
            };
        }
    }
}

struct ScopeTree<'a> {
    scopes: &'a [Scope],
    children: ByScope,
    decls: ByScope,
}

/// Positions of the elements in each scope, in source order.
struct ByScope {
    /// Where each scope's run starts in `items`, and the end of the last one.
    starts: Vec<u32>,
    items: Vec<u32>,
}

impl ByScope {
    fn new(scope_count: usize, scope_of: impl Iterator<Item = Option<u32>> + Clone) -> Self {
        let mut starts = vec![0; scope_count + 1];
        for scope in scope_of.clone().flatten() {
            starts[scope as usize + 1] += 1;
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        let mut next = starts.clone();
        let mut items = vec![0; starts[scope_count] as usize];
        for (item, scope) in (0..).zip(scope_of) {
            if let Some(scope) = scope {
                let slot = &mut next[scope as usize];
                items[*slot as usize] = item;
                *slot += 1;
            }
        }
        Self { starts, items }
    }

    fn of(&self, scope: u32) -> &[u32] {
        let scope = scope as usize;
        &self.items[self.starts[scope] as usize..self.starts[scope + 1] as usize]
    }
}

fn check_scope(
    context: &mut CheckContext<'_>,
    semantic_model: &SemanticModel<'_>,
    facts: &FileFacts,
    tree: &ScopeTree<'_>,
    scope_idx: u32,
    locals: &mut VisibleLocals,
) {
    if crate::crash_context::stack_exhausted() {
        return;
    }
    let Some(scope) = tree.scopes.get(scope_idx as usize) else {
        return;
    };
    let declared_before = locals.hidden.len();
    check_decls(
        context,
        semantic_model,
        facts,
        tree.decls.of(scope_idx),
        locals,
    );
    for child in tree.children.of(scope_idx) {
        check_scope(context, semantic_model, facts, tree, *child, locals);
    }

    // What these declare stays visible in the scope around them.
    let is_open = matches!(
        scope.kind,
        ScopeKind::FuncStat | ScopeKind::LocalStat | ScopeKind::AssignStat | ScopeKind::Repeat
    );
    if !is_open {
        locals.leave_scope(declared_before);
    }
}

/// Report redefined locals and make the declarations visible.
fn check_decls(
    context: &mut CheckContext<'_>,
    semantic_model: &SemanticModel<'_>,
    facts: &FileFacts,
    decls: &[u32],
    locals: &mut VisibleLocals,
) {
    for index in decls {
        let Some(decl) = facts.decl(*index as usize) else {
            continue;
        };
        if !decl.kind.is_local() || decl.name == "..." || decl.name.starts_with('_') {
            continue;
        }
        if let Some(hidden) = locals.by_name.get(&decl.name) {
            // issue 481: `local a = function(a)` - parameter a does not conflict with the local a of its own initializing closure;
            // `local a; a = function(a)` - the local a has no initializing closure, so report the error.
            let is_param_of_own_closure = decl.kind == DeclKind::Param
                && facts.decl(*hidden as usize).is_some_and(|hidden| {
                    hidden.value_expr_syntax
                        == enclosing_closure_of_param(semantic_model, decl.name_range)
                });
            if !is_param_of_own_closure {
                context.add_diagnostic(
                    DiagnosticCode::RedefinedLocal,
                    decl.name_range,
                    t!("Redefined local variable `%{name}`", name = decl.name),
                );
            }
        }
        locals.declare(decl.name.clone(), *index);
    }
}

/// The `LuaSyntaxId` of the closure containing the parameter name.
fn enclosing_closure_of_param(
    semantic_model: &SemanticModel<'_>,
    param_range: TextRange,
) -> Option<emmylua_parser::LuaSyntaxId> {
    semantic_model
        .enclosing_closure_at(param_range.start())
        .map(|closure| closure.get_syntax_id())
}
