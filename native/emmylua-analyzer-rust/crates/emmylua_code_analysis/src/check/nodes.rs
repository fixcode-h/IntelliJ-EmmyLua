//! IntelliJ-EmmyLua: the syntax nodes of the file being checked, bucketed by kind.
//!
//! Some forty checkers each looked for their nodes by walking the whole file,
//! and creating a cursor per node on every walk was a fifth of the time spent
//! on diagnostics. The file is walked once and the nodes are shared.

use std::cell::OnceCell;

use emmylua_parser::{LuaAstNode, LuaSyntaxKind, LuaSyntaxNode, LuaSyntaxTree};

#[derive(Default)]
pub(super) struct FileNodes {
    index: OnceCell<NodeIndex>,
}

struct NodeIndex {
    /// All nodes in the order `descendants` visits them.
    nodes: Vec<LuaSyntaxNode>,
    /// Kind -> positions in `nodes`, ascending.
    by_kind: Vec<(LuaSyntaxKind, Vec<u32>)>,
}

impl FileNodes {
    /// What `root.descendants().filter_map(N::cast)` yields.
    pub(super) fn of<N: LuaAstNode>(&self, tree: Option<&LuaSyntaxTree>) -> Vec<N> {
        let index = self.index.get_or_init(|| NodeIndex::new(tree));
        let mut buckets = index
            .by_kind
            .iter()
            .filter(|(kind, _)| N::can_cast(*kind))
            .map(|(_, positions)| positions);
        let (Some(first), second) = (buckets.next(), buckets.next()) else {
            return Vec::new();
        };
        let merged;
        let positions = if let Some(second) = second {
            let mut all: Vec<u32> = [first, second]
                .into_iter()
                .chain(buckets)
                .flatten()
                .copied()
                .collect();
            all.sort_unstable();
            merged = all;
            &merged
        } else {
            first
        };
        positions
            .iter()
            .filter_map(|position| N::cast(index.nodes[*position as usize].clone()))
            .collect()
    }
}

impl NodeIndex {
    fn new(tree: Option<&LuaSyntaxTree>) -> Self {
        let nodes: Vec<_> = tree
            .map(|tree| tree.get_red_root().descendants().collect())
            .unwrap_or_default();
        let mut by_kind: Vec<(LuaSyntaxKind, Vec<u32>)> = Vec::new();
        // Kinds are few (about a hundred); a slot table finds the bucket of a node.
        let mut slots: hashbrown::HashMap<LuaSyntaxKind, usize> = hashbrown::HashMap::new();
        for (position, node) in nodes.iter().enumerate() {
            let kind = LuaSyntaxKind::from(node.kind());
            let slot = *slots.entry(kind).or_insert_with(|| {
                by_kind.push((kind, Vec::new()));
                by_kind.len() - 1
            });
            by_kind[slot].1.push(position as u32);
        }
        Self { nodes, by_kind }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use emmylua_parser::{LuaAst, LuaCallExpr, LuaExpr, LuaParser, ParserConfig};

    fn assert_same_as_descendants<N: LuaAstNode>(tree: &LuaSyntaxTree, nodes: &FileNodes) {
        let expected: Vec<_> = tree
            .get_red_root()
            .descendants()
            .filter_map(N::cast)
            .map(|node| node.syntax().text_range())
            .collect();
        let actual: Vec<_> = nodes
            .of::<N>(Some(tree))
            .iter()
            .map(|node| node.syntax().text_range())
            .collect();
        assert!(!expected.is_empty());
        assert_eq!(actual, expected);
    }

    #[test]
    fn yields_the_nodes_of_a_walk_in_order() {
        let tree = LuaParser::parse(
            "---@param a number\nlocal function f(a) return g(a, h(a + 1)) end\nf(1); f({ x = f })",
            ParserConfig::default(),
        );
        let nodes = FileNodes::default();
        assert_same_as_descendants::<LuaCallExpr>(&tree, &nodes);
        assert_same_as_descendants::<LuaExpr>(&tree, &nodes);
        assert_same_as_descendants::<LuaAst>(&tree, &nodes);
    }
}
