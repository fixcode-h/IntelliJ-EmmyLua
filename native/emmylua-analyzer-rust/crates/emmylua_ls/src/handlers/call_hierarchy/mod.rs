mod calls;

use emmylua_code_analysis::EmmyLuaAnalysis;
use emmylua_parser::{LuaAstNode, LuaTokenKind};
use lsp_types::{
    CallHierarchyIncomingCall, CallHierarchyIncomingCallsParams, CallHierarchyItem,
    CallHierarchyOutgoingCall, CallHierarchyOutgoingCallsParams, CallHierarchyPrepareParams,
    ClientCapabilities, Position, ServerCapabilities, Uri,
};
use rowan::TokenAtOffset;
use tokio_util::sync::CancellationToken;

use crate::context::{RequestOutcome, ServerContextSnapshot, snapshot_query};

use super::RegisterCapabilities;
pub(crate) use calls::{incoming_calls, outgoing_calls};

pub async fn on_prepare_call_hierarchy_handler(
    context: ServerContextSnapshot,
    params: CallHierarchyPrepareParams,
    cancel_token: CancellationToken,
) -> RequestOutcome<Vec<CallHierarchyItem>> {
    let at = params.text_document_position_params;
    snapshot_query(context.analysis(), cancel_token, move |analysis| {
        Some(vec![prepare(analysis, &at.text_document.uri, at.position)?])
    })
    .await
}

pub async fn on_incoming_calls_handler(
    context: ServerContextSnapshot,
    params: CallHierarchyIncomingCallsParams,
    cancel_token: CancellationToken,
) -> RequestOutcome<Vec<CallHierarchyIncomingCall>> {
    context.analysis().flush_stale_references().await;
    snapshot_query(context.analysis(), cancel_token, move |analysis| {
        incoming_calls(&analysis.db, &params.item)
    })
    .await
}

pub async fn on_outgoing_calls_handler(
    context: ServerContextSnapshot,
    params: CallHierarchyOutgoingCallsParams,
    cancel_token: CancellationToken,
) -> RequestOutcome<Vec<CallHierarchyOutgoingCall>> {
    snapshot_query(context.analysis(), cancel_token, move |analysis| {
        outgoing_calls(&analysis.db, &params.item)
    })
    .await
}

/// The function at a position: the one named there, or else the one the position is in.
pub(crate) fn prepare(
    analysis: &EmmyLuaAnalysis,
    uri: &Uri,
    position: Position,
) -> Option<CallHierarchyItem> {
    let file_id = analysis.get_file_id(uri)?;
    let model = analysis.semantic_model(file_id);
    let document = analysis.db.document(file_id)?;
    let root = model.chunk()?;
    let offset = document.get_offset(position.line as usize, position.character as usize)?;
    if offset > root.syntax().text_range().end() {
        return None;
    }
    let token = match root.syntax().token_at_offset(offset) {
        TokenAtOffset::Single(token) => token,
        TokenAtOffset::Between(left, right) => {
            if left.kind() == LuaTokenKind::TkName.into() {
                left
            } else {
                right
            }
        }
        TokenAtOffset::None => return None,
    };

    let named = model.semantic_info(token.clone().into());
    let is_function = named.as_ref().is_some_and(|info| info.typ.is_function());
    let named = named.and_then(|info| info.decl);
    let enclosing = || Some(calls::enclosing_function(&model, &token)?.id);
    let id = if is_function {
        named
    } else {
        enclosing().or(named)
    };
    calls::item(&analysis.db, &id?)
}

pub struct CallHierarchyCapabilities;

impl RegisterCapabilities for CallHierarchyCapabilities {
    fn register_capabilities(server_capabilities: &mut ServerCapabilities, _: &ClientCapabilities) {
        server_capabilities.call_hierarchy_provider = Some(true.into());
    }
}
