//! Diagnostic tests for check (mirrors the old `diagnostic/test` via the new SemanticDatabase → check_file path).

mod access_invisible_test;
mod analyze_error_test;
mod assign_type_mismatch_test;
mod attribute_check_test;
mod await_in_sync_test;
mod boolean_compatibility_test;
mod call_non_callable_test;
mod cast_type_mismatch_test;
mod check_export_test;
mod check_return_count_test;
mod circle_doc_class_test;
mod code_style;
mod code_style_test;
mod deprecated_test;
mod disable_line_test;
mod duplicate_field_test;
mod duplicate_index_test;
mod duplicate_require_test;
mod duplicate_type_test;
mod enum_value_mismatch_test;
mod generic_constraint_mismatch_test;
mod global_in_non_module_test;
mod incomplete_signature_doc_test;
mod inference_cost_test;
mod inject_field_test;
mod length_operator_test;
mod local_const_reassign_test;
mod misc_checker_test;
mod missing_fields_test;
mod missing_parameter_test;
mod need_check_nil_test;
mod param_count_test;
mod param_type_check_test;
mod readonly_test;
mod redefined_local_test;
mod redundant_parameter_test;
mod reentry_test;
mod require_module_visibility_test;
mod required_field_presence_test;
mod return_type_mismatch_test;
mod std_version_test;
mod syntax_error_test;
mod type_access_modifier_test;
mod type_mismatch_test;
mod unbalanced_assignments_test;
mod undefined_doc_param_test;
mod undefined_field_test;
mod undefined_global_test;
mod union_member_argument_test;
mod unknown_doc_tag_test;
mod unnecessary_assert_test;
mod unnecessary_if_test;
mod unresolved_require_test;
mod unused_test;

use std::str::FromStr;
use std::sync::Arc;

use lsp_types::Uri;

use crate::config::EmmyrcLuaVersion;
use crate::{DiagnosticCode, EmmyLuaAnalysis, Emmyrc, SemanticDatabase, SemanticModel};

use super::{CheckConfig, check_file, checker::Diagnostic};

/// Run all checks on a single source file and return diagnostics.
pub(crate) fn check_source(source: &str) -> Vec<Diagnostic> {
    check_source_with_emmyrc(source, crate::test_lib::test_emmyrc())
}

/// Run all checks on a single source file with a custom emmyrc and return diagnostics.
pub(crate) fn check_source_with_emmyrc(source: &str, emmyrc: Emmyrc) -> Vec<Diagnostic> {
    let emmyrc = Arc::new(emmyrc);
    let mut db = SemanticDatabase::new();
    db.update_config(emmyrc.clone());
    let uri = Uri::from_str("file:///C:/ws/test.lua").expect("uri");
    let fid = db.set_file_content(&uri, Some(source.to_string()));
    db.update_main_root(std::path::PathBuf::from("C:/ws"));
    let model = SemanticModel::new(&db, fid);
    let config = Arc::new(CheckConfig::new(&emmyrc));
    check_file(&model, config)
}

/// Count diagnostics for the specified code.
pub(crate) fn count_by_code(diagnostics: &[Diagnostic], code: DiagnosticCode) -> usize {
    diagnostics.iter().filter(|d| d.code == code).count()
}

/// End-to-end: EmmyLuaAnalysis::diagnose_file_with_config → lsp Diagnostic (range/code/severity).
#[test]
fn test_diagnose_semantic_end_to_end() {
    let mut analysis = EmmyLuaAnalysis::new();
    let uri = Uri::from_str("file:///C:/ws/test.lua").expect("uri");
    let source = "local x = undefined_global\nlocal y = x + 1";
    let fid = analysis
        .update_file_by_uri(&uri, Some(source.to_string()))
        .expect("file id");

    let emmyrc = analysis.get_emmyrc();
    let config = Arc::new(CheckConfig::new(&emmyrc));
    let diagnostics = analysis
        .diagnose_file_with_config(fid, config)
        .expect("diagnostics");

    // undefined_global → code + range points at the name.
    let undefined: Vec<_> = diagnostics
        .iter()
        .filter(|d| {
            matches!(
                &d.code,
                Some(lsp_types::NumberOrString::String(code))
                    if code == DiagnosticCode::UndefinedGlobal.get_name()
            )
        })
        .collect();
    assert_eq!(undefined.len(), 1, "diagnostics: {:?}", diagnostics);
    let diagnostic = undefined[0];
    assert_eq!(diagnostic.source.as_deref(), Some("EmmyLua"));
    assert!(diagnostic.severity.is_some());
    // Line 1 (0-based) `undefined_global` starts at col 10 (`local x = ` is 10 chars).
    assert_eq!(diagnostic.range.start.line, 0);
    assert_eq!(diagnostic.range.start.character, 10);
}

#[test]
fn test_check_config_default_enable_rules() {
    // Default-enabled codes are enabled in the default config.
    let config = CheckConfig::new(&Emmyrc::default());
    assert!(config.is_code_enabled(&DiagnosticCode::SyntaxError));
    assert!(config.is_code_enabled(&DiagnosticCode::UndefinedGlobal));
    // Default-disabled codes (UnknownDocTag, etc.) must not be reported.
    assert!(!config.is_code_enabled(&DiagnosticCode::UnknownDocTag));
    assert!(!config.is_code_enabled(&DiagnosticCode::IncompleteSignatureDoc));
    assert!(!config.is_code_enabled(&DiagnosticCode::NonLiteralExpressionsInAssert));
    // IntelliJ-EmmyLua: need-check-nil is opt-in.
    assert!(!config.is_code_enabled(&DiagnosticCode::NeedCheckNil));
    // Lua 5.5 enables IterVariableReassign by default; Lua 5.4 and an
    // unspecified version do not.
    assert!(!config.is_code_enabled(&DiagnosticCode::IterVariableReassign));
    let mut emmyrc55 = Emmyrc::default();
    emmyrc55.runtime.version = EmmyrcLuaVersion::Lua55;
    let config55 = CheckConfig::new(&emmyrc55);
    assert!(config55.is_code_enabled(&DiagnosticCode::IterVariableReassign));
    let mut emmyrc54 = Emmyrc::default();
    emmyrc54.runtime.version = EmmyrcLuaVersion::Lua54;
    let config54 = CheckConfig::new(&emmyrc54);
    assert!(!config54.is_code_enabled(&DiagnosticCode::IterVariableReassign));
    // Explicit disable/enable overrides the default.
    let mut emmyrc = Emmyrc::default();
    emmyrc.diagnostics.disable.push(DiagnosticCode::SyntaxError);
    emmyrc
        .diagnostics
        .enables
        .push(DiagnosticCode::UnknownDocTag);
    emmyrc
        .diagnostics
        .enables
        .push(DiagnosticCode::NeedCheckNil);
    let config = CheckConfig::new(&emmyrc);
    assert!(config.is_code_enabled(&DiagnosticCode::NeedCheckNil));
    assert!(!config.is_code_enabled(&DiagnosticCode::SyntaxError));
    assert!(config.is_code_enabled(&DiagnosticCode::UnknownDocTag));
}

/// IntelliJ-EmmyLua: syntax trees and flow trees are dropped when idle and
/// rebuilt on first use; the answers must not change.
#[test]
fn test_released_file_caches_are_rebuilt_on_demand() {
    let emmyrc = Arc::new(Emmyrc::default());
    let mut db = SemanticDatabase::new();
    db.update_config(emmyrc.clone());
    let uri = Uri::from_str("file:///C:/ws/test.lua").expect("uri");
    let source = r#"
        local a = 1
        if a == 2 then print(a) end
        local t = {}
        t.x = undefined_name
        print(t.y)
    "#;
    let fid = db.set_file_content(&uri, Some(source.to_string()));
    db.update_main_root(std::path::PathBuf::from("C:/ws"));
    let config = Arc::new(CheckConfig::new(&emmyrc));
    let codes = |db: &SemanticDatabase| -> Vec<_> {
        check_file(&SemanticModel::new(db, fid), config.clone())
            .into_iter()
            .map(|diagnostic| (diagnostic.code, diagnostic.range))
            .collect()
    };
    let before = codes(&db);
    assert!(!before.is_empty());
    let uses = |db: &SemanticDatabase| {
        let facts = db.file_facts_of(fid).expect("facts");
        (facts.name_uses().to_vec(), facts.member_uses().to_vec())
    };
    let uses_before = uses(&db);
    assert!(!uses_before.0.is_empty() && !uses_before.1.is_empty());
    // The use sites of a workspace file that has not been analysed through
    // `prepare_file_uses` are kept for its first diagnosis ...
    assert_eq!(db.release_file_caches(&[]), 1);
    assert!(db.file_facts_of(fid).expect("facts").memory_bytes().2);
    // ... unless everything is asked for.
    db.release_all_file_caches(&[]);
    assert!(!db.file_facts_of(fid).expect("facts").memory_bytes().2);
    // Rebuilt from the text alone, then from the syntax tree.
    assert_eq!(uses(&db), uses_before);
    db.release_all_file_caches(&[]);
    db.prepare_file_uses(fid);
    assert_eq!(uses(&db), uses_before);
    db.release_all_file_caches(&[]);
    assert_eq!(codes(&db), before);
    // Kept files are not touched.
    assert_eq!(db.release_file_caches(&[fid]), 0);
    assert_eq!(codes(&db), before);
}

/// Without an allocation meter the sizes are zero, but every file and section
/// is listed.
#[test]
fn test_memory_report_lists_files_and_sections() {
    let mut db = SemanticDatabase::new();
    db.update_config(Arc::new(Emmyrc::default()));
    let uri = Uri::from_str("file:///C:/ws/test.lua").expect("uri");
    let source = "local t = {}\nt.x = 1\nprint(t.x)\n";
    db.set_file_content(&uri, Some(source.to_string()));
    let report = db.memory_report();
    assert_eq!(report.files, 1);
    assert_eq!(report.text_bytes, source.len() as u64);
    assert_eq!(report.top_files.len(), 1);
    assert_eq!(report.workspaces.iter().map(|w| w.files).sum::<usize>(), 1);
    let ids: Vec<_> = report.sections.iter().map(|section| section.id).collect();
    for id in ["text", "facts", "uses", "memberIndex", "dependencyIndex"] {
        assert!(ids.contains(&id), "{id} missing in {ids:?}");
    }
}
