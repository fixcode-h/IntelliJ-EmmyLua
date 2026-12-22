use emmylua_code_analysis::{DeclKind, EmmyLuaAnalysis, SemanticModel};
use lsp_types::{SymbolKind, WorkspaceSymbol, WorkspaceSymbolResponse};
use tokio_util::sync::CancellationToken;

/// if query contains uppercase, do case-sensitive match; otherwise, ignore case
fn match_symbol(text: &str, query: &str) -> bool {
    if query.chars().any(|c| c.is_uppercase()) {
        text.contains(query)
    } else {
        text.to_lowercase().contains(&query.to_lowercase())
    }
}

pub fn build_workspace_symbols(
    analysis: &EmmyLuaAnalysis,
    query: String,
    cancel_token: CancellationToken,
) -> Option<WorkspaceSymbolResponse> {
    let symbols = analysis.db.search_files(|model| {
        if cancel_token.is_cancelled() {
            return Vec::new();
        }
        file_symbols(model, &query).unwrap_or_default()
    });
    Some(WorkspaceSymbolResponse::Nested(symbols))
}

fn file_symbols(model: &SemanticModel<'_>, query: &str) -> Option<Vec<WorkspaceSymbol>> {
    let facts = model.file_facts()?;
    let globals = facts
        .decls
        .iter()
        .filter(|decl| matches!(decl.kind, DeclKind::Global))
        .map(|decl| (&decl.name, decl.name_range, SymbolKind::FUNCTION));
    let types = facts
        .type_defs
        .iter()
        .map(|def| (&def.full_name, def.name_range, SymbolKind::CLASS));
    let matching: Vec<_> = globals
        .chain(types)
        .filter(|(name, ..)| query.is_empty() || match_symbol(name, query))
        .collect();
    if matching.is_empty() {
        return None;
    }
    let document = model.document(model.file_id())?;
    let uri = document.get_uri()?;
    let symbols = matching.into_iter().filter_map(|(name, range, kind)| {
        Some(WorkspaceSymbol {
            name: name.to_string(),
            kind,
            tags: None,
            location: lsp_types::OneOf::Left(lsp_types::Location {
                uri: uri.clone(),
                range: document.to_lsp_range(range)?,
            }),
            container_name: None,
            data: None,
        })
    });
    Some(symbols.collect())
}
