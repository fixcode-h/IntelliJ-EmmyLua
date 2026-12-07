//! # unnecessary_if —— if conditions that are always truthy / always falsy

use emmylua_parser::{LuaAstNode, LuaExpr, LuaIfStat, UnaryOperator};

use crate::DiagnosticCode;
use crate::semantic_db::SemanticId;
use crate::semantic_model::SemanticModel;

use super::{CheckContext, Checker};

pub struct UnnecessaryIfChecker;

impl Checker for UnnecessaryIfChecker {
    const CODES: &[DiagnosticCode] = &[DiagnosticCode::UnnecessaryIf];

    fn check(context: &mut CheckContext<'_>, semantic_model: &SemanticModel<'_>) {
        let Some(tree) = semantic_model.syntax_tree() else {
            return;
        };
        let root = tree.get_red_root();
        for if_statement in root.descendants().filter_map(LuaIfStat::cast) {
            if let Some(condition) = if_statement.get_condition_expr() {
                check_condition(context, semantic_model, &condition);
            }
            for clause in if_statement.get_else_if_clause_list() {
                if let Some(condition) = clause.get_condition_expr() {
                    check_condition(context, semantic_model, &condition);
                }
            }
        }
    }
}

fn check_condition(
    context: &mut CheckContext<'_>,
    semantic_model: &SemanticModel<'_>,
    condition: &LuaExpr,
) {
    if reads_unannotated_table_field(semantic_model, condition) {
        return;
    }
    let expr_type = semantic_model.type_of_expr(condition.get_syntax_id());
    if expr_type.is_always_truthy() {
        context.add_diagnostic(
            DiagnosticCode::UnnecessaryIf,
            condition.get_range(),
            t!("Unnecessary `if` statement: this condition is always truthy"),
        );
    } else if expr_type.is_always_falsy() {
        context.add_diagnostic(
            DiagnosticCode::UnnecessaryIf,
            condition.get_range(),
            t!("Impossible `if` statement: this condition is always falsy"),
        );
    }
}

/// IntelliJ-EmmyLua: `local state = { busy = false }` gives `state.busy` the
/// literal type `false` (upstream keeps table-constructor literals), and other
/// writes such as `state.busy = true` in another function are not merged in. So
/// `if state.busy then` anywhere reads as impossible, a false positive on one of
/// the most common Lua patterns. Fields of a table constructor without an
/// annotation are mutable state, not constants: skip conditions that read one
/// (also under `not` and parentheses).
fn reads_unannotated_table_field(semantic_model: &SemanticModel<'_>, condition: &LuaExpr) -> bool {
    let mut expr = condition.clone();
    loop {
        expr = match expr {
            LuaExpr::ParenExpr(paren) => match paren.get_expr() {
                Some(inner) => inner,
                None => return false,
            },
            LuaExpr::UnaryExpr(unary)
                if unary
                    .get_op_token()
                    .is_some_and(|op| op.get_op() == UnaryOperator::OpNot) =>
            {
                match unary.get_expr() {
                    Some(inner) => inner,
                    None => return false,
                }
            }
            _ => break,
        };
    }
    let LuaExpr::IndexExpr(index) = expr else {
        return false;
    };
    let Some(token) = index.get_index_name_token() else {
        return false;
    };
    let Some(SemanticId::Member(key)) = semantic_model
        .semantic_info(token.into())
        .and_then(|info| info.decl)
    else {
        return false;
    };
    let member_id = SemanticId::Member(key.clone());
    semantic_model
        .file_facts_of(key.file_id)
        .and_then(|facts| facts.member_by_id(&member_id))
        .is_some_and(|member| {
            member.doc_type_syntax.is_none() && semantic_model.is_initializer_table_field(member)
        })
}
