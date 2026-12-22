//! # Semantic reference engine (shared by references / rename / document_highlight)
//!
//! Reference ranges for declarations / members / type definitions / labels, **only through the semantic analysis layer** (cross-file, queried file by file).
//! Unlike the old `reference_searcher` (DbIndex reference index):
//! - decl references: `decl_references` (name use sites, scope-aware) + declaration name range;
//! - member references: `resolve_member` per index expression + `facts.members` definition sites;
//! - type references: `resolve_type_def` per doc name type + `type_defs_in_scope` definition sites;
//! - label references: same-file pure syntax (same-named goto/label in the same closure).

use emmylua_code_analysis::{
    DeclKind, FileId, SemanticDatabase, SemanticId, SemanticModel, TypeDef,
};
use emmylua_parser::{
    LuaAstNode, LuaAstToken, LuaCallExpr, LuaDocNameType, LuaExpr, LuaGotoStat, LuaIndexExpr,
    LuaLabelStat, LuaLiteralToken, LuaSyntaxKind, LuaSyntaxToken,
};
use hashbrown::HashSet;
use rowan::{TextRange, TextSize};

/// All reference positions for a declaration (Decl), cross-file, plus the declaration name.
pub fn decl_reference_ranges(
    db: &SemanticDatabase,
    decl: &SemanticId,
    include_declaration: bool,
) -> Vec<(FileId, TextRange)> {
    let mut out = db.reference_ranges(decl);
    if include_declaration && let SemanticId::Decl(key) = decl {
        out.push((key.file_id, key.name_range));
    }
    unique(out)
}

/// All reference positions of the field that `member` declares, cross-file: its declarations
/// (with `include_declaration`) and its use sites, whether the receiver is known by name
/// (`self`, `T`) or only by its type (`---@param window Window`).
pub fn member_reference_ranges(
    db: &SemanticDatabase,
    member: &SemanticId,
    include_declaration: bool,
) -> Vec<(FileId, TextRange)> {
    let SemanticId::Member(key) = member else {
        return Vec::new();
    };
    let model = SemanticModel::new(db, key.file_id);
    let declarations = model.declarations_of_member(member);
    let mut out: Vec<(FileId, TextRange)> = declarations
        .iter()
        .flat_map(|declaration| indexed_member_ranges(db, declaration, include_declaration))
        .collect();
    if let Some(name) = member_name(&model, member) {
        out.extend(db.search_files_with(&[name], |model| {
            member_uses_in(model, name, &declarations)
                .into_iter()
                .map(|range| (model.file_id(), range))
                .collect()
        }));
    }
    unique(out)
}

/// Where a declaration or member is used, cross-file, without the places that define it.
pub fn usage_ranges(db: &SemanticDatabase, id: &SemanticId) -> Vec<(FileId, TextRange)> {
    let SemanticId::Member(key) = id else {
        return decl_reference_ranges(db, id, false);
    };
    let definitions: HashSet<_> = SemanticModel::new(db, key.file_id)
        .declarations_of_member(id)
        .iter()
        .flat_map(|declaration| {
            let own = declaration.file_id().zip(declaration.member_key_range());
            db.member_definition_ranges(declaration)
                .into_iter()
                .chain(own)
        })
        .collect();
    let mut out = member_reference_ranges(db, id, false);
    out.retain(|range| !definitions.contains(range));
    out
}

/// The name of a field, unless it is a number or an expression.
pub fn member_name<'db>(model: &SemanticModel<'db>, member: &SemanticId) -> Option<&'db str> {
    let facts = model.file_facts_of(member.file_id()?)?;
    facts.member_by_id(member)?.key.name()
}

/// Where the model's file reads or writes one of `declarations`, all fields called `name`.
/// Left out is what `indexed_member_ranges` has anyway, when that saves parsing the file: in a
/// UE project every other file has a `function M:Construct()` and binds its own `self.OnClick`.
pub fn member_uses_in(
    model: &SemanticModel<'_>,
    name: &str,
    declarations: &[SemanticId],
) -> Vec<TextRange> {
    let may_use = model.document_current().is_some_and(|document| {
        let uses = FieldUses::in_text(document.get_text(), name);
        uses.on_others || !self_has_its_own(model, name, &uses.on_self)
    });
    if !may_use {
        return Vec::new();
    }
    let Some(chunk) = model.chunk() else {
        return Vec::new();
    };
    chunk
        .descendants::<LuaIndexExpr>()
        .filter_map(|index_expr| {
            let key = index_expr.get_index_key()?;
            if key.get_path_part() != name {
                return None;
            }
            let member = model.resolve_member(&index_expr)?.member_id?;
            declarations.contains(&member).then(|| key.get_range())?
        })
        .collect()
}

/// How a text may use fields of one name, seen without parsing it. Definitions
/// (`function T:name()`) are no uses.
#[derive(Debug, Default, PartialEq, Eq)]
struct FieldUses {
    /// Where `self.name` and `self:name()` have the name.
    on_self: Vec<TextSize>,
    on_others: bool,
}

impl FieldUses {
    fn in_text(text: &str, name: &str) -> FieldUses {
        let is_part_of_name = |c: char| c == '_' || c.is_alphanumeric();
        let mut uses = FieldUses::default();
        for (at, _) in text.match_indices(name) {
            if text[at + name.len()..].starts_with(is_part_of_name) {
                continue;
            }
            let before = &text[..at];
            let line = &before[before.rfind('\n').map_or(0, |end| end + 1)..];
            let is_definition = line
                .trim_start()
                .strip_prefix("function ")
                .is_some_and(|line| !line.contains('('));
            if is_definition {
                continue;
            }
            let before = before.trim_end();
            let receiver = before
                .strip_suffix(['.', ':'])
                .and_then(|receiver| receiver.strip_suffix("self"));
            if receiver.is_some_and(|receiver| !receiver.ends_with(is_part_of_name)) {
                uses.on_self.extend(TextSize::try_from(at));
            } else if before.ends_with(['.', ':', '"', '\'', '[']) {
                uses.on_others = true;
                break;
            }
        }
        uses
    }
}

/// Whether each `self.name` at `positions` is a field of the class whose method it is in.
fn self_has_its_own(model: &SemanticModel<'_>, name: &str, positions: &[TextSize]) -> bool {
    if positions.is_empty() {
        return true;
    }
    let Some(facts) = model.file_facts() else {
        return false;
    };
    // `function M.open(self)`, `load(function(self) … end)`: that `self` can be anything.
    let mut named_selves = facts
        .decls
        .iter()
        .filter(|decl| decl.name == "self" && !decl.is_implicit_self);
    let is_other_self = named_selves.any(|decl| match (&decl.kind, decl.owner_syntax) {
        (DeclKind::Param, Some(function)) => {
            let range = function.get_range();
            positions.iter().any(|at| range.contains(*at))
        }
        _ => true,
    });
    if is_other_self {
        return false;
    }
    let owners: HashSet<_> = facts
        .members
        .iter()
        .filter(|member| member.key.name() == Some(name))
        .map(|member| &member.owner)
        .collect();
    facts
        .members
        .iter()
        .filter(|member| member.is_method)
        .all(|method| owners.contains(&method.owner))
}

/// The reference positions of a member that the reference index has: definition sites, and use
/// sites whose receiver is known by name.
pub fn indexed_member_ranges(
    db: &SemanticDatabase,
    member: &SemanticId,
    include_declaration: bool,
) -> Vec<(FileId, TextRange)> {
    // Use sites.
    let mut out = db.reference_ranges(member);
    // Definition sites: the sharded reference index already contains all member key declaration sites.
    out.extend(db.member_definition_ranges(member));
    // `---@[constructor("init")]` meta-class functions: after `local A = meta("Name")` creates a class,
    // `A()` is equivalent to `A:init()`, so the call prefix is also counted as a reference to the `init` member.
    out.extend(constructor_call_ranges(db, member));
    // Declaration site (the target member own key; already covered by sharded definition sites, kept defensively).
    if include_declaration
        && let SemanticId::Member(key) = member
        && let Some(key_range) = member.member_key_range()
    {
        out.push((key.file_id, key_range));
    }
    unique(out)
}

/// `---@[constructor("init")]` class call sites: when a member is its type constructor,
/// call prefixes on the type runtime value (`A()`) are counted as references to that constructor member.
fn constructor_call_ranges(db: &SemanticDatabase, member: &SemanticId) -> Vec<(FileId, TextRange)> {
    let Some((def, runtime_owner)) = member_constructor(db, member) else {
        return Vec::new();
    };
    db.search_files(|model| {
        let Some(chunk) = model.chunk() else {
            return Vec::new();
        };
        chunk
            .descendants::<LuaCallExpr>()
            .filter_map(|call| match call.get_prefix_expr() {
                Some(LuaExpr::NameExpr(name_expr)) => Some(name_expr),
                _ => None,
            })
            .filter(|name_expr| {
                let resolved = model.resolve_name(name_expr.get_position());
                resolved.as_ref() == Some(&def.id)
                    || runtime_owner.is_some() && resolved == runtime_owner
                    || call_prefix_type_is_def(model, name_expr.get_syntax_id(), &def)
            })
            .map(|name_expr| (model.file_id(), name_expr.get_range()))
            .collect()
    })
}

/// Member → its owning type + runtime value identity (only when the member is a constructor).
fn member_constructor(
    db: &SemanticDatabase,
    member: &SemanticId,
) -> Option<(TypeDef, Option<SemanticId>)> {
    let SemanticId::Member(key) = member else {
        return None;
    };
    let model = SemanticModel::new(db, key.file_id);
    let facts = model.file_facts()?;
    let member_def = facts.member_by_id(member)?;
    let member_name = member_def.key.to_path();

    let (def, runtime_owner) = match &member_def.owner {
        SemanticId::Decl(_) => {
            let owner_decl = facts.decl_by_id(&member_def.owner)?;
            let def = owner_decl
                .owner_syntax
                .and_then(|owner| facts.type_def_by_owner_syntax(owner))?
                .clone();
            (def, Some(member_def.owner.clone()))
        }
        SemanticId::TypeDef(type_key) => {
            let def = model
                .type_defs_in_scope(type_key.scope, &type_key.full_name)
                .iter()
                .find(|def| def.id == member_def.owner)?
                .clone();
            let runtime = runtime_decl_of_type_def(&model, &def);
            (def, runtime)
        }
        SemanticId::Name(name) => {
            let def = model.resolve_type_def(name)?;
            let runtime = runtime_decl_of_type_def(&model, &def);
            (def, runtime)
        }
        _ => return None,
    };

    if constructor_name_for_type_def(db, &def, runtime_owner.as_ref())?.as_str() != member_name {
        return None;
    }
    Some((def, runtime_owner))
}

/// Runtime value decl for a type definition (`---@class A` followed by `local A = ...`).
fn runtime_decl_of_type_def(model: &SemanticModel<'_>, def: &TypeDef) -> Option<SemanticId> {
    let facts = model.file_facts_of(def.file_id)?;
    let owner_syntax = def.owner_syntax?;
    facts
        .decls
        .iter()
        .find(|decl| decl.owner_syntax == Some(owner_syntax))
        .map(|decl| decl.id())
}

/// Get the constructor name from the type runtime initialization call:
/// `---@[constructor("init")]` is attached to a parameter doc of the `meta` signature,
/// and `local A = meta("A")` binds the string argument to the type definition.
fn constructor_name_for_type_def(
    db: &SemanticDatabase,
    def: &TypeDef,
    runtime_owner: Option<&SemanticId>,
) -> Option<String> {
    let model = SemanticModel::new(db, def.file_id);
    let facts = model.file_facts()?;
    let decl_id = runtime_owner
        .cloned()
        .or_else(|| runtime_decl_of_type_def(&model, def))?;
    let decl = facts.decl_by_id(&decl_id)?;
    let call_syntax = decl.value_expr_syntax?;
    let chunk = model.chunk()?;
    let call = chunk
        .descendants::<LuaCallExpr>()
        .find(|call| call.get_syntax_id() == call_syntax)?;
    let args: Vec<LuaExpr> = call.get_args_list()?.get_args().collect();
    let LuaExpr::NameExpr(name_expr) = &call.get_prefix_expr()? else {
        return None;
    };
    let callee = model.resolve_name(name_expr.get_position())?;
    let SemanticId::Decl(callee_key) = &callee else {
        return None;
    };
    let callee_facts = model.file_facts_of(callee_key.file_id)?;
    let callee_decl = callee_facts.decl_by_id(&callee)?;
    let signature = callee_facts.signature_by_closure(callee_decl.value_expr_syntax?)?;
    let docs = signature.docs.as_ref()?;

    // Constructor attributes are stored by parameter name; arguments align in parameter order, and the string value must be this type name.
    for (param_idx, param_name) in signature.param_names.iter().enumerate() {
        let Some((_, attribute)) = docs
            .constructor_params
            .iter()
            .find(|(attr_param, _)| attr_param == param_name)
        else {
            continue;
        };
        let Some(arg) = args.get(param_idx) else {
            continue;
        };
        let Some(literal) = string_literal_of_expr(arg) else {
            continue;
        };
        if literal == def.name.as_str() || literal == def.full_name.as_str() {
            return Some(attribute.name.to_string());
        }
    }
    None
}

fn string_literal_of_expr(expr: &LuaExpr) -> Option<String> {
    let token = expr
        .syntax()
        .descendants_with_tokens()
        .filter_map(|it| it.into_token())
        .find_map(LuaLiteralToken::cast)?;
    match token {
        LuaLiteralToken::String(string) => Some(string.get_value()),
        _ => None,
    }
}

fn call_prefix_type_is_def(
    model: &SemanticModel<'_>,
    prefix_syntax: emmylua_parser::LuaSyntaxId,
    def: &TypeDef,
) -> bool {
    model.type_of_expr(prefix_syntax) == model.type_def_ref(def)
}

/// What renaming a member changes: every declaration of the field (see
/// `declarations_of_member`) and its use sites, in all files of the workspace. Fields of other
/// tables that happen to have the same name stay as they are.
pub fn member_rename_ranges(
    db: &SemanticDatabase,
    member: &SemanticId,
    new_name: &str,
) -> Vec<(FileId, TextRange, String)> {
    let SemanticId::Member(key) = member else {
        return Vec::new();
    };
    let text_at = |(file_id, range): (FileId, TextRange)| {
        let text = db.get_file_text(file_id)?;
        text.get(usize::from(range.start())..usize::from(range.end()))
    };
    let Some(old_name) = text_at((key.file_id, key.key_range)).map(unquoted) else {
        return Vec::new();
    };
    let new_name = unquoted(new_name);
    member_reference_ranges(db, member, true)
        .into_iter()
        // Libraries are not the user's to change.
        .filter(|(file_id, _)| *file_id == key.file_id || db.is_main_file(*file_id))
        .filter_map(|(file_id, range)| {
            // `A()` counts as a use of A's constructor, without naming it.
            let text = text_at((file_id, range)).filter(|text| unquoted(text) == old_name)?;
            Some((file_id, range, text.replacen(old_name, new_name, 1)))
        })
        .collect()
}

/// The key in `["key"]`, without its quotes.
fn unquoted(key: &str) -> &str {
    key.trim_matches(['"', '\''])
}

/// All reference positions for a type definition (TypeDef), cross-file, plus definition sites.
pub fn type_def_reference_ranges(
    db: &SemanticDatabase,
    def: &TypeDef,
    include_declaration: bool,
) -> Vec<(FileId, TextRange)> {
    let mut out = Vec::new();
    let scope = def_scope(def);
    // Definition sites: all definitions with the same scope and full name (including `@class` names).
    if include_declaration && let model = SemanticModel::new(db, def.file_id) {
        for d in model.type_defs_in_scope(scope, &def.full_name).iter() {
            out.push((d.file_id, d.name_range));
        }
    }
    out.extend(db.search_files_with(&[&def.name], |model| {
        type_def_uses_in(model, def)
            .into_iter()
            .map(|(range, _)| (model.file_id(), range))
            .collect()
    }));
    unique(out)
}

/// Use sites of a type definition in the model's file: the doc name types that resolve to it,
/// with the name as written (`Abc`, `Luakit.Abc`).
pub fn type_def_uses_in(model: &SemanticModel<'_>, def: &TypeDef) -> Vec<(TextRange, String)> {
    let Some(chunk) = model.chunk() else {
        return Vec::new();
    };
    chunk
        .descendants::<LuaDocNameType>()
        .filter_map(|name_type| Some((name_type.get_range(), name_type.get_name_text()?)))
        .filter(|(_, name)| name.ends_with(def.name.as_str()) && matches_type_def(model, def, name))
        .collect()
}

/// Type rename ranges: definition sites + use sites; use sites replace the old name segment with the new name.
pub fn type_def_rename_ranges(
    db: &SemanticDatabase,
    def: &TypeDef,
    new_name: &str,
) -> Vec<(FileId, TextRange, String)> {
    let mut out = Vec::new();
    let scope = def_scope(def);
    // Definition sites: name token of `@class Foo` → new name.
    let model = SemanticModel::new(db, def.file_id);
    for d in model.type_defs_in_scope(scope, &def.full_name).iter() {
        out.push((d.file_id, d.name_range, new_name.to_string()));
    }

    // Use sites: replace the display name (`Test.Abc` → `Abc`; full-name tail `Luakit.Test.Abc` → `Luakit.Abc`).
    out.extend(db.search_files_with(&[&def.name], |model| {
        type_def_uses_in(model, def)
            .into_iter()
            .map(|(range, name)| {
                let new_text = format!("{}{new_name}", &name[..name.len() - def.name.len()]);
                (model.file_id(), range, new_text)
            })
            .collect()
    }));
    let mut seen = HashSet::new();
    out.retain(|(file_id, range, _)| seen.insert((*file_id, *range)));
    out
}

/// Label references (same file, same-named goto/label name ranges within the same closure; pure syntax).
/// A label is a declaration: when `include_declaration == false`, label positions are excluded.
pub fn label_reference_ranges(
    model: &SemanticModel<'_>,
    token: &LuaSyntaxToken,
    include_declaration: bool,
) -> Option<Vec<TextRange>> {
    let parent = token.parent()?;
    let name_text = if LuaGotoStat::can_cast(parent.kind().into()) {
        LuaGotoStat::cast(parent.clone())?
            .get_label_name_token()?
            .get_name_text()
            .to_string()
    } else if LuaLabelStat::can_cast(parent.kind().into()) {
        LuaLabelStat::cast(parent.clone())?
            .get_label_name_token()?
            .get_name_text()
            .to_string()
    } else {
        return None;
    };

    let chunk = model.chunk()?;
    let scope_root = parent
        .ancestors()
        .find(|node| matches!(node.kind().into(), LuaSyntaxKind::ClosureExpr))
        .unwrap_or_else(|| chunk.syntax().clone());

    let mut ranges = Vec::new();
    for node_or_token in scope_root.descendants_with_tokens() {
        let rowan::NodeOrToken::Token(node_token) = node_or_token else {
            continue;
        };
        let Some(node_parent) = node_token.parent() else {
            continue;
        };
        if LuaGotoStat::can_cast(node_parent.kind().into()) {
            if LuaGotoStat::cast(node_parent.clone())
                .and_then(|s| s.get_label_name_token())
                .is_some_and(|t| {
                    t.get_name_text() == name_text && t.get_range() == node_token.text_range()
                })
            {
                ranges.push(node_token.text_range());
            }
        } else if LuaLabelStat::can_cast(node_parent.kind().into()) {
            if !include_declaration {
                continue;
            }
            if LuaLabelStat::cast(node_parent.clone())
                .and_then(|s| s.get_label_name_token())
                .is_some_and(|t| {
                    t.get_name_text() == name_text && t.get_range() == node_token.text_range()
                })
            {
                ranges.push(node_token.text_range());
            }
        }
    }
    Some(ranges)
}

/// Label definition position (goto → name range of the same-named label in the same closure; pure syntax).
pub fn label_definition_range(
    model: &SemanticModel<'_>,
    token: &LuaSyntaxToken,
) -> Option<TextRange> {
    let parent = token.parent()?;
    let name_text = if LuaGotoStat::can_cast(parent.kind().into()) {
        LuaGotoStat::cast(parent.clone())?
            .get_label_name_token()?
            .get_name_text()
            .to_string()
    } else if LuaLabelStat::can_cast(parent.kind().into()) {
        LuaLabelStat::cast(parent.clone())?
            .get_label_name_token()?
            .get_name_text()
            .to_string()
    } else {
        return None;
    };

    let chunk = model.chunk()?;
    let scope_root = parent
        .ancestors()
        .find(|node| matches!(node.kind().into(), LuaSyntaxKind::ClosureExpr))
        .unwrap_or_else(|| chunk.syntax().clone());

    for node_or_token in scope_root.descendants_with_tokens() {
        let rowan::NodeOrToken::Token(node_token) = node_or_token else {
            continue;
        };
        let Some(node_parent) = node_token.parent() else {
            continue;
        };
        if LuaLabelStat::can_cast(node_parent.kind().into())
            && LuaLabelStat::cast(node_parent)
                .and_then(|s| s.get_label_name_token())
                .is_some_and(|t| {
                    t.get_name_text() == name_text && t.get_range() == node_token.text_range()
                })
        {
            return Some(node_token.text_range());
        }
    }
    None
}

/// Type definition identity → TypeDef (after `find_decl` returns `SemanticId::TypeDef`, get the definition details).
pub fn type_def_of_id(model: &SemanticModel<'_>, id: &SemanticId) -> Option<TypeDef> {
    let SemanticId::TypeDef(key) = id else {
        return None;
    };
    model
        .type_defs_in_scope(key.scope, &key.full_name)
        .iter()
        .find(|def| def.id == *id)
        .cloned()
}

// ── Helpers ──

fn def_scope(def: &TypeDef) -> emmylua_code_analysis::TypeScope {
    match &def.id {
        SemanticId::TypeDef(key) => key.scope,
        _ => emmylua_code_analysis::TypeScope::Global,
    }
}

fn matches_type_def(model: &SemanticModel<'_>, def: &TypeDef, name: &str) -> bool {
    if model
        .resolve_type_def(name)
        .is_some_and(|resolved| resolved.id == def.id)
    {
        return true;
    }
    // Full name / short name / namespace-path tail fallback matching (when cross-file resolution does not reach the same id).
    name == def.full_name.as_str()
        || name == def.name.as_str()
        || name.ends_with(&format!(".{}", def.name))
}

/// The ranges without repetitions, in the order they were found.
pub(crate) fn unique(mut ranges: Vec<(FileId, TextRange)>) -> Vec<(FileId, TextRange)> {
    let mut seen = HashSet::with_capacity(ranges.len());
    ranges.retain(|range| seen.insert(*range));
    ranges
}

#[cfg(test)]
mod tests {
    use super::FieldUses;

    #[test]
    fn a_definition_alone_is_no_use() {
        for text in [
            "function M:Construct()\nend",
            "  function a.b.Construct(self) end",
            "---@field Construct fun()",
            "M:Constructor()",
            "local Construct = 1",
        ] {
            let uses = FieldUses::in_text(text, "Construct");
            assert_eq!(uses, FieldUses::default(), "{text}");
        }
        for (text, on_self, on_others) in [
            ("self:Construct()", true, false),
            ("self.\n  Construct = 1", true, false),
            ("self:Construct() bag:Construct()", true, true),
            ("myself:Construct()", false, true),
            (
                "function M:Construct() M.Super.Construct(self) end",
                false,
                true,
            ),
            ("t['Construct']()", false, true),
            ("t[ [[Construct]] ]()", false, true),
        ] {
            let uses = FieldUses::in_text(text, "Construct");
            let found = (!uses.on_self.is_empty(), uses.on_others);
            assert_eq!(found, (on_self, on_others), "{text}");
        }
    }
}
