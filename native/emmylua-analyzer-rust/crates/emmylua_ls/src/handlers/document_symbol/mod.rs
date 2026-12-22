//! # document_symbol — what a file declares, as a tree
//!
//! Read off the syntax tree alone. An agent looking for a name asks for the symbols of every file
//! in the project; inferring the type of each local took most of the time then.

use emmylua_code_analysis::{LuaDocument, SemanticModel};
use emmylua_parser::{
    LuaAstNode, LuaAstToken, LuaCallExpr, LuaClosureExpr, LuaExpr, LuaIndexKey, LuaLiteralToken,
    LuaNameToken, LuaStat, LuaSyntaxNode, LuaTableExpr, LuaVarExpr, PathTrait,
};
use lsp_types::{
    ClientCapabilities, DocumentSymbol, DocumentSymbolOptions, DocumentSymbolParams,
    DocumentSymbolResponse, OneOf, ServerCapabilities, SymbolKind,
};
use rowan::TextRange;
use tokio_util::sync::CancellationToken;

use crate::context::{RequestOutcome, ServerContextSnapshot, analysis_query};

use super::RegisterCapabilities;

pub async fn on_document_symbol(
    context: ServerContextSnapshot,
    params: DocumentSymbolParams,
    cancel_token: CancellationToken,
) -> RequestOutcome<DocumentSymbolResponse> {
    let uri = params.text_document.uri;
    let cache_key = format!("doc_symbol:{}", uri.as_str());
    analysis_query(
        context.analysis(),
        context.request_manager(),
        &cache_key,
        Some(cancel_token.clone()),
        move |analysis| {
            let file_id = analysis.get_file_id(&uri)?;
            let model = analysis.semantic_model(file_id);
            let document = analysis.db.document(file_id)?;
            let file = File { model, document };
            Some(DocumentSymbolResponse::Nested(
                file.symbols_under(file.model.chunk()?.syntax()),
            ))
        },
    )
    .await
}

/// Longest initial value shown as the detail of a variable.
const MAX_VALUE_LENGTH: usize = 80;

struct File<'db> {
    model: SemanticModel<'db>,
    document: LuaDocument<'db>,
}

/// What a value says about the variable or field it is given to.
struct Value {
    kind: SymbolKind,
    detail: Option<String>,
    children: Vec<DocumentSymbol>,
}

impl File<'_> {
    /// The declarations in the statements under `node`. What a function or a table declares is
    /// inside its symbol.
    fn symbols_under(&self, node: &LuaSyntaxNode) -> Vec<DocumentSymbol> {
        let mut out = Vec::new();
        for child in node.children() {
            match LuaStat::cast(child.clone()) {
                Some(stat) => self.add_statement(&stat, &mut out),
                // The blocks and `elseif` clauses of a statement.
                None if !LuaExpr::can_cast(child.kind().into()) => {
                    out.extend(self.symbols_under(&child));
                }
                None => {}
            }
        }
        out
    }

    fn add_statement(&self, stat: &LuaStat, out: &mut Vec<DocumentSymbol>) {
        let range = stat.get_range();
        match stat {
            LuaStat::LocalStat(local) => {
                let mut values = local.get_value_exprs();
                for name in local.get_local_name_list() {
                    let value = values.next();
                    if let Some(name) = name.get_name_token() {
                        out.extend(self.variable(&name, value.as_ref(), range));
                    }
                }
            }
            LuaStat::AssignStat(assign) => {
                let (vars, values) = assign.get_var_and_expr_list();
                for (i, var) in vars.iter().enumerate() {
                    let value = values.get(i);
                    match var {
                        LuaVarExpr::NameExpr(name) => {
                            let declares = |name: &LuaNameToken| {
                                self.model.decl_by_offset(name.get_position()).is_some()
                            };
                            if let Some(name) = name.get_name_token().filter(declares) {
                                out.extend(self.variable(&name, value, range));
                            }
                        }
                        LuaVarExpr::IndexExpr(_) => {
                            if let Some(name) = path_of(var) {
                                let value = self.value(value, SymbolKind::FIELD);
                                out.extend(self.symbol(name, value, range, var.get_range()));
                            }
                        }
                    }
                }
            }
            LuaStat::FuncStat(func) => {
                let named = func.get_func_name().zip(func.get_closure());
                if let Some((var, closure)) = named
                    && let Some(name) = path_of(&var)
                {
                    let value = self.function(&closure, name.contains(':'));
                    out.extend(self.symbol(name, value, range, var.get_range()));
                }
            }
            LuaStat::LocalFuncStat(func) => {
                let name = func.get_local_name().and_then(|name| name.get_name_token());
                if let Some((name, closure)) = name.zip(func.get_closure()) {
                    let value = self.function(&closure, false);
                    let text = name.get_name_text().to_string();
                    out.extend(self.symbol(text, value, range, name.get_range()));
                }
            }
            // `return { open = open }`, `module { open = … }`
            LuaStat::ReturnStat(returns) => {
                for value in returns.get_expr_list() {
                    out.extend(
                        self.value(Some(&value), SymbolKind::FIELD)
                            .children_of_table(),
                    );
                }
            }
            LuaStat::CallExprStat(call) => {
                if let Some(call) = call.get_call_expr() {
                    out.extend(self.fields_in_arguments(&call));
                }
            }
            other => out.extend(self.symbols_under(other.syntax())),
        }
    }

    fn variable(
        &self,
        name: &LuaNameToken,
        value: Option<&LuaExpr>,
        range: TextRange,
    ) -> Option<DocumentSymbol> {
        let mut value = self.value(value, SymbolKind::VARIABLE);
        if self.is_class(name) {
            value.kind = SymbolKind::CLASS;
            value.detail = None;
        }
        self.symbol(
            name.get_name_text().to_string(),
            value,
            range,
            name.get_range(),
        )
    }

    /// Whether the variable declared at `name` stands for a `---@class`.
    fn is_class(&self, name: &LuaNameToken) -> bool {
        let declared = || {
            let facts = self.model.file_facts()?;
            let decl = self.model.decl_by_offset(name.get_position())?;
            facts.type_def_by_owner_syntax(facts.decl_by_id(&decl)?.owner_syntax?)
        };
        declared().is_some()
    }

    /// `plain`: the kind of a variable or field whose value is neither a function nor a table.
    fn value(&self, value: Option<&LuaExpr>, plain: SymbolKind) -> Value {
        let children = match value {
            Some(LuaExpr::ClosureExpr(closure)) => return self.function(closure, false),
            Some(LuaExpr::TableExpr(table)) => {
                return Value {
                    kind: SymbolKind::OBJECT,
                    detail: None,
                    children: self.fields(table),
                };
            }
            // `Base:extend { name = "x" }`
            Some(LuaExpr::CallExpr(call)) => self.fields_in_arguments(call),
            _ => Vec::new(),
        };
        let kind = match value {
            _ if !children.is_empty() => SymbolKind::OBJECT,
            Some(LuaExpr::LiteralExpr(literal)) if plain == SymbolKind::VARIABLE => {
                match literal.get_literal() {
                    Some(LuaLiteralToken::String(_)) => SymbolKind::STRING,
                    Some(LuaLiteralToken::Number(_)) => SymbolKind::NUMBER,
                    Some(LuaLiteralToken::Bool(_)) => SymbolKind::BOOLEAN,
                    _ => plain,
                }
            }
            _ => plain,
        };
        let detail = value
            .filter(|value| usize::from(value.get_range().len()) <= MAX_VALUE_LENGTH)
            .map(|value| value.syntax().text().to_string())
            .filter(|text| children.is_empty() && !text.contains('\n'));
        Value {
            kind,
            detail,
            children,
        }
    }

    /// Of what is declared in its body, a function only shows functions, tables and classes: its
    /// plain variables are most of the symbols of a file, and nobody looks for them there.
    fn function(&self, closure: &LuaClosureExpr, is_method: bool) -> Value {
        let params = closure.get_params_list();
        let has_own_symbols = |symbol: &DocumentSymbol| {
            matches!(
                symbol.kind,
                SymbolKind::FUNCTION | SymbolKind::METHOD | SymbolKind::CLASS | SymbolKind::OBJECT
            )
        };
        Value {
            kind: if is_method {
                SymbolKind::METHOD
            } else {
                SymbolKind::FUNCTION
            },
            detail: params.map(|params| params.syntax().text().to_string()),
            children: closure
                .get_block()
                .map(|block| self.symbols_under(block.syntax()))
                .unwrap_or_default()
                .into_iter()
                .filter(has_own_symbols)
                .collect(),
        }
    }

    fn fields(&self, table: &LuaTableExpr) -> Vec<DocumentSymbol> {
        table
            .get_fields()
            .filter(|field| field.is_assign_field())
            .filter_map(|field| {
                let key = field.get_field_key()?;
                // Rows of data tables (`[1] = {…}`) have no name to look for.
                if !matches!(key, LuaIndexKey::Name(_) | LuaIndexKey::String(_)) {
                    return None;
                }
                let value = self.value(field.get_value_expr().as_ref(), SymbolKind::FIELD);
                self.symbol(
                    key.get_path_part(),
                    value,
                    field.get_range(),
                    key.get_range()?,
                )
            })
            .collect()
    }

    fn fields_in_arguments(&self, call: &LuaCallExpr) -> Vec<DocumentSymbol> {
        let arguments = call
            .get_args_list()
            .into_iter()
            .flat_map(|args| args.get_args());
        arguments
            .filter_map(|argument| match argument {
                LuaExpr::TableExpr(table) => Some(self.fields(&table)),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn symbol(
        &self,
        name: String,
        value: Value,
        range: TextRange,
        name_range: TextRange,
    ) -> Option<DocumentSymbol> {
        // Clients reject an empty name.
        if name.trim().is_empty() {
            return None;
        }
        Some(DocumentSymbol {
            name,
            detail: value.detail,
            kind: value.kind,
            range: self.document.to_lsp_range(range)?,
            selection_range: self.document.to_lsp_range(name_range)?,
            children: (!value.children.is_empty()).then_some(value.children),
            tags: None,
            #[allow(deprecated)]
            deprecated: None,
        })
    }
}

impl Value {
    /// The fields, when the value is a table; what a function has inside is its own.
    fn children_of_table(self) -> Vec<DocumentSymbol> {
        match self.kind {
            SymbolKind::OBJECT => self.children,
            _ => Vec::new(),
        }
    }
}

/// `M.sub.open`, `M:open`; `None` when the path is not made of names.
fn path_of(var: &LuaVarExpr) -> Option<String> {
    let path = match var {
        LuaVarExpr::NameExpr(name) => return name.get_access_path(),
        LuaVarExpr::IndexExpr(index) => {
            if !matches!(
                index.get_index_key()?,
                LuaIndexKey::Name(_) | LuaIndexKey::String(_)
            ) {
                return None;
            }
            let path = index.get_access_path()?;
            if !index
                .get_index_token()
                .is_some_and(|token| token.is_colon())
            {
                return Some(path);
            }
            path
        }
    };
    let (owner, name) = path.rsplit_once('.')?;
    Some(format!("{owner}:{name}"))
}

pub struct DocumentSymbolCapabilities;

impl RegisterCapabilities for DocumentSymbolCapabilities {
    fn register_capabilities(server_capabilities: &mut ServerCapabilities, _: &ClientCapabilities) {
        server_capabilities.document_symbol_provider = Some(OneOf::Right(DocumentSymbolOptions {
            label: None,
            work_done_progress_options: Default::default(),
        }));
    }
}

#[cfg(test)]
mod tests {
    use emmylua_code_analysis::VirtualWorkspace;
    use emmylua_parser::LuaAstNode;
    use lsp_types::DocumentSymbol;

    use super::File;

    fn print(symbols: &[DocumentSymbol], depth: usize, out: &mut String) {
        for symbol in symbols {
            let detail = symbol.detail.as_deref().unwrap_or_default();
            let line = format!("{:?} {} {detail}", symbol.kind, symbol.name);
            *out += &format!("{}{}\n", "  ".repeat(depth), line.trim_end());
            print(
                symbol.children.as_deref().unwrap_or_default(),
                depth + 1,
                out,
            );
        }
    }

    #[test]
    fn declarations_are_inside_what_declares_them() {
        let mut ws = VirtualWorkspace::new();
        let file_id = ws.def(
            r#"
            ---@class Panel
            local M = Class("Panel")
            M.Tbl = { a = 1, ["b"] = { c = "x" }, f = function(x) local y = x end, 7, [1] = { id = 2 } }
            local limit, name = 10, require("ui/name")
            local function helper(a, ...) local z = a; return z end
            function M:Show(x) self.shown = x; local function inner() end end
            function M.New() end
            function Global() end
            limit = 11
            if limit then Config = { open = false } end
            local Dialog = Base:extend { title = "t" }
            register(function() local hidden = 1 end, { key = 1 })
            return { helper = helper }
            "#,
        );
        let file = File {
            model: ws.analysis.semantic_model(file_id),
            document: ws.analysis.db.document(file_id).unwrap(),
        };
        let mut out = String::new();
        let chunk = file.model.chunk().unwrap();
        print(&file.symbols_under(chunk.syntax()), 0, &mut out);
        assert_eq!(
            out,
            r#"Class M
Object M.Tbl
  Field a 1
  Object b
    Field c "x"
  Function f (x)
Number limit 10
Variable name require("ui/name")
Function helper (a, ...)
Method M:Show (x)
  Function inner ()
Function M.New ()
Function Global ()
Object Config
  Field open false
Object Dialog
  Field title "t"
Field key 1
Field helper helper
"#
        );
    }
}
