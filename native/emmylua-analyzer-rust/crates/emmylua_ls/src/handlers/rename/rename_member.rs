use std::collections::HashMap;

use emmylua_code_analysis::{SemanticDatabase, SemanticId};
use lsp_types::Uri;

use super::rename_decl::push_edit;
use crate::handlers::common::member_rename_ranges;

#[allow(clippy::mutable_key_type)]
pub fn rename_member_references(
    db: &SemanticDatabase,
    member: &SemanticId,
    new_name: String,
    result: &mut HashMap<Uri, HashMap<lsp_types::Range, String>>,
) {
    for (file_id, range, text) in member_rename_ranges(db, member, &new_name) {
        push_edit(db, file_id, range, text, result);
    }
}
