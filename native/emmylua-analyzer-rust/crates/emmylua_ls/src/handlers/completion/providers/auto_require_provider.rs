//! auto_require: workspace module surface completion (module names / exported types / members / globals).

use emmylua_code_analysis::{LuaMemberKey, LuaType, ModuleExport, SemanticModel};
use emmylua_parser::LuaAstNode;
use lsp_types::{CompletionItem, CompletionItemKind, CompletionItemLabelDetails};

use crate::handlers::command::make_auto_require;
use crate::handlers::completion::completion_builder::CompletionBuilder;

use super::{CompletionProvider, ProviderDecision};

pub struct AutoRequireProvider;

impl CompletionProvider for AutoRequireProvider {
    fn name(&self) -> &'static str {
        "auto_require"
    }

    fn supports(&self, builder: &CompletionBuilder) -> bool {
        builder.get_emmyrc().completion.auto_require
            && builder
                .trigger_token
                .parent()
                .and_then(emmylua_parser::LuaNameExpr::cast)
                .is_some()
    }

    fn complete(&self, builder: &mut CompletionBuilder) -> ProviderDecision {
        if complete_provider(builder).is_some() {
            ProviderDecision::Continue
        } else {
            ProviderDecision::NoMatch
        }
    }
}

fn complete_provider(builder: &mut CompletionBuilder) -> Option<()> {
    if builder.is_cancelled() {
        return None;
    }

    let partial = builder.partial_name().to_lowercase();
    if partial.is_empty() {
        return None;
    }

    let current_file = builder.semantic_model.file_id();
    // Every keystroke looks through the whole workspace, and few files have anything to offer.
    let matches = |name: &str| starts_with_ignore_case(name, &partial);
    let mut offering = builder.semantic_model.search_main_files(|model| {
        let has_match = model.file_facts().is_some_and(|facts| {
            facts.type_defs.iter().any(|def| matches(&def.name))
                || facts
                    .members
                    .iter()
                    .any(|member| member.key.name().is_some_and(matches))
                || facts.globals().any(|global| matches(&global.name))
                || exported_name(&facts.module_export).is_some_and(matches)
        });
        let label = module_label_of(model).filter(|label| has_match || matches(label));
        label
            .map(|label| (model.file_id(), label, has_match))
            .into_iter()
            .collect()
    });
    offering.sort_by_key(|(file_id, ..)| *file_id);

    let document = builder.get_document();
    let position = document
        .to_lsp_range(builder.trigger_token.text_range())?
        .start;

    for (file_id, module_label, has_match) in &offering {
        let file_id = *file_id;
        if file_id == current_file || !has_match {
            continue;
        }
        let Some(facts) = builder.semantic_model.file_facts_of(file_id) else {
            continue;
        };

        let exported_name = exported_name(&facts.module_export);
        let is_module = !matches!(facts.module_export, ModuleExport::None);

        let offer = |builder: &mut CompletionBuilder,
                     name: &str,
                     kind: CompletionItemKind,
                     member: Option<String>| {
            let command = is_module.then(|| {
                make_auto_require(
                    "",
                    current_file,
                    file_id,
                    position,
                    name.to_string(),
                    member,
                )
            });
            builder.add_completion_item(CompletionItem {
                label: name.to_string(),
                kind: Some(kind),
                insert_text: None,
                detail: None,
                label_details: Some(CompletionItemLabelDetails {
                    detail: Some(format!("    (in {module_label})")),
                    description: None,
                }),
                command,
                ..Default::default()
            });
        };

        for def in facts.type_defs.iter() {
            let kind = if exported_name == Some(def.full_name.as_str()) {
                CompletionItemKind::MODULE
            } else {
                CompletionItemKind::CLASS
            };
            if is_new_match(builder, &def.name, &partial) {
                offer(builder, &def.name, kind, None);
            }
        }

        for member in facts.members.iter() {
            let LuaMemberKey::Name(name) = &member.key else {
                continue;
            };
            if !is_new_match(builder, name, &partial) {
                continue;
            }
            let ty = builder
                .semantic_model
                .type_of_member(&member.id())
                .unwrap_or(LuaType::Unknown);
            let kind = if matches!(ty, LuaType::DocFunction(_) | LuaType::Function) {
                CompletionItemKind::FUNCTION
            } else {
                CompletionItemKind::FIELD
            };
            offer(builder, name, kind, Some(name.to_string()));
        }

        for global in facts.globals() {
            if is_new_match(builder, &global.name, &partial) {
                offer(builder, &global.name, CompletionItemKind::VARIABLE, None);
            }
        }

        // `return processError`: when a module exports a single declaration (function),
        // complete it as that declaration; place it after types/members so it does not
        // shadow same-named type exports (KeepClass semantics).
        if let ModuleExport::Decl { name, decl } = &facts.module_export
            && is_new_match(builder, name, &partial)
        {
            let ty = builder
                .semantic_model
                .type_of_decl(decl)
                .unwrap_or(LuaType::Unknown);
            let kind = if ty.is_function() {
                CompletionItemKind::FUNCTION
            } else {
                CompletionItemKind::VARIABLE
            };
            offer(builder, name, kind, None);
        }
    }

    let mut seen_modules = std::collections::HashSet::new();
    for (file_id, stem, _) in offering {
        let Some(facts) = builder.semantic_model.file_facts_of(file_id) else {
            continue;
        };
        if matches!(facts.module_export, ModuleExport::None) {
            continue;
        }
        if let Some(exported_name) = exported_name(&facts.module_export)
            && facts.type_def_by_full_name(exported_name).is_some()
        {
            continue;
        }
        if !starts_with_ignore_case(&stem, &partial) {
            continue;
        }
        if !seen_modules.insert(stem.clone()) || !builder.env_duplicate_name.insert(stem.clone()) {
            continue;
        }
        let mut item = CompletionItem {
            label: stem.clone(),
            kind: Some(CompletionItemKind::MODULE),
            insert_text: Some(stem.to_string()),
            detail: None,
            label_details: Some(CompletionItemLabelDetails {
                detail: Some(format!("    (in {stem})")),
                description: None,
            }),
            ..Default::default()
        };
        item.command = Some(make_auto_require(
            "",
            current_file,
            file_id,
            position,
            stem.clone(),
            None,
        ));
        builder.add_completion_item(item);
    }
    Some(())
}

fn exported_name(export: &ModuleExport) -> Option<&str> {
    match export {
        ModuleExport::Decl { name, .. } | ModuleExport::Global { name } => Some(name.as_str()),
        _ => None,
    }
}

/// Whether `name` matches what is typed and was not offered yet.
fn is_new_match(builder: &mut CompletionBuilder, name: &str, partial: &str) -> bool {
    starts_with_ignore_case(name, partial) && builder.env_duplicate_name.insert(name.to_string())
}

/// `partial` is lowercase already.
fn starts_with_ignore_case(name: &str, partial: &str) -> bool {
    if name.is_ascii() {
        return name
            .as_bytes()
            .get(..partial.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(partial.as_bytes()));
    }
    name.to_lowercase().starts_with(partial)
}

/// The file name without its extension; `None` for a file that is not a module.
fn module_label_of(model: &SemanticModel<'_>) -> Option<String> {
    let module_name = model.module_name_of(model.file_id())?;
    let path = model.file_path();
    let stem = path.as_deref().and_then(|path| path.file_stem());
    Some(stem.map_or(module_name, |stem| stem.to_string_lossy().to_string()))
}

#[cfg(test)]
mod tests {
    use super::starts_with_ignore_case;

    #[test]
    fn matches_the_start_of_a_name_in_any_case() {
        assert!(starts_with_ignore_case("UIManager", "uim"));
        assert!(starts_with_ignore_case("窗口Manager", "窗口m"));
        assert!(!starts_with_ignore_case("UI", "uim"));
        assert!(!starts_with_ignore_case("ui", "窗"));
    }
}
