use emmylua_code_analysis::{LuaDocument, SemanticId, SemanticModel};
use emmylua_parser::{LuaAst, LuaAstNode, LuaAstToken, LuaVarExpr};
use lsp_types::CodeLens;
use rowan::TextRange;

use crate::handlers::common::SemanticIdData;

/// A lens on the name of each function; what it says is worked out when it is resolved.
pub fn build_code_lens(model: &SemanticModel<'_>, document: &LuaDocument) -> Option<Vec<CodeLens>> {
    let lenses = model
        .chunk()?
        .descendants::<LuaAst>()
        .filter_map(|node| function_name(model, &node))
        .filter_map(|(id, name_range)| {
            Some(CodeLens {
                range: document.to_lsp_range(name_range)?,
                command: None,
                data: Some(serde_json::to_value(SemanticIdData::new(&id)?).ok()?),
            })
        })
        .collect();
    Some(lenses)
}

fn function_name(model: &SemanticModel<'_>, node: &LuaAst) -> Option<(SemanticId, TextRange)> {
    let name = match node {
        LuaAst::LuaFuncStat(function) => match function.get_func_name()? {
            LuaVarExpr::IndexExpr(index_expr) => {
                let name = index_expr.get_index_name_token()?;
                let id = model.find_decl(name.clone().into())?;
                return Some((id, name.text_range()));
            }
            LuaVarExpr::NameExpr(name_expr) => name_expr.get_name_token()?,
        },
        LuaAst::LuaLocalFuncStat(function) => function.get_local_name()?.get_name_token()?,
        _ => return None,
    };
    let id = model.decl_by_offset(name.get_position())?;
    Some((id, name.get_range()))
}
