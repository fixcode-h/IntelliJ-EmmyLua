//! IntelliJ-EmmyLua: code whose inference used to take minutes or overflow the stack.

use std::fmt::Write;
use std::time::Duration;

use crate::{DiagnosticCode, VirtualWorkspace};

/// Runs on its own thread, so that a regression fails instead of hanging.
fn diagnoses_in_time(source: String) -> Vec<String> {
    let (done, result) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let messages = super::check_source(&source)
            .into_iter()
            .map(|diagnostic| diagnostic.message)
            .collect();
        let _ = done.send(messages);
    });
    result
        .recv_timeout(Duration::from_secs(60))
        .expect("diagnosis finishes")
}

/// Every method returns what other methods return, with cycles: each path
/// through the call graph used to be inferred again (12 methods took minutes).
#[test]
fn test_methods_returning_each_other() {
    let count = 60;
    let mut source = String::from("---@class G\nlocal G = {}\n");
    for i in 0..count {
        let (a, b, c) = (
            (i * 7 + 3) % count,
            (i * 11 + 5) % count,
            (i * 5 + 1) % count,
        );
        write!(
            source,
            "function G:f{i}(x)\n  local v = self:f{a}(x)\n  if v then return self:f{b}(v) end\n  return self:f{c}(x)\nend\n"
        )
        .unwrap();
    }
    source.push_str("return G\n");
    diagnoses_in_time(source);
}

/// Without cycles the answer must still travel through the whole chain.
#[test]
fn test_return_type_through_a_long_call_chain() {
    let mut source = String::from("local M = {}\nM.f0 = function() return 1 end\n");
    for i in 1..200 {
        writeln!(source, "M.f{i} = function() return M.f{}() end", i - 1).unwrap();
    }
    source.push_str("return M\n");
    let mut ws = VirtualWorkspace::new();
    ws.def_file("chain.lua", &source);
    assert!(!ws.has_no_diagnostic(
        DiagnosticCode::AssignTypeMismatch,
        "local M = require('chain')\n---@type string\nlocal s = M.f199()\nprint(s)",
    ));
}

/// A function that is only partly known while its own cycle is inferred gets
/// its real type once the cycle is done.
#[test]
fn test_recursive_function_keeps_its_return_type() {
    let mut ws = VirtualWorkspace::new();
    let source = r#"
        local M = {}
        function M.count(n) if n then return M.step(n) end return 1 end
        function M.step(n) return M.count(n) end
        function M.name() return "a" end
        function M.both(n) M.count(n) return M.name() end
        ---@type number
        local s = M.both(1)
        print(s)
    "#;
    assert!(!ws.has_no_diagnostic(DiagnosticCode::AssignTypeMismatch, source));
}

/// Each repeated guard adds a join to walk back through; hundreds of them
/// overflowed the stack and took the whole server down.
#[test]
fn test_many_guards_on_one_member() {
    let mut source =
        String::from("---@class C\n---@field v C|nil\nlocal C = {}\nfunction C:go()\n");
    for _ in 0..400 {
        source.push_str("  if self.v then self.v:go() end\n");
    }
    source.push_str("end\nreturn C\n");
    diagnoses_in_time(source);
}

#[test]
fn test_long_or_chain() {
    let mut source = String::from("local function f(x)\n  return x == 0");
    for i in 1..400 {
        write!(source, "\n    or x == {i}").unwrap();
    }
    source.push_str("\nend\nreturn f\n");
    diagnoses_in_time(source);
}
