//! # reference_searcher — pure Semantic reference search
//!
//! The legacy DbIndex version (module export alias following / ctor references / fuzzy / string references)
//! was moved to `handlers/common/legacy_references.rs` for not-yet-migrated handlers (M3 batch 3+),
//! and will be deleted after the compilation layer is retired.

use std::collections::HashSet;

use emmylua_code_analysis::{
    Decl, DeclKind, FileId, LuaMemberKey, Member, ModuleExport, SemanticDatabase, SemanticId,
    SemanticModel, TypeDef,
};
use emmylua_parser::{
    LuaAstNode, LuaAstToken, LuaCallExpr, LuaExpr, LuaIndexExpr, LuaLiteralToken, LuaSyntaxId,
    LuaSyntaxKind, LuaSyntaxNode, LuaSyntaxToken,
};
use lsp_types::Location;

use crate::handlers::common::{
    decl_reference_ranges, label_reference_ranges, member_reference_ranges,
    type_def_reference_ranges,
};

/// Entry point: token position → list of reference positions.
pub fn search_references(
    model: &SemanticModel<'_>,
    db: &SemanticDatabase,
    token: LuaSyntaxToken,
    include_declaration: bool,
) -> Option<Vec<Location>> {
    // 1. Label references (same-file pure syntax).
    if let Some(label_ranges) = label_reference_ranges(model, &token, include_declaration) {
        return Some(
            label_ranges
                .into_iter()
                .filter_map(|range| location_of(db, model.file_id(), range))
                .collect(),
        );
    }

    // 2. Semantic declaration references (decl / member / typedef).
    if let Some(decl) = model.find_decl(token.into()) {
        let ranges = match &decl {
            SemanticId::Decl(_) => {
                decl_reference_ranges_with_aliases(db, &decl, include_declaration)
            }
            SemanticId::Member(_) => member_reference_ranges(db, &decl, include_declaration),
            SemanticId::TypeDef(_) => match resolve_type_def_of_id(model, &decl) {
                Some(def) => type_def_reference_ranges(db, &def, include_declaration),
                None => Vec::new(),
            },
            _ => Vec::new(),
        };
        return Some(
            ranges
                .into_iter()
                .filter_map(|(file_id, range)| location_of(db, file_id, range))
                .collect(),
        );
    }

    // 3. String reference index and fuzzy search retired with the old reference index (no Semantic equivalent).
    Some(Vec::new())
}

/// Type definition identity → TypeDef (after `find_decl` returns `SemanticId::TypeDef`, fetch the definition details).
fn resolve_type_def_of_id(model: &SemanticModel<'_>, id: &SemanticId) -> Option<TypeDef> {
    let SemanticId::TypeDef(key) = id else {
        return None;
    };
    model
        .type_defs_in_scope(key.scope, &key.full_name)
        .iter()
        .find(|def| def.id == *id)
        .cloned()
}

/// `require("mod").field` → member identity in the module file facts.
fn require_index_member(
    model: &SemanticModel<'_>,
    index_expr: &LuaIndexExpr,
) -> Option<SemanticId> {
    let LuaExpr::CallExpr(call) = index_expr.get_prefix_expr()? else {
        return None;
    };
    if !call.is_require() {
        return None;
    }
    let module_name = required_module_name(&call)?;
    let key = index_expr.get_index_key()?.get_path_part();
    let module_file = model.module_file_of(&module_name)?;
    let facts = model.file_facts_of(module_file)?;
    facts
        .members
        .iter()
        .find(|member| member.key.to_path() == key)
        .map(|member| member.id())
}

/// `require("mod").member` with nothing in between: the member's use site (`resolve_member` does
/// not yet give alias identities for require-module exported members) and the module path string.
fn require_member_ranges(
    db: &SemanticDatabase,
    member: &SemanticId,
) -> Vec<(FileId, rowan::TextRange)> {
    db.search_files_with(&member_words(member, db), |model| {
        let Some(chunk) = model.chunk() else {
            return Vec::new();
        };
        chunk
            .descendants::<LuaIndexExpr>()
            .filter(|index_expr| require_index_member(model, index_expr).as_ref() == Some(member))
            .flat_map(|index_expr| {
                let key = index_expr.get_index_key().and_then(|key| key.get_range());
                [key, require_argument_range(&index_expr)]
            })
            .flatten()
            .map(|range| (model.file_id(), range))
            .collect()
    })
}

/// `"mod"` in `require("mod").member`.
fn require_argument_range(index_expr: &LuaIndexExpr) -> Option<rowan::TextRange> {
    let LuaExpr::CallExpr(call) = index_expr.get_prefix_expr()? else {
        return None;
    };
    let argument = call.get_args_list()?.get_args().next()?;
    Some(argument.get_range())
}

/// What a file has to contain to name a member.
fn member_words<'a>(member: &SemanticId, db: &'a SemanticDatabase) -> Vec<&'a str> {
    let SemanticId::Member(key) = member else {
        return Vec::new();
    };
    SemanticModel::new(db, key.file_id)
        .file_facts()
        .and_then(|facts| match &facts.member_by_id(member)?.key {
            LuaMemberKey::Name(name) => Some(name.as_str()),
            _ => None,
        })
        .into_iter()
        .collect()
}

/// Declaration references + module export alias chains:
/// Declarations in `local function flush() ...; return { flush = flush }` are included, and cross-file
/// usage sites like `local f = require("mod").flush; f()` must also be counted.
fn decl_reference_ranges_with_aliases(
    db: &SemanticDatabase,
    decl: &SemanticId,
    include_declaration: bool,
) -> Vec<(FileId, rowan::TextRange)> {
    let mut out = decl_reference_ranges(db, decl, include_declaration);
    let mut visited_members: HashSet<SemanticId> = HashSet::new();
    let mut visited_decls: HashSet<SemanticId> = HashSet::new();
    let mut member_work = alias_members_of_decl(db, decl);
    let mut decl_work = Vec::new();
    for module_decl in module_alias_decls_of_decl(db, decl) {
        if visited_decls.insert(module_decl.clone()) {
            out.extend(decl_reference_ranges(db, &module_decl, include_declaration));
        }
        member_work.extend(alias_members_of_decl(db, &module_decl));
    }

    while !member_work.is_empty() || !decl_work.is_empty() {
        for member in member_work.drain(..) {
            if !visited_members.insert(member.clone()) {
                continue;
            }
            out.extend(member_reference_ranges(db, &member, include_declaration));
            out.extend(require_member_ranges(db, &member));
            decl_work.extend(decls_aliased_to_member(db, &member));
        }
        for alias_decl in decl_work.drain(..) {
            if !visited_decls.insert(alias_decl.clone()) {
                continue;
            }
            out.extend(decl_reference_ranges(db, &alias_decl, include_declaration));
            member_work.extend(alias_members_of_decl(db, &alias_decl));
        }
    }

    out.sort_by_key(|(file_id, range)| {
        (file_id.id, u32::from(range.start()), u32::from(range.end()))
    });
    out.dedup();
    out
}

/// The declarations that `return init` is another name for: `local f = require("mod")` in other
/// files, `mod` being the file that returns `decl`.
fn module_alias_decls_of_decl(db: &SemanticDatabase, decl: &SemanticId) -> Vec<SemanticId> {
    let exports_decl = |model: &SemanticModel<'_>| {
        let export = model.file_facts().map(|facts| &facts.module_export);
        matches!(export, Some(ModuleExport::Decl { decl: exported, .. }) if exported == decl)
    };
    let module_files = files_seeing_decl(db, decl, |model| {
        exports_decl(model)
            .then(|| model.file_id())
            .into_iter()
            .collect()
    });
    let mut out = Vec::new();
    for module_file in module_files {
        let Some(module_name) = db.module_name_of(module_file) else {
            continue;
        };
        let last_part = module_name.rsplit('.').next().unwrap_or_default();
        out.extend(db.search_files_with(&[last_part], |model| {
            let requires_module = |decl: &&Decl| {
                let call = decl
                    .value_expr_syntax
                    .filter(|value| value.get_kind() == LuaSyntaxKind::RequireCallExpr)
                    .and_then(|value| node_at(model, value))
                    .and_then(LuaCallExpr::cast);
                call.and_then(|call| required_module_name(&call))
                    .is_some_and(|name| {
                        name == module_name || model.module_file_of(&name) == Some(module_file)
                    })
            };
            let decls = model.decls().into_iter().flatten();
            decls.filter(requires_module).map(Decl::id).collect()
        }));
    }
    out
}

/// Runs `search` on the files that can name `decl`: its own, and for a global the ones that
/// contain its name.
fn files_seeing_decl<T: Send>(
    db: &SemanticDatabase,
    decl: &SemanticId,
    search: impl Fn(&SemanticModel<'_>) -> Vec<T> + Sync,
) -> Vec<T> {
    let SemanticId::Decl(key) = decl else {
        return Vec::new();
    };
    let global = SemanticModel::new(db, key.file_id)
        .file_facts()
        .and_then(|facts| facts.decl_by_id(decl))
        .filter(|decl| matches!(decl.kind, DeclKind::Global));
    match global {
        Some(global) => db.search_files_with(&[&global.name], search),
        None => search(&SemanticModel::new(db, key.file_id)),
    }
}

fn node_at(model: &SemanticModel<'_>, syntax: LuaSyntaxId) -> Option<LuaSyntaxNode> {
    syntax.to_node_from_root(&model.syntax_tree()?.get_red_root())
}

fn required_module_name(call: &LuaCallExpr) -> Option<String> {
    let arg = call.get_args_list()?.get_args().next()?;
    let literal = arg
        .syntax()
        .descendants_with_tokens()
        .filter_map(|it| it.into_token())
        .find_map(LuaLiteralToken::cast)?;
    match literal {
        LuaLiteralToken::String(string) => Some(string.get_value()),
        _ => None,
    }
}

/// Which member aliases reference a declaration (the `flush` member in `export.flush = flush`).
fn alias_members_of_decl(db: &SemanticDatabase, decl: &SemanticId) -> Vec<SemanticId> {
    files_seeing_decl(db, decl, |model| {
        let is_alias = |member: &&Member| {
            member.value_syntax.is_some_and(|value| {
                value.get_kind() == LuaSyntaxKind::NameExpr
                    && model.resolve_name(value.get_range().start()).as_ref() == Some(decl)
            })
        };
        let members = model.members().into_iter().flatten();
        members.filter(is_alias).map(Member::id).collect()
    })
}

/// Which declarations are initialized from a member alias (the `f` in `local f = require("mod").flush`).
fn decls_aliased_to_member(db: &SemanticDatabase, member: &SemanticId) -> Vec<SemanticId> {
    let words = member_words(member, db);
    db.search_files_with(&words, |model| {
        let is_alias = |decl: &&Decl| {
            let index_expr = decl
                .value_expr_syntax
                .filter(|value| LuaIndexExpr::can_cast(value.get_kind()))
                .and_then(|value| LuaIndexExpr::cast(node_at(model, value)?));
            let Some(index_expr) = index_expr else {
                return false;
            };
            let key = index_expr.get_index_key().map(|key| key.get_path_part());
            if words.iter().any(|name| key.as_deref() != Some(name)) {
                return false;
            }
            let resolved = model
                .resolve_member(&index_expr)
                .and_then(|resolved| resolved.member_id)
                .or_else(|| require_index_member(model, &index_expr));
            resolved.as_ref() == Some(member)
        };
        let decls = model.decls().into_iter().flatten();
        decls.filter(is_alias).map(Decl::id).collect()
    })
}

fn location_of(
    db: &SemanticDatabase,
    file_id: FileId,
    range: rowan::TextRange,
) -> Option<Location> {
    let document = db.document(file_id)?;
    let uri = document.get_uri()?;
    Some(Location {
        uri,
        range: document.to_lsp_range(range)?,
    })
}
