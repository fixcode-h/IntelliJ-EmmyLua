//! `textDocument/prepareTypeHierarchy`, `typeHierarchy/supertypes` and `typeHierarchy/subtypes`
//! for `---@class` definitions.

use emmylua_code_analysis::{
    EmmyLuaAnalysis, LuaTypeDeclId, SemanticDatabase, SemanticModel, TypeDef, TypeDefKind,
};
use emmylua_parser::{LuaAstNode, LuaFuncStat, LuaIndexExpr, LuaSyntaxToken, LuaTokenKind};
use lsp_types::{
    Position, SymbolKind, TypeHierarchyItem, TypeHierarchyPrepareParams,
    TypeHierarchySubtypesParams, TypeHierarchySupertypesParams, Uri,
};
use rowan::TokenAtOffset;
use tokio_util::sync::CancellationToken;

use crate::context::{RequestOutcome, ServerContextSnapshot, snapshot_query};

pub async fn on_prepare_type_hierarchy_handler(
    context: ServerContextSnapshot,
    params: TypeHierarchyPrepareParams,
    cancel_token: CancellationToken,
) -> RequestOutcome<Vec<TypeHierarchyItem>> {
    let at = params.text_document_position_params;
    snapshot_query(context.analysis(), cancel_token, move |analysis| {
        prepare(analysis, &at.text_document.uri, at.position)
    })
    .await
}

pub async fn on_type_hierarchy_supertypes_handler(
    context: ServerContextSnapshot,
    params: TypeHierarchySupertypesParams,
    cancel_token: CancellationToken,
) -> RequestOutcome<Vec<TypeHierarchyItem>> {
    snapshot_query(context.analysis(), cancel_token, move |analysis| {
        supertypes(&analysis.db, &params.item)
    })
    .await
}

pub async fn on_type_hierarchy_subtypes_handler(
    context: ServerContextSnapshot,
    params: TypeHierarchySubtypesParams,
    cancel_token: CancellationToken,
) -> RequestOutcome<Vec<TypeHierarchyItem>> {
    snapshot_query(context.analysis(), cancel_token, move |analysis| {
        subtypes(&analysis.db, &params.item)
    })
    .await
}

/// The classes at a position: the class named there, the classes of the value there, or else
/// the class whose method the position is in.
pub(crate) fn prepare(
    analysis: &EmmyLuaAnalysis,
    uri: &Uri,
    position: Position,
) -> Option<Vec<TypeHierarchyItem>> {
    let file_id = analysis.get_file_id(uri)?;
    let model = analysis.semantic_model(file_id);
    let document = analysis.db.document(file_id)?;
    let offset = document.get_offset(position.line as usize, position.character as usize)?;
    let root = model.chunk()?;
    if offset > root.syntax().text_range().end() {
        return None;
    }
    let token = match root.syntax().token_at_offset(offset) {
        TokenAtOffset::None => return None,
        TokenAtOffset::Single(token) => token,
        TokenAtOffset::Between(left, right) => {
            if right.kind() == LuaTokenKind::TkName.into() {
                right
            } else {
                left
            }
        }
    };
    let mut classes = classes_of_value(&model, &token);
    if classes.is_empty() {
        classes = classes_of_enclosing_method(&model, &token);
    }
    items(&analysis.db, classes)
}

pub(crate) fn supertypes(
    db: &SemanticDatabase,
    item: &TypeHierarchyItem,
) -> Option<Vec<TypeHierarchyItem>> {
    let (model, id) = class_of(db, item)?;
    items(db, model.base_type_defs(&id))
}

/// The classes that name this one as a parent, in file order.
pub(crate) fn subtypes(
    db: &SemanticDatabase,
    item: &TypeHierarchyItem,
) -> Option<Vec<TypeHierarchyItem>> {
    let (model, id) = class_of(db, item)?;
    let class = model.type_def_of(&id)?;
    // The name as written may leave out the namespace. What the parents are takes the syntax
    // tree, so first look at the text of the parent types.
    let name = id.get_simple_name();
    let found = db.search_files_with(&["@class", name], |model| {
        let (Some(facts), Some(text)) = (model.file_facts(), db.get_file_text(model.file_id()))
        else {
            return Vec::new();
        };
        facts
            .type_defs
            .iter()
            .filter(|def| {
                def.base_types.iter().any(|base| {
                    text.get(std::ops::Range::<usize>::from(base.get_range()))
                        .is_some_and(|written| written.contains(name))
                })
            })
            .filter(|def| {
                model
                    .base_type_defs_in(def)
                    .iter()
                    .any(|base| base.id == class.id)
            })
            .cloned()
            .collect()
    });
    items(db, found)
}

fn classes_of_value(model: &SemanticModel<'_>, token: &LuaSyntaxToken) -> Vec<TypeDef> {
    model
        .semantic_info(token.clone().into())
        .map(|info| classes_only(model.named_type_defs(vec![info.typ])))
        .unwrap_or_default()
}

fn classes_of_enclosing_method(model: &SemanticModel<'_>, token: &LuaSyntaxToken) -> Vec<TypeDef> {
    token
        .parent_ancestors()
        .filter_map(LuaFuncStat::cast)
        .filter_map(|function| {
            let name = LuaIndexExpr::cast(function.get_func_name()?.syntax().clone())?;
            let owner = name.get_prefix_expr()?;
            Some(classes_only(model.named_type_defs(vec![
                model.type_of_expr(owner.get_syntax_id()),
            ])))
        })
        .find(|classes| !classes.is_empty())
        .unwrap_or_default()
}

fn classes_only(mut defs: Vec<TypeDef>) -> Vec<TypeDef> {
    defs.retain(|def| def.kind == TypeDefKind::Class);
    defs
}

fn class_of<'a>(
    db: &'a SemanticDatabase,
    item: &TypeHierarchyItem,
) -> Option<(SemanticModel<'a>, LuaTypeDeclId)> {
    let id = serde_json::from_value(item.data.clone()?).ok()?;
    let file_id = db.lookup_file_id(&item.uri)?;
    Some((SemanticModel::new(db, file_id), id))
}

/// One item for each class, in the given order.
fn items(db: &SemanticDatabase, defs: Vec<TypeDef>) -> Option<Vec<TypeHierarchyItem>> {
    let mut seen = std::collections::HashSet::new();
    let items: Vec<_> = defs
        .into_iter()
        .filter(|def| seen.insert(def.id.clone()))
        .filter_map(|def| item(db, &def))
        .collect();
    (!items.is_empty()).then_some(items)
}

/// A class can be defined in several places; the one in the project is shown rather than one
/// in a library (generated declarations, say).
fn item(db: &SemanticDatabase, def: &TypeDef) -> Option<TypeHierarchyItem> {
    let id = def.type_decl_id();
    let model = SemanticModel::new(db, def.file_id);
    let defs = model.type_defs_of(&id);
    let shown = defs.iter().find(|def| model.is_main_file(def.file_id));
    let def = shown.unwrap_or(def);
    let document = db.document(def.file_id)?;
    let range = document.to_lsp_range(def.name_range)?;
    Some(TypeHierarchyItem {
        name: def.full_name.to_string(),
        kind: SymbolKind::CLASS,
        tags: None,
        detail: model.module_name_of(def.file_id),
        uri: document.get_uri()?,
        range,
        selection_range: range,
        data: serde_json::to_value(id).ok(),
    })
}
