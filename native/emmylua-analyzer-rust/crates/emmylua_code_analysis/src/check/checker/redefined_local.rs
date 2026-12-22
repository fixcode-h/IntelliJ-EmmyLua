//! redefined_local: repeated same-name local declarations in the same scope.

use std::collections::HashMap;

use emmylua_parser::LuaAstNode;
use rowan::TextRange;

use crate::semantic_db::def::{DeclKind, Scope, ScopeKind, SemanticId};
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
        let mut parent_locals: HashMap<String, SemanticId> = HashMap::new();
        check_scope(
            context,
            semantic_model,
            facts,
            &scopes,
            0,
            &mut parent_locals,
        );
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
    parent_locals: &mut HashMap<String, SemanticId>,
) {
    if crate::crash_context::stack_exhausted() {
        return;
    }
    let Some(scope) = tree.scopes.get(scope_idx as usize) else {
        return;
    };
    let should_merge = matches!(
        scope.kind,
        ScopeKind::FuncStat | ScopeKind::LocalStat | ScopeKind::AssignStat | ScopeKind::Repeat
    );

    let decls = tree.decls.of(scope_idx);
    let children = tree.children.of(scope_idx);

    // Leaf scope that merges into its parent (the usual `local x = ...` case):
    // mutate the parent map directly instead of cloning it per `local` statement.
    // A flat file with N locals would otherwise copy O(N) entries N times.
    if should_merge && children.is_empty() {
        check_decls(context, semantic_model, facts, decls, parent_locals);
        return;
    }

    let mut current_locals = parent_locals.clone();
    check_decls(context, semantic_model, facts, decls, &mut current_locals);

    for child in children {
        check_scope(
            context,
            semantic_model,
            facts,
            tree,
            *child,
            &mut current_locals,
        );
    }

    if should_merge {
        for (name, decl_id) in current_locals {
            parent_locals.insert(name, decl_id);
        }
    }
}

/// Report redefined locals and insert declarations into the visible-locals map.
fn check_decls(
    context: &mut CheckContext<'_>,
    semantic_model: &SemanticModel<'_>,
    facts: &FileFacts,
    decls: &[u32],
    locals: &mut HashMap<String, SemanticId>,
) {
    for index in decls {
        if let Some(decl) = facts.decl(*index as usize)
            && decl.kind.is_local()
            && decl.name != "..."
            && !decl.name.starts_with('_')
        {
            let name = decl.name.to_string();
            if locals.contains_key(&name) {
                // issue 481: `local a = function(a)` - parameter a does not conflict with the local a of its own initializing closure;
                // `local a; a = function(a)` - the local a has no initializing closure, so report the error.
                let conflicts_with_param_of_own_closure = decl.kind == DeclKind::Param
                    && locals.get(&name).is_some_and(|old_id| {
                        facts.decl_by_id(old_id).is_some_and(|old_decl| {
                            old_decl.value_expr_syntax
                                == enclosing_closure_of_param(semantic_model, decl.name_range)
                        })
                    });
                if !conflicts_with_param_of_own_closure {
                    context.add_diagnostic(
                        DiagnosticCode::RedefinedLocal,
                        decl.name_range,
                        t!("Redefined local variable `%{name}`", name = name),
                    );
                }
            }
            locals.insert(name, decl.id());
        }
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
