use emmylua_code_analysis::SemanticDatabase;
use lsp_types::{CodeLens, Command, Location, Range, Uri};

use crate::{
    context::ClientId,
    handlers::common::{SemanticIdData, usage_ranges},
};

// VSCode does not support calling editor.action.showReferences directly through LSP,
// it can only be converted through the VSCode plugin
const VSCODE_COMMAND_NAME: &str = "emmy.showReferences";
// In fact, VSCode ultimately uses this command
const OTHER_COMMAND_NAME: &str = "editor.action.showReferences";

pub fn resolve_code_lens(
    db: &SemanticDatabase,
    code_lens: CodeLens,
    client_id: ClientId,
) -> Option<CodeLens> {
    let data: SemanticIdData = serde_json::from_value(code_lens.data?).ok()?;
    let id = data.semantic_id();
    let uri = db.document(id.file_id()?)?.get_uri()?;
    let usages = usage_ranges(db, &id)
        .into_iter()
        .filter_map(|(file_id, range)| {
            let document = db.document(file_id)?;
            Some(Location {
                uri: document.get_uri()?,
                range: document.to_lsp_range(range)?,
            })
        })
        .collect();
    Some(CodeLens {
        range: code_lens.range,
        command: Some(make_usage_command(uri, code_lens.range, client_id, usages)),
        data: None,
    })
}

fn get_command_name(client_id: ClientId) -> &'static str {
    match client_id {
        ClientId::VSCode => VSCODE_COMMAND_NAME,
        _ => OTHER_COMMAND_NAME,
    }
}

fn make_usage_command(
    uri: Uri,
    range: Range,
    client_id: ClientId,
    usages: Vec<Location>,
) -> Command {
    let count = usages.len();
    let title = format!("{count} usage{}", if count == 1 { "" } else { "s" });
    let args = vec![
        serde_json::to_value(uri).unwrap(),
        serde_json::to_value(range.start).unwrap(),
        serde_json::to_value(usages).unwrap(),
    ];

    Command {
        title,
        command: get_command_name(client_id).to_string(),
        arguments: Some(args),
    }
}
