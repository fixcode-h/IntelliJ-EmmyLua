use emmylua_code_analysis::{SemanticDatabase, SemanticId, SemanticModel};
use emmylua_parser::{
    LuaAstNode, LuaDocNameType, LuaSyntaxKind, LuaSyntaxNode, LuaSyntaxToken, LuaTokenKind,
};
use lsp_types::{DocumentHighlight, DocumentHighlightKind};
use rowan::{NodeOrToken, TextRange};

use crate::handlers::common::{
    decl_reference_ranges, indexed_member_ranges, member_name, member_uses_in, type_def_uses_in,
};

pub fn highlight_tokens(
    model: &SemanticModel<'_>,
    db: &SemanticDatabase,
    token: LuaSyntaxToken,
) -> Option<Vec<DocumentHighlight>> {
    let mut result = Vec::new();
    // Type doc name (`---@type Foo` / `---@param x Foo`): highlight same-name type definitions and uses.
    if let Some(name_type) = token.parent_ancestors().find_map(LuaDocNameType::cast) {
        if let Some(name) = name_type.get_name_text()
            && let Some(def) = model.resolve_type_def(&name)
        {
            let definitions = model
                .file_facts()
                .into_iter()
                .flat_map(|facts| facts.type_defs.iter())
                .filter(|other| other.id == def.id)
                .map(|other| other.name_range);
            let uses = type_def_uses_in(model, &def)
                .into_iter()
                .map(|(range, _)| range);
            for range in definitions.chain(uses) {
                push_highlight(
                    model,
                    db,
                    range,
                    Some(DocumentHighlightKind::TEXT),
                    &mut result,
                );
            }
            return Some(result);
        }
    }
    match token.kind().into() {
        LuaTokenKind::TkName => {
            let Some(decl) = model.find_decl(token.clone().into()) else {
                highlight_name(model, db, token, &mut result);
                return Some(result);
            };
            match &decl {
                SemanticId::Decl(_) => highlight_decl_references(model, db, &decl, &mut result),
                SemanticId::Member(_) => {
                    for range in member_ranges_in(model, db, &decl) {
                        push_highlight(model, db, range, None, &mut result);
                    }
                }
                _ => {
                    let _ = highlight_name(model, db, token, &mut result);
                }
            }
        }
        token_kind if is_keyword(token_kind) => {
            highlight_keywords(model, db, token, &mut result);
        }
        _ => {}
    }

    Some(result)
}

fn highlight_decl_references(
    model: &SemanticModel<'_>,
    db: &SemanticDatabase,
    decl: &SemanticId,
    result: &mut Vec<DocumentHighlight>,
) {
    let ranges = decl_reference_ranges(db, decl, false);
    for (file_id, range) in ranges {
        // document_highlight only cares about the current file.
        if file_id != model.file_id() {
            continue;
        }
        push_highlight(model, db, range, None, result);
    }
    // Declaration name (write position): only handle declarations in the current file to avoid converting ranges from other files into this document.
    if let SemanticId::Decl(key) = decl
        && key.file_id == model.file_id()
    {
        push_highlight(
            model,
            db,
            key.name_range,
            Some(DocumentHighlightKind::WRITE),
            result,
        );
    }
}

fn highlight_name(
    model: &SemanticModel<'_>,
    db: &SemanticDatabase,
    token: LuaSyntaxToken,
    result: &mut Vec<DocumentHighlight>,
) -> Option<()> {
    let root = model.chunk()?;
    let token_name = token.text();
    for node_or_token in root.syntax().descendants_with_tokens() {
        if let NodeOrToken::Token(token) = node_or_token
            && token.kind() == LuaTokenKind::TkName.into()
            && token.text() == token_name
        {
            push_highlight(
                model,
                db,
                token.text_range(),
                Some(DocumentHighlightKind::TEXT),
                result,
            );
        }
    }

    Some(())
}

fn is_keyword(kind: LuaTokenKind) -> bool {
    matches!(
        kind,
        LuaTokenKind::TkAnd
            | LuaTokenKind::TkBreak
            | LuaTokenKind::TkDo
            | LuaTokenKind::TkElse
            | LuaTokenKind::TkElseIf
            | LuaTokenKind::TkEnd
            | LuaTokenKind::TkFor
            | LuaTokenKind::TkFunction
            | LuaTokenKind::TkGoto
            | LuaTokenKind::TkIf
            | LuaTokenKind::TkIn
            | LuaTokenKind::TkLocal
            | LuaTokenKind::TkRepeat
            | LuaTokenKind::TkReturn
            | LuaTokenKind::TkThen
            | LuaTokenKind::TkUntil
            | LuaTokenKind::TkWhile
    )
}

fn highlight_keywords(
    model: &SemanticModel<'_>,
    db: &SemanticDatabase,
    token: LuaSyntaxToken,
    result: &mut Vec<DocumentHighlight>,
) -> Option<()> {
    let parent_node = token.parent()?;
    match parent_node.kind().into() {
        LuaSyntaxKind::LocalFuncStat | LuaSyntaxKind::FuncStat => {
            highlight_node_keywords(model, db, parent_node.clone(), result);
            let closure_node = parent_node
                .children()
                .find(|node| node.kind() == LuaSyntaxKind::ClosureExpr.into())?;
            highlight_node_keywords(model, db, closure_node, result);
        }
        _ => {
            highlight_node_keywords(model, db, parent_node, result);
        }
    }

    Some(())
}

fn highlight_node_keywords(
    model: &SemanticModel<'_>,
    db: &SemanticDatabase,
    node: LuaSyntaxNode,
    result: &mut Vec<DocumentHighlight>,
) -> Option<()> {
    for node_or_token in node.children_with_tokens() {
        if let NodeOrToken::Token(token) = node_or_token
            && is_keyword(token.kind().into())
        {
            push_highlight(
                model,
                db,
                token.text_range(),
                Some(DocumentHighlightKind::TEXT),
                result,
            );
        }
    }

    Some(())
}

fn push_highlight(
    model: &SemanticModel<'_>,
    db: &SemanticDatabase,
    range: TextRange,
    kind: Option<DocumentHighlightKind>,
    result: &mut Vec<DocumentHighlight>,
) {
    let Some(document) = db.document(model.file_id()) else {
        return;
    };
    let Some(lsp_range) = document.to_lsp_range(range) else {
        return;
    };
    if result.iter().any(|h| h.range == lsp_range) {
        return;
    }
    result.push(DocumentHighlight {
        range: lsp_range,
        kind,
    });
}

/// Where the model's file declares or uses the field that `member` declares.
fn member_ranges_in(
    model: &SemanticModel<'_>,
    db: &SemanticDatabase,
    member: &SemanticId,
) -> Vec<TextRange> {
    let declarations = model.declarations_of_member(member);
    let mut out: Vec<TextRange> = declarations
        .iter()
        .flat_map(|declaration| indexed_member_ranges(db, declaration, true))
        .filter(|(file_id, _)| *file_id == model.file_id())
        .map(|(_, range)| range)
        .collect();
    if let Some(name) = member_name(model, member) {
        out.extend(member_uses_in(model, name, &declarations));
    }
    out
}
