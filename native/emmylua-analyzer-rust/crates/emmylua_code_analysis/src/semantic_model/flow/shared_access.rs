//! Lets reads of the same field share one memoized trace.
//!
//! A trace is computed for one read (`access`): what a guard or a write on the way says
//! about it is decided by comparing access paths, with local aliases (`local x = self.a`)
//! expanded as they stand at that read. Without such an alias only the path counts, and all
//! reads of `self.a.b` get the same type at the same flow node. A method that tests and uses
//! one field a thousand times would otherwise walk back to its start for every read.

use emmylua_parser::{LuaAstNode, LuaExpr, LuaIndexExpr, LuaSyntaxId, LuaSyntaxKind};
use hashbrown::{HashMap, HashSet};
use std::rc::Rc;

use super::index_access_path;
use crate::member_key::LuaMemberKey;
use crate::semantic_db::def::{AccessPath, SemanticId};
use crate::semantic_model::SemanticModel;

/// What the locals of a file are initialized with, when that is an access path.
#[derive(Debug, Default)]
pub(crate) struct LocalAliases {
    /// Locals that stand for another path.
    aliases: HashSet<SemanticId>,
    /// The keys after a declaration that some local stands for:
    /// `local x = self.a` is `self` -> `[a]`.
    targets: HashMap<SemanticId, Vec<Vec<LuaMemberKey>>>,
}

impl LocalAliases {
    fn of_file(model: &SemanticModel) -> Option<Self> {
        let facts = model.file_facts()?;
        let root = model.syntax_tree()?.get_red_root();
        let mut result = Self::default();
        for decl in &facts.decls {
            let Some(syntax) = decl.value_expr_syntax.filter(|syntax| {
                matches!(
                    syntax.get_kind(),
                    LuaSyntaxKind::NameExpr | LuaSyntaxKind::IndexExpr | LuaSyntaxKind::ParenExpr
                )
            }) else {
                continue;
            };
            let Some((owner, keys)) = syntax
                .to_node_from_root(&root)
                .and_then(LuaExpr::cast)
                .and_then(|expr| index_access_path(model, &expr))
            else {
                continue;
            };
            result.aliases.insert(decl.id());
            result.targets.entry(owner).or_default().push(keys);
        }
        Some(result)
    }

    /// Whether some local can stand for the path, one of its owners, or the path starts at one.
    fn reach(&self, path: &AccessPath) -> bool {
        self.aliases.contains(&path.root)
            || self
                .targets
                .get(&path.root)
                .is_some_and(|targets| targets.iter().any(|keys| path.keys.starts_with(keys)))
    }
}

/// The read whose trace states `access` can use: the first one of the same path,
/// or `access` itself when its position matters.
pub(super) fn shared_access(model: &SemanticModel, access: &LuaIndexExpr) -> LuaSyntaxId {
    let syntax = access.get_syntax_id();
    let file_id = model.file_id();
    if let Some(shared) = model.cache.borrow().shared_access.get(&(file_id, syntax)) {
        return *shared;
    }
    let shared = first_access_of_path(model, syntax).unwrap_or(syntax);
    model
        .cache
        .borrow_mut()
        .shared_access
        .insert((file_id, syntax), shared);
    shared
}

fn first_access_of_path(model: &SemanticModel, syntax: LuaSyntaxId) -> Option<LuaSyntaxId> {
    let path = model.member_use(syntax)?.access_path.as_ref()?;
    // A global is resolved again at every read.
    if !matches!(path.root, SemanticId::Decl(_)) || !path.is_exact() {
        return None;
    }
    let file_id = model.file_id();
    let known = model.cache.borrow().local_aliases.get(&file_id).cloned();
    let aliases = match known {
        Some(aliases) => aliases,
        None => {
            let aliases = Rc::new(LocalAliases::of_file(model)?);
            let mut cache = model.cache.borrow_mut();
            cache.local_aliases.insert(file_id, Rc::clone(&aliases));
            aliases
        }
    };
    if aliases.reach(path) {
        return None;
    }
    let mut cache = model.cache.borrow_mut();
    let first = cache
        .first_access
        .entry((file_id, path.clone()))
        .or_insert(syntax);
    Some(*first)
}
