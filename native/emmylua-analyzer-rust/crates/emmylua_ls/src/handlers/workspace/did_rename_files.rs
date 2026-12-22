use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    str::FromStr,
};

use emmylua_code_analysis::{
    EmmyLuaAnalysis, FileId, file_path_to_uri, read_file_with_encoding, uri_to_file_path,
};
use emmylua_parser::{LuaAstNode, LuaAstToken, LuaCallExpr, LuaLiteralToken};
use lsp_types::{
    ApplyWorkspaceEditParams, FileRename, MessageActionItem, MessageType, RenameFilesParams,
    ShowMessageRequestParams, TextEdit, Uri, WorkspaceEdit,
};
use tokio_util::sync::CancellationToken;
use walkdir::WalkDir;

use crate::context::{ServerContextSnapshot, UpdateEvent};

pub async fn on_did_rename_files_handler(
    context: ServerContextSnapshot,
    params: RenameFilesParams,
) -> Option<()> {
    context.queue_update(UpdateEvent::DidRenameFiles(params));
    Some(())
}

pub async fn process_did_rename_files_handler(
    context: ServerContextSnapshot,
    params: RenameFilesParams,
) -> Option<()> {
    // Images, configuration files and what the project leaves out are renamed as well.
    let renames: Vec<(Uri, Uri)> = {
        let workspace = context.workspace_manager().lock().await;
        params
            .files
            .iter()
            .flat_map(renamed_files)
            .filter(|(old_uri, new_uri)| {
                workspace.is_workspace_file(old_uri) && workspace.is_workspace_file(new_uri)
            })
            .collect()
    };
    if renames.is_empty() {
        return Some(());
    }

    let encoding = context
        .analysis()
        .with_snapshot(|analysis| analysis.get_emmyrc().workspace.encoding.clone())
        .unwrap_or_default();
    let new_files: Vec<(Uri, Option<String>)> = renames
        .iter()
        .filter_map(|(_, new_uri)| {
            let text = read_file_with_encoding(&uri_to_file_path(new_uri)?, &encoding)?;
            Some((new_uri.clone(), Some(text)))
        })
        .collect();
    context
        .analysis()
        .update(|analysis| {
            for (old_uri, _) in &renames {
                analysis.remove_file_by_uri(old_uri);
            }
            analysis.update_files_by_uri(new_files)
        })
        .await;

    // The edits are worked out on a snapshot that is released before the user is asked.
    let changes = context
        .analysis()
        .try_with_snapshot(|analysis| Some(require_edits(analysis, &renames)))?;
    if changes.is_empty() {
        return Some(());
    }

    let client = context.client();
    let show_message_params = ShowMessageRequestParams {
        typ: MessageType::INFO,
        message: t!("Do you want to modify the require path?").to_string(),
        actions: Some(vec![MessageActionItem {
            title: t!("Modify").to_string(),
            properties: HashMap::new(),
        }]),
    };
    let answer = client
        .show_message_request(show_message_params, CancellationToken::new())
        .await?;
    if answer.title == t!("Modify") {
        let edit = WorkspaceEdit {
            changes: Some(changes),
            document_changes: None,
            change_annotations: None,
        };
        client
            .apply_edit(
                ApplyWorkspaceEditParams { edit, label: None },
                CancellationToken::new(),
            )
            .await?;
    }

    Some(())
}

/// The old and new place of each renamed file; a renamed directory stands for the files in it.
fn renamed_files(rename: &FileRename) -> Vec<(Uri, Uri)> {
    let paths = || {
        let old_path = uri_to_file_path(&Uri::from_str(&rename.old_uri).ok()?)?;
        let new_path = uri_to_file_path(&Uri::from_str(&rename.new_uri).ok()?)?;
        Some((old_path, new_path))
    };
    let Some((old_path, new_path)) = paths() else {
        return Vec::new();
    };
    let uris = |old_path: &Path, new_path: &Path| {
        let uri = |path: &Path| file_path_to_uri(&PathBuf::from(path));
        uri(old_path).zip(uri(new_path))
    };
    if !new_path.is_dir() {
        return uris(&old_path, &new_path).into_iter().collect();
    }
    WalkDir::new(&new_path)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| {
            let relative = entry.path().strip_prefix(&new_path).ok()?;
            uris(&old_path.join(relative), entry.path())
        })
        .collect()
}

struct ModuleRename {
    old: String,
    new: String,
}

/// The edits that make each `require` of a renamed file find it again. The renames are already
/// in `analysis`.
#[allow(clippy::mutable_key_type)]
pub(crate) fn require_edits(
    analysis: &EmmyLuaAnalysis,
    renames: &[(Uri, Uri)],
) -> HashMap<Uri, Vec<TextEdit>> {
    let db = &analysis.db;
    let module_of = |uri: &Uri| db.module_name_from_path(&uri_to_file_path(uri)?);
    // By the last part of the old name, which every `require` of the module has.
    let mut modules: HashMap<String, Vec<ModuleRename>> = HashMap::new();
    for (old_uri, new_uri) in renames {
        if let Some((old, new)) = module_of(old_uri).zip(module_of(new_uri))
            && old != new
        {
            let last = old.rsplit('.').next().unwrap_or(&old).to_string();
            modules
                .entry(last)
                .or_default()
                .push(ModuleRename { old, new });
        }
    }
    if modules.is_empty() {
        return HashMap::new();
    }

    let edits = db.search_files(|model| {
        let text = db.get_file_text(model.file_id()).unwrap_or_default();
        if !text.contains("require") || !modules.keys().any(|name| text.contains(name.as_str())) {
            return Vec::new();
        }
        let Some(chunk) = model.chunk() else {
            return Vec::new();
        };
        chunk
            .descendants::<LuaCallExpr>()
            .filter(LuaCallExpr::is_require)
            .filter_map(|call| require_edit(analysis, model.file_id(), &call, &modules))
            .collect()
    });
    let mut changes: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
    for (uri, edit) in edits {
        changes.entry(uri).or_default().push(edit);
    }
    changes
}

fn require_edit(
    analysis: &EmmyLuaAnalysis,
    file_id: FileId,
    call: &LuaCallExpr,
    modules: &HashMap<String, Vec<ModuleRename>>,
) -> Option<(Uri, TextEdit)> {
    let argument = call.get_args_list()?.get_args().next()?;
    let literal = argument
        .syntax()
        .children_with_tokens()
        .filter_map(|it| it.into_token())
        .find_map(LuaLiteralToken::cast)?;
    let LuaLiteralToken::String(string) = literal else {
        return None;
    };
    let written = string.get_value();
    let required = written.replace(['\\', '/'], ".");
    let candidates = modules.get(required.rsplit('.').next()?)?;

    let emmyrc = analysis.get_emmyrc();
    let new_name = candidates.iter().find_map(|module| {
        if module.old == required {
            return Some(module.new.as_str());
        }
        // `require "UI.Shop"` of `Script.UI.Shop`: the search path starts below the workspace.
        // It may also be another module, which is still there.
        let root = module.old.strip_suffix(&required)?;
        let is_left_out = root.ends_with('.')
            && !emmyrc.strict.require_path
            && analysis.db.module_file_from(&written, file_id).is_none();
        is_left_out.then(|| module.new.strip_prefix(root).unwrap_or(&module.new))
    })?;
    let separator = match emmyrc.completion.auto_require_separator.as_str() {
        _ if written.contains('/') => "/",
        "" => ".",
        _ if written.contains('.') => ".",
        separator => separator,
    };
    // Keep the quotes as they are.
    let text = string.get_text();
    let new_text = text.replacen(&written, &new_name.replace('.', separator), 1);
    let document = analysis.db.document(file_id)?;
    let edit = TextEdit {
        range: document.to_lsp_range(string.get_range())?,
        new_text,
    };
    (edit.new_text != text).then_some((document.get_uri()?, edit))
}
