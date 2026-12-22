use emmylua_code_analysis::{DeclKind, LuaMemberKey, SemanticDatabase, SemanticId, SemanticModel};
use emmylua_parser::{
    LuaAssignStat, LuaAstNode, LuaDocTagField, LuaExpr, LuaFuncStat, LuaIndexExpr, LuaStat,
    LuaSyntaxToken, LuaTableField,
};
use lsp_types::Location;
use rayon::prelude::*;

use crate::handlers::common::{decl_reference_ranges, indexed_member_ranges, unique};

pub fn search_implementations(
    model: &SemanticModel<'_>,
    db: &SemanticDatabase,
    token: LuaSyntaxToken,
) -> Option<Vec<Location>> {
    let mut result = Vec::new();
    let semantic_decl = model.find_decl(token.into())?;
    match &semantic_decl {
        SemanticId::TypeDef(key) => {
            for def in model.type_defs_in_scope(key.scope, &key.full_name).iter() {
                push_location(db, def.file_id, def.name_range, &mut result);
            }
        }
        SemanticId::Member(_) => {
            search_member_implementations(db, &semantic_decl, &mut result);
        }
        SemanticId::Decl(_) => {
            search_decl_implementations(db, &semantic_decl, &mut result);
        }
        _ => {}
    }
    Some(result)
}

fn search_member_implementations(
    db: &SemanticDatabase,
    member: &SemanticId,
    result: &mut Vec<Location>,
) -> Option<()> {
    let mut ranges = indexed_member_ranges(db, member, true);
    // Other definition sites of the same member key (`@field` / table field / runtime assignment / method implementation) are also implementation positions.
    if let Some(key) = member_key(db, member) {
        ranges.extend(db.search_files(|model| {
            model
                .members()
                .into_iter()
                .flatten()
                .filter(|other| other.key == key)
                .filter_map(|other| Some((model.file_id(), other.id().member_key_range()?)))
                .collect()
        }));
    }
    // Telling them apart takes the syntax trees of their files, which are parsed again here.
    let implementations: Vec<(bool, Location)> = unique(ranges)
        .into_par_iter()
        .filter_map(|(file_id, range)| {
            let model = SemanticModel::new(db, file_id);
            if !is_implementation_position(&model, range) {
                return None;
            }
            let location = make_location(db, file_id, range)?;
            Some((is_signature_position(&model, range), location))
        })
        .collect();
    // Signature implementations (method definitions) come first.
    let (signatures, others): (Vec<_>, Vec<_>) = implementations
        .into_iter()
        .partition(|(is_signature, _)| *is_signature);
    result.extend(signatures.into_iter().chain(others).map(|(_, at)| at));
    Some(())
}

/// Whether a position is an implementation position: an index key that is a `function T:m()` method name or a `T.x = v` lvalue.
fn is_implementation_position(model: &SemanticModel<'_>, range: rowan::TextRange) -> bool {
    let Some(chunk) = model.chunk() else {
        return false;
    };
    let Some(token) = chunk.syntax().token_at_offset(range.start()).right_biased() else {
        return false;
    };
    let Some(parent) = token.parent() else {
        return false;
    };
    if let Some(index_expr) = LuaIndexExpr::cast(parent.clone()) {
        let Some(stat) = index_expr.ancestors::<LuaStat>().next() else {
            return false;
        };
        if matches!(stat, LuaStat::FuncStat(_)) {
            return true;
        }
        if let LuaStat::AssignStat(assign_stat) = &stat {
            let (vars, _) = assign_stat.get_var_and_expr_list();
            return vars.iter().any(|var| {
                var.syntax()
                    .text_range()
                    .contains(index_expr.syntax().text_range().start())
            });
        }
        return false;
    }
    // `@field x` / table field definition positions.
    if LuaDocTagField::can_cast(parent.kind().into()) {
        return true;
    }
    if let Some(table_field) = LuaTableField::cast(parent.clone()) {
        return table_field.is_assign_field();
    }
    false
}

/// Whether this is a method signature definition (a function member definition position).
fn is_signature_position(model: &SemanticModel<'_>, range: rowan::TextRange) -> bool {
    let Some(chunk) = model.chunk() else {
        return false;
    };
    let Some(token) = chunk.syntax().token_at_offset(range.start()).right_biased() else {
        return false;
    };
    let Some(parent) = token.parent() else {
        return false;
    };
    if let Some(index_expr) = LuaIndexExpr::cast(parent.clone()) {
        return index_expr.ancestors::<LuaFuncStat>().next().is_some();
    }
    false
}

fn search_decl_implementations(
    db: &SemanticDatabase,
    decl: &SemanticId,
    result: &mut Vec<Location>,
) -> Option<()> {
    // Implementation positions are declaration names plus assignment lvalues; plain reads are not implementations.
    let implementations: Vec<Location> = decl_reference_ranges(db, decl, true)
        .into_par_iter()
        .filter(|(file_id, range)| {
            is_decl_implementation_position(&SemanticModel::new(db, *file_id), decl, *range)
        })
        .filter_map(|(file_id, range)| make_location(db, file_id, range))
        .collect();
    result.extend(implementations);
    // Same-name globals: partial classes / global variables may each use `x = {}` in multiple files,
    // and these assignments are implementation positions for the same global name.
    if let SemanticId::Decl(decl_key) = decl {
        let model = SemanticModel::new(db, decl_key.file_id);
        let decl_info = model.file_facts()?.decl_by_id(decl)?;
        if matches!(decl_info.kind, DeclKind::Global) {
            let name = decl_info.name.clone();
            let matched = db.search_files(|model| {
                model
                    .decls()
                    .into_iter()
                    .flatten()
                    .filter(|other| other.name == name && matches!(other.kind, DeclKind::Global))
                    .map(|other| (model.file_id(), other.name_range))
                    .collect()
            });
            for (file_id, range) in matched {
                if let Some(location) = make_location(db, file_id, range)
                    && !result.contains(&location)
                {
                    result.push(location);
                }
            }
        }
    }
    Some(())
}

/// Whether a decl reference position is an "assignment implementation position" (the target of `x = v`, or the declaration name itself).
fn is_decl_implementation_position(
    model: &SemanticModel<'_>,
    decl: &SemanticId,
    range: rowan::TextRange,
) -> bool {
    if let SemanticId::Decl(key) = decl
        && range == key.name_range
    {
        return true;
    }
    let Some(chunk) = model.chunk() else {
        return false;
    };
    let Some(token) = chunk.syntax().token_at_offset(range.start()).right_biased() else {
        return false;
    };
    let Some(parent) = token.parent() else {
        return false;
    };
    let Some(LuaExpr::NameExpr(name_expr)) = LuaExpr::cast(parent) else {
        return false;
    };
    let Some(assign) = name_expr.syntax().parent().and_then(LuaAssignStat::cast) else {
        return false;
    };
    let (vars, _) = assign.get_var_and_expr_list();
    vars.iter()
        .any(|var| var.to_expr().get_syntax_id() == name_expr.get_syntax_id())
}

fn member_key(db: &SemanticDatabase, member: &SemanticId) -> Option<LuaMemberKey> {
    let SemanticId::Member(key) = member else {
        return None;
    };
    let model = SemanticModel::new(db, key.file_id);
    let member = model.file_facts()?.member_by_id(member)?;
    Some(member.key.clone())
}

fn make_location(
    db: &SemanticDatabase,
    file_id: emmylua_code_analysis::FileId,
    range: rowan::TextRange,
) -> Option<Location> {
    let document = db.document(file_id)?;
    let uri = document.get_uri()?;
    let lsp_range = document.to_lsp_range(range)?;
    Some(Location {
        uri,
        range: lsp_range,
    })
}

fn push_location(
    db: &SemanticDatabase,
    file_id: emmylua_code_analysis::FileId,
    range: rowan::TextRange,
    result: &mut Vec<Location>,
) {
    let Some(location) = make_location(db, file_id, range) else {
        return;
    };
    if !result.contains(&location) {
        result.push(location);
    }
}
