mod build_semantic_tokens;
mod function_string_highlight;
mod language_injector;
mod semantic_token_builder;

use crate::context::{CancelSource, ClientId, RequestOutcome, ServerContextSnapshot};
use build_semantic_tokens::build_semantic_tokens;
use emmylua_code_analysis::{EmmyLuaAnalysis, FileId};
use lsp_types::{
    ClientCapabilities, SemanticTokens, SemanticTokensFullOptions, SemanticTokensLegend,
    SemanticTokensOptions, SemanticTokensParams, SemanticTokensResult,
    SemanticTokensServerCapabilities, ServerCapabilities,
};

pub use semantic_token_builder::{SemanticTokenModifierKind, SemanticTokenTypeKind};
use tokio_util::sync::CancellationToken;

use super::RegisterCapabilities;

pub async fn on_semantic_token_handler(
    context: ServerContextSnapshot,
    params: SemanticTokensParams,
    cancel_token: CancellationToken,
) -> RequestOutcome<SemanticTokensResult> {
    let uri = params.text_document.uri;
    let client_id = {
        let workspace_manager = context.workspace_manager().lock().await;
        workspace_manager.client_config.client_id
    };
    let cache_key = format!("semantic:{}", uri.as_str());
    let supports_multiline_tokens = context.lsp_features().supports_multiline_tokens();

    // IntelliJ-EmmyLua: requests for one document run one at a time and share
    // the result while nothing is written. Upstream let the newest request
    // cancel the ones before it (`RequestManager::begin`): an editor that asks
    // again while a request is still running (a refresh, a second highlighting
    // pass) got an error for the earlier one and showed the file without
    // semantic colours until something made it ask once more, and every
    // repeated request computed the tokens from scratch.
    // A change the editor sent before this request is applied by the update
    // queue on its own task: wait for it, so that neither the stored result nor
    // a new one is taken from the text before the change.
    context.analysis().wait_for_queued_updates().await;
    let key_owner = context.request_manager().lock_for(&cache_key).await;
    let _guard = key_owner.lock().await;
    if cancel_token.is_cancelled() {
        return RequestOutcome::Cancelled(CancelSource::Client);
    }
    if let Some(tokens) = context.analysis().cached_semantic_tokens(&uri) {
        return RequestOutcome::Ready(tokens);
    }

    let query_context = context.clone();
    let query_uri = uri.clone();
    let outcome = context
        .analysis()
        .query_blocking(move |analysis| {
            // Under the read lock no write can happen: this is the revision of the result.
            let revision = query_context.analysis().revision();
            let file_id = analysis.get_file_id(&query_uri)?;
            let tokens = semantic_token(analysis, file_id, supports_multiline_tokens, client_id)?;
            Some((revision, tokens))
        })
        .await;
    match outcome {
        RequestOutcome::Ready((revision, tokens)) => {
            context
                .analysis()
                .cache_semantic_tokens(uri, revision, tokens.clone());
            RequestOutcome::Ready(tokens)
        }
        RequestOutcome::Missing => RequestOutcome::Missing,
        RequestOutcome::Cancelled(source) => RequestOutcome::Cancelled(source),
    }
}

pub fn semantic_token(
    analysis: &EmmyLuaAnalysis,
    file_id: FileId,
    supports_multiline_tokens: bool,
    client_id: ClientId,
) -> Option<SemanticTokensResult> {
    if !analysis.get_emmyrc().semantic_tokens.enable {
        return None;
    }
    let model = analysis.semantic_model(file_id);
    let document = analysis.db.document(file_id)?;
    let emmyrc = analysis.get_emmyrc();

    let result = build_semantic_tokens(
        &model,
        &document,
        supports_multiline_tokens,
        client_id,
        &emmyrc,
    )?;

    Some(SemanticTokensResult::Tokens(SemanticTokens {
        result_id: None,
        data: result,
    }))
}

pub struct SemanticTokenCapabilities;

impl RegisterCapabilities for SemanticTokenCapabilities {
    fn register_capabilities(
        server_capabilities: &mut ServerCapabilities,
        _client_capabilities: &ClientCapabilities,
    ) {
        server_capabilities.semantic_tokens_provider = Some(
            SemanticTokensServerCapabilities::SemanticTokensOptions(SemanticTokensOptions {
                legend: SemanticTokensLegend {
                    token_modifiers: SemanticTokenModifierKind::all_modifiers(),
                    token_types: SemanticTokenTypeKind::all_types(),
                },
                full: Some(SemanticTokensFullOptions::Bool(true)),
                ..Default::default()
            }),
        );
    }
}
