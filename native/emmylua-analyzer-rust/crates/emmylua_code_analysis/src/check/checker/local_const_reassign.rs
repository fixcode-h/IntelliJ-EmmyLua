//! local_const_reassign: reassignment of `<const>` local variables / for-loop variables.
//!
//! Mirrors the old `diagnostic::checker::local_const_reassign`:
//! `<const>` locals -> `LocalConstReassign`; for-loop variables -> `IterVariableReassign`.

use emmylua_parser::{LuaAssignStat, LuaAstNode};

use crate::DiagnosticCode;
use crate::semantic_db::def::DeclKind;
use crate::semantic_model::SemanticModel;

use super::{CheckContext, Checker};

pub struct LocalConstReassignChecker;

impl Checker for LocalConstReassignChecker {
    const CODES: &[DiagnosticCode] = &[
        DiagnosticCode::LocalConstReassign,
        DiagnosticCode::IterVariableReassign,
    ];

    fn check(context: &mut CheckContext<'_>, semantic_model: &SemanticModel<'_>) {
        let Some(facts) = semantic_model.file_facts() else {
            return;
        };
        let tree = semantic_model.syntax_tree();
        let root = tree.map(|t| t.get_red_root());
        for decl in &facts.decls {
            let (is_const, is_iter) = match decl.kind {
                DeclKind::Local { is_const, is_iter } => (is_const, is_iter),
                _ => continue,
            };
            if !is_const && !is_iter {
                continue;
            }
            for use_syntax in facts.references_to(decl) {
                let Some(root) = &root else { continue };
                let Some(node) = use_syntax.to_node_from_root(root) else {
                    continue;
                };
                let is_write = node
                    .parent()
                    .and_then(LuaAssignStat::cast)
                    .is_some_and(|assign| {
                        let (vars, _) = assign.get_var_and_expr_list();
                        vars.iter().any(|var| var.syntax() == &node)
                    });
                if !is_write {
                    continue;
                }
                // The write position resolves to this const declaration -> reassignment.
                if semantic_model
                    .resolve_name(use_syntax.get_range().start())
                    .is_some_and(|decl_id| decl_id == decl.id())
                {
                    if is_iter {
                        context.add_diagnostic(
                            DiagnosticCode::IterVariableReassign,
                            use_syntax.get_range(),
                            t!("Should not reassign to iter variable."),
                        );
                    } else {
                        context.add_diagnostic(
                            DiagnosticCode::LocalConstReassign,
                            use_syntax.get_range(),
                            t!("Cannot reassign to a constant variable."),
                        );
                    }
                }
            }
        }
    }
}
