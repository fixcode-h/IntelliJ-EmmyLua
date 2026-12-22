//! Regression guards for two quadratic costs of reading a local through a long chain of flow
//! nodes that leave it alone or write it:
//!
//! ```lua
//! ---@param h H
//! local function f(h)
//!   if h.a then elseif h.b then end -- n times
//!   return h
//! end
//!
//! local function g()
//!   local x = 0
//!   x = x + 1 -- n times
//!   return x
//! end
//! ```
//!
//! A value read met the memo only where it started, so each read walked back through every
//! earlier untouched merge, or every earlier write: n reads × n nodes. 0.25.1 is linear here.

use crate::VirtualWorkspace;
use crate::semantic_model::flow::flow_metrics;
use emmylua_parser::{LuaAstNode, LuaIndexExpr, LuaNameExpr};

fn untouched_merge_chain(n: usize) -> String {
    let mut content = String::from(
        "---@class H\n---@field a? boolean\n---@field b? boolean\n\n---@param h H\nlocal function f(h)\n",
    );
    for _ in 0..n {
        content.push_str("  if h.a then elseif h.b then end\n");
    }
    content.push_str("  return h\nend\nreturn f\n");
    content
}

fn reassigned_chain(n: usize) -> String {
    let mut content = String::from("local function g()\n  local x = 0\n");
    for _ in 0..n {
        content.push_str("  x = x + 1\n");
    }
    content.push_str("  return x\nend\nreturn g\n");
    content
}

/// Every read of `h` sits behind a guard on `h`, so its walk starts with a narrowing.
fn guarded_read_chain(n: usize) -> String {
    let mut content =
        String::from("---@class H\n---@field a? H\n\n---@param h H\nlocal function f(h)\n");
    for _ in 0..n {
        content.push_str("  if h.a then print(h.a) end\n");
    }
    content.push_str("  return h\nend\nreturn f\n");
    content
}

/// Plain statements between the last write of a local and its reads.
fn constant_chain(n: usize) -> String {
    let mut content = String::from("local base = 1\nbase = base + 1\n");
    for i in 0..n {
        content.push_str(&format!("C{i} = base\n"));
    }
    content.push_str("return base\n");
    content
}

/// Flow steps to read every `name` in `source`, and the type of the last read.
fn read_steps(source: &str, name: &str) -> (u64, String) {
    let mut ws = VirtualWorkspace::new();
    let fid = ws.def_file("chain.lua", source);
    let model = ws.analysis.semantic_model(fid);
    flow_metrics::reset();
    let mut last = None;
    for expr in model.chunk().expect("chunk").descendants::<LuaNameExpr>() {
        if expr.get_name_text().as_deref() == Some(name) {
            last = Some(model.type_of_expr_at(expr.get_syntax_id(), expr.get_position()));
        }
    }
    let steps = flow_metrics::trace_steps() + flow_metrics::branch_scan_steps();
    (steps, ws.humanize_type(last.expect("a read")))
}

/// Steps at n = 16, 64, 256 stay within twice a linear extrapolation from n = 16, and the last
/// read has the type `expected` at every n.
fn assert_linear(what: &str, expected: &str, read_at: impl Fn(usize) -> (u64, String)) {
    let measurements: Vec<_> = [16usize, 64, 256]
        .into_iter()
        .map(|n| {
            let (steps, ty) = read_at(n);
            assert_eq!(ty, expected, "type of the last read for {n} {what}");
            (n, steps)
        })
        .collect();
    let (n_first, steps_first) = measurements[0];
    assert!(steps_first > 0, "no flow steps counted: {measurements:?}");
    for (n, steps) in &measurements {
        let bound = steps_first * (*n as u64) / (n_first as u64) * 2;
        assert!(
            *steps <= bound,
            "{steps} flow steps for {n} {what} (bound {bound}, linear from n = {n_first}): \
             each read walks back through all earlier ones. All: {measurements:?}"
        );
    }
}

#[test]
fn reads_past_untouched_merges_stay_linear() {
    assert_linear("conditionals", "H", |n| {
        read_steps(&untouched_merge_chain(n), "h")
    });
}

#[test]
fn reads_of_a_reassigned_local_stay_linear() {
    assert_linear("writes", "integer", |n| {
        read_steps(&reassigned_chain(n), "x")
    });
}

#[test]
fn reads_behind_guards_stay_linear() {
    assert_linear("guarded reads", "H", |n| {
        read_steps(&guarded_read_chain(n), "h")
    });
}

#[test]
fn reads_past_unrelated_statements_stay_linear() {
    assert_linear("constants", "integer", |n| {
        read_steps(&constant_chain(n), "base")
    });
}

/// The last assignment reads `queue` behind the guard while the type of `queue` itself is
/// being worked out. What that read sees then must not stay behind for the guard's own read.
#[test]
fn a_read_during_the_declaration_query_leaves_no_memo() {
    let mut ws = VirtualWorkspace::new();
    let fid = ws.def_file(
        "queue.lua",
        r#"
        local queues = {}
        ---@param key string
        function Exists(key)
          local queue = queues[key]
          if queue then
            return queue
          end
          queue = setmetatable(queue, Meta)
        end
        "#,
    );
    let mut model = ws.analysis.semantic_model(fid);
    let decl = model
        .file_facts()
        .expect("facts")
        .decls
        .iter()
        .find(|decl| decl.name == "queue")
        .expect("the local")
        .id();
    model.type_of_decl(&decl);
    let guard = model
        .chunk()
        .expect("chunk")
        .descendants::<LuaNameExpr>()
        .find(|expr| expr.get_name_text().as_deref() == Some("queue"))
        .expect("the guard");
    let ty = model.type_of_expr_at(guard.get_syntax_id(), guard.get_position());
    model = ws.analysis.semantic_model(fid);
    let fresh = model.type_of_expr_at(guard.get_syntax_id(), guard.get_position());
    assert_eq!(ws.humanize_type(ty), ws.humanize_type(fresh));
}

/// Reads of one field path share a trace only when no local stands for a part of it.
#[test]
fn a_guard_through_an_alias_narrows_only_after_it() {
    let mut ws = VirtualWorkspace::new();
    let fid = ws.def_file(
        "alias.lua",
        r#"
        ---@class Leaf
        ---@class Node
        ---@field leaf? Leaf
        ---@class Root
        ---@field node Node

        ---@param root Root
        local function f(root)
          print(root.node.leaf)
          local node = root.node
          if node.leaf then
            print(root.node.leaf)
          end
          print(root.node.leaf)
        end
        "#,
    );
    let model = ws.analysis.semantic_model(fid);
    let types: Vec<_> = model
        .chunk()
        .expect("chunk")
        .descendants::<LuaIndexExpr>()
        .filter(|expr| expr.syntax().text() == "root.node.leaf")
        .map(|expr| model.type_of_expr_at(expr.get_syntax_id(), expr.get_position()))
        .map(|ty| ws.humanize_type(ty))
        .collect();
    assert_eq!(types, ["Leaf?", "Leaf", "Leaf?"]);
}

/// The receiver of every call in a chain is the call before it; each is run once.
#[test]
fn a_long_call_chain_keeps_the_type_of_its_last_call() {
    let mut ws = VirtualWorkspace::new();
    let mut source = String::from(
        r#"
        ---@class Builder
        local Builder = {}
        ---@param name string
        ---@return Builder
        function Builder:add(name) return self end
        ---@generic T
        ---@param value T
        ---@return T
        function Builder:done(value) return value end
        ---@type Builder
        local builder
        local result = builder"#,
    );
    source.push_str(&":add('x')".repeat(200));
    source.push_str(":done(1)\nreturn result\n");
    let fid = ws.def_file("builder.lua", &source);
    let model = ws.analysis.semantic_model(fid);
    let read = model
        .chunk()
        .expect("chunk")
        .descendants::<LuaNameExpr>()
        .last()
        .expect("a read");
    let ty = model.type_of_expr_at(read.get_syntax_id(), read.get_position());
    assert_eq!(ws.humanize_type(ty), "integer");
}
