use emmylua_code_analysis::{FileId, SemanticDatabase, SemanticId, SemanticModel};
use emmylua_parser::{
    LuaAssignStat, LuaAstNode, LuaAstToken, LuaCallExpr, LuaClosureExpr, LuaExpr, LuaFuncStat,
    LuaIndexExpr, LuaLocalFuncStat, LuaLocalStat, LuaSyntaxToken, LuaTableField, LuaVarExpr,
};
use lsp_types::{
    CallHierarchyIncomingCall, CallHierarchyItem, CallHierarchyOutgoingCall, SymbolKind,
};
use rayon::prelude::*;
use rowan::TextRange;

use crate::handlers::common::{SemanticIdData, usage_ranges};

/// A function that has a name: `function M:open()`, `local open = function()`, `{ open = function() }`.
pub(super) struct NamedFunction {
    pub id: SemanticId,
    closure: LuaClosureExpr,
}

/// Who uses the function, one entry for each calling function; uses outside of functions are
/// under the file they are in. A function that is only passed on (`list:add(self.open)`) is
/// used as well.
pub(crate) fn incoming_calls(
    db: &SemanticDatabase,
    item: &CallHierarchyItem,
) -> Option<Vec<CallHierarchyIncomingCall>> {
    let id = id_of(item)?;
    let mut files: Vec<(FileId, Vec<TextRange>)> = Vec::new();
    for (file_id, range) in usage_ranges(db, &id) {
        match files.iter_mut().find(|(file, _)| *file == file_id) {
            Some((_, ranges)) => ranges.push(range),
            None => files.push((file_id, vec![range])),
        }
    }
    files.sort_by_key(|(file_id, _)| *file_id);
    let calls = files
        .into_par_iter()
        .flat_map_iter(|(file_id, ranges)| callers_in(db, file_id, ranges).unwrap_or_default())
        .collect();
    Some(calls)
}

fn callers_in(
    db: &SemanticDatabase,
    file_id: FileId,
    mut ranges: Vec<TextRange>,
) -> Option<Vec<CallHierarchyIncomingCall>> {
    let model = SemanticModel::new(db, file_id);
    let document = db.document(file_id)?;
    let chunk = model.chunk()?;
    ranges.sort_by_key(|range| range.start());
    let mut callers: Vec<(Option<SemanticId>, Vec<lsp_types::Range>)> = Vec::new();
    for range in ranges {
        let token = chunk.syntax().token_at_offset(range.start()).right_biased();
        let Some((token, shown)) = token.zip(document.to_lsp_range(range)) else {
            continue;
        };
        let caller = enclosing_function(&model, &token).map(|function| function.id);
        match callers.iter_mut().find(|(known, _)| *known == caller) {
            Some((_, ranges)) => ranges.push(shown),
            None => callers.push((caller, vec![shown])),
        }
    }
    let calls = callers
        .into_iter()
        .filter_map(|(caller, from_ranges)| {
            let from = match caller {
                Some(caller) => item(db, &caller)?,
                None => file_item(db, file_id, from_ranges[0])?,
            };
            Some(CallHierarchyIncomingCall { from, from_ranges })
        })
        .collect();
    Some(calls)
}

/// What the function calls, in the order of the first call.
pub(crate) fn outgoing_calls(
    db: &SemanticDatabase,
    item: &CallHierarchyItem,
) -> Option<Vec<CallHierarchyOutgoingCall>> {
    let id = id_of(item)?;
    let model = SemanticModel::new(db, id.file_id()?);
    // `---@field open fun()` can be what is known of a function that is written elsewhere.
    let (function, file_id) = std::iter::once(id.clone())
        .chain(model.declarations_of_member(&id))
        .find_map(|id| {
            let file_id = id.file_id()?;
            Some((function_declared_by(db, &id)?, file_id))
        })?;
    let model = SemanticModel::new(db, file_id);
    let document = db.document(file_id)?;

    let mut callees: Vec<(SemanticId, Vec<lsp_types::Range>)> = Vec::new();
    for call in function.closure.descendants::<LuaCallExpr>() {
        let Some(name) = called_name(&call) else {
            continue;
        };
        // Calls in a function of its own name are that function's.
        if enclosing_function(&model, &name).is_none_or(|inner| inner.id != function.id) {
            continue;
        }
        let shown = document.to_lsp_range(name.text_range());
        let Some((callee, shown)) = model.find_decl(name.into()).zip(shown) else {
            continue;
        };
        match callees.iter_mut().find(|(known, _)| *known == callee) {
            Some((_, ranges)) => ranges.push(shown),
            None => callees.push((callee, vec![shown])),
        }
    }
    let calls = callees
        .into_iter()
        .filter_map(|(callee, from_ranges)| {
            Some(CallHierarchyOutgoingCall {
                to: self::item(db, &callee)?,
                from_ranges,
            })
        })
        .collect();
    Some(calls)
}

fn called_name(call: &LuaCallExpr) -> Option<LuaSyntaxToken> {
    match call.get_prefix_expr()? {
        LuaExpr::NameExpr(name) => Some(name.get_name_token()?.syntax().clone()),
        LuaExpr::IndexExpr(index) => index.get_index_name_token(),
        _ => None,
    }
}

/// The innermost named function around the token.
pub(super) fn enclosing_function(
    model: &SemanticModel<'_>,
    token: &LuaSyntaxToken,
) -> Option<NamedFunction> {
    token
        .parent_ancestors()
        .filter_map(LuaClosureExpr::cast)
        .find_map(|closure| named_function(model, closure))
}

fn named_function(model: &SemanticModel<'_>, closure: LuaClosureExpr) -> Option<NamedFunction> {
    let parent = closure.syntax().parent()?;
    let value = closure.get_syntax_id();
    let name = if let Some(function) = LuaFuncStat::cast(parent.clone()) {
        name_of_variable(&function.get_func_name()?)?
    } else if let Some(function) = LuaLocalFuncStat::cast(parent.clone()) {
        function
            .get_local_name()?
            .get_name_token()?
            .syntax()
            .clone()
    } else if let Some(assign) = LuaAssignStat::cast(parent.clone()) {
        let (variables, values) = assign.get_var_and_expr_list();
        let at = values
            .iter()
            .position(|expr| expr.get_syntax_id() == value)?;
        name_of_variable(variables.get(at)?)?
    } else if let Some(local) = LuaLocalStat::cast(parent.clone()) {
        let name = local.get_local_name_by_value(LuaExpr::ClosureExpr(closure.clone()))?;
        name.get_name_token()?.syntax().clone()
    } else {
        let key = LuaTableField::cast(parent)?.get_field_key()?.get_range()?;
        closure
            .syntax()
            .parent()?
            .token_at_offset(key.start())
            .right_biased()?
    };
    Some(NamedFunction {
        id: model.find_decl(name.into())?,
        closure,
    })
}

fn name_of_variable(variable: &LuaVarExpr) -> Option<LuaSyntaxToken> {
    match variable {
        LuaVarExpr::NameExpr(name) => Some(name.get_name_token()?.syntax().clone()),
        LuaVarExpr::IndexExpr(index) => index.get_index_name_token(),
    }
}

/// The function that is written where `id` is declared.
fn function_declared_by(db: &SemanticDatabase, id: &SemanticId) -> Option<NamedFunction> {
    let model = SemanticModel::new(db, id.file_id()?);
    let name = declared_name(&model, id)?;
    name.parent_ancestors()
        .find(|node| {
            let kind = node.kind().into();
            LuaFuncStat::can_cast(kind)
                || LuaLocalFuncStat::can_cast(kind)
                || LuaAssignStat::can_cast(kind)
                || LuaLocalStat::can_cast(kind)
                || LuaTableField::can_cast(kind)
        })?
        .children()
        .filter_map(LuaClosureExpr::cast)
        .filter_map(|closure| named_function(&model, closure))
        .find(|function| function.id == *id)
}

fn declared_name(model: &SemanticModel<'_>, id: &SemanticId) -> Option<LuaSyntaxToken> {
    let at = range_of(id)?.start();
    model.chunk()?.syntax().token_at_offset(at).right_biased()
}

fn range_of(id: &SemanticId) -> Option<TextRange> {
    match id {
        SemanticId::Decl(key) => Some(key.name_range),
        SemanticId::Member(key) => Some(key.key_range),
        _ => None,
    }
}

fn id_of(item: &CallHierarchyItem) -> Option<SemanticId> {
    let data: SemanticIdData = serde_json::from_value(item.data.clone()?).ok()?;
    Some(data.semantic_id())
}

pub(super) fn item(db: &SemanticDatabase, id: &SemanticId) -> Option<CallHierarchyItem> {
    let file_id = id.file_id()?;
    let model = SemanticModel::new(db, file_id);
    let document = db.document(file_id)?;
    let range = document.to_lsp_range(range_of(id)?)?;
    let written = declared_name(&model, id)?;
    // `M:open`, or the bare name in a table and in `---@field`.
    let path = written.parent().and_then(LuaIndexExpr::cast);
    let name = path.map_or_else(
        || written.text().to_string(),
        |path| path.syntax().text().to_string(),
    );
    Some(CallHierarchyItem {
        kind: if name.contains(':') {
            SymbolKind::METHOD
        } else {
            SymbolKind::FUNCTION
        },
        name,
        tags: None,
        detail: model.module_name_of(file_id),
        uri: document.get_uri()?,
        range,
        selection_range: range,
        data: serde_json::to_value(SemanticIdData::new(id)?).ok(),
    })
}

/// A file as the caller, for what is called while it loads.
fn file_item(
    db: &SemanticDatabase,
    file_id: FileId,
    range: lsp_types::Range,
) -> Option<CallHierarchyItem> {
    let document = db.document(file_id)?;
    let name = document.get_file_path().file_name()?.to_string_lossy();
    Some(CallHierarchyItem {
        name: name.into_owned(),
        kind: SymbolKind::MODULE,
        tags: None,
        detail: SemanticModel::new(db, file_id).module_name_of(file_id),
        uri: document.get_uri()?,
        range,
        selection_range: range,
        data: None,
    })
}
