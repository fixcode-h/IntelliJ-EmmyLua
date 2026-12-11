mod document_diagnostic;
mod workspace_diagnostic;

use super::RegisterCapabilities;
pub use document_diagnostic::on_pull_document_diagnostic;
use lsp_types::{
    ClientCapabilities, DiagnosticOptions, DiagnosticServerCapabilities, ServerCapabilities,
};
pub use workspace_diagnostic::on_pull_workspace_diagnostic;

pub struct DiagnosticCapabilities;

impl RegisterCapabilities for DiagnosticCapabilities {
    fn register_capabilities(server_capabilities: &mut ServerCapabilities, _: &ClientCapabilities) {
        server_capabilities.diagnostic_provider =
            Some(DiagnosticServerCapabilities::Options(DiagnosticOptions {
                identifier: Some("EmmyLua".to_string()),
                inter_file_dependencies: true,
                // IntelliJ-EmmyLua: LSP4IJ 0.30 pulls `workspace/diagnostic` whenever
                // the server offers it, which diagnosed every workspace file at
                // startup and after each save even with workspace diagnostics
                // turned off. While that ran, opening or editing a file waited
                // for the file being diagnosed, so highlighting came seconds late.
                workspace_diagnostics: crate::context::workspace_diagnostics_enabled(),
                ..Default::default()
            }))
    }
}
