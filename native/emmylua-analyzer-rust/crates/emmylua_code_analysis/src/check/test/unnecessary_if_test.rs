#[cfg(test)]
mod test {
    use crate::check;
    use crate::{DiagnosticCode, VirtualWorkspace};

    #[test]
    fn test_vararg_unknown_and_boolean_conditions_are_not_constant() {
        let diagnostics = check::test::check_source(
            r#"
            local function unknown(...)
                if ... then print('present') end
                assert(...)
            end
            ---@param ... boolean
            local function boolean(...)
                if ... then print('true') end
                assert(...)
            end
            unknown(false)
            boolean(false)
        "#,
        );
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
    }

    #[test]
    fn test_vararg_false_conditions_still_report_impossible_branches() {
        let diagnostics = check::test::check_source(
            r#"
            ---@param ... false
            local function always_false(...)
                if ... then print('unreachable') end
                assert(...)
            end
            always_false(false)
        "#,
        );
        let messages: Vec<_> = diagnostics
            .iter()
            .map(|d| (d.code, d.message.as_str()))
            .collect();
        assert_eq!(
            messages,
            vec![
                (
                    DiagnosticCode::UnnecessaryAssert,
                    "Impossible assert: this expression is always falsy; prefer `error()`"
                ),
                (
                    DiagnosticCode::UnnecessaryIf,
                    "Impossible `if` statement: this condition is always falsy"
                ),
            ]
        );
    }

    #[test]
    fn test_issue_392() {
        let mut ws = VirtualWorkspace::new();
        assert!(ws.has_no_diagnostic(DiagnosticCode::UnnecessaryIf,
        r#"
        local a = false ---@type boolean|nil
        if a == nil or a then -- Unnecessary `if` statement: this condition is always truthy [unnecessary-if]
            print('a is not false')
        end
        "#
        ));
    }

    #[test]
    fn test_issue_396() {
        let mut ws = VirtualWorkspace::new();
        assert!(ws.has_no_diagnostic(DiagnosticCode::UnnecessaryIf,
        r#"
        local a = false ---@type 'a'|'b'
        if a ~= 'a' then -- Unnecessary `if` statement: this condition is always truthy [unnecessary-if]
        end
        "#
        ));
    }

    /// IntelliJ-EmmyLua: a table-constructor field is mutable state; other
    /// writes are not merged into its type, so its literal must not make an
    /// `if` look constant.
    #[test]
    fn test_table_field_flag_written_elsewhere_is_not_constant() {
        let mut ws = VirtualWorkspace::new();
        assert!(ws.has_no_diagnostic(
            DiagnosticCode::UnnecessaryIf,
            r#"
        local state = { busy = false, cache = nil, list = {} }
        local function run()
            if state.busy then return end
            if not state.busy then state.busy = true end
            if (state.cache) then print(1) end
            if state.list then print(2) end
        end
        local function reset() state.busy = false state.list = nil end
        run() reset()
        "#
        ));
    }

    #[test]
    fn test_annotated_constant_still_reports() {
        let mut ws = VirtualWorkspace::new();
        assert!(!ws.has_no_diagnostic(
            DiagnosticCode::UnnecessaryIf,
            r#"
        local done = false ---@type false
        if done then print(1) end
        "#
        ));
    }

    /// IntelliJ-EmmyLua: a read inside a loop sees writes from earlier
    /// iterations, not only the value the loop was entered with.
    #[test]
    fn test_loop_carried_write_is_not_constant() {
        let mut ws = VirtualWorkspace::new();
        assert!(ws.has_no_diagnostic(
            DiagnosticCode::UnnecessaryIf,
            r#"
        local function f(lines)
            local found = false
            for _, line in ipairs(lines) do
                if line == "a" then
                    found = true
                elseif found then
                    print(line)
                end
            end
            local n = 0
            while n < 10 do
                if n > 5 then print(n) end
                n = n + 1
            end
            local done = false
            repeat
                if done then break end
                done = true
            until false
            local last = nil
            for i = 1, 3 do
                if last then print(last) end
                last = i
            end
        end
        f({})
        "#
        ));
    }

    /// A variable declared inside the loop starts over on every iteration.
    #[test]
    fn test_loop_local_still_reports() {
        let mut ws = VirtualWorkspace::new();
        assert!(!ws.has_no_diagnostic(
            DiagnosticCode::UnnecessaryIf,
            r#"
        for i = 1, 3 do
            local seen = false
            if seen then print(i) end
            seen = true
        end
        "#
        ));
    }

    /// IntelliJ-EmmyLua: a metatable that is its own metatable used to recurse
    /// until the stack overflowed (the server process aborts).
    #[test]
    fn test_self_metatable_does_not_overflow() {
        let diagnostics = check::test::check_source(
            r#"
            local mt = {}
            setmetatable(mt, mt)
            local a, b = {}, {}
            setmetatable(a, b)
            setmetatable(b, a)
            local t = setmetatable({}, mt)
            print(t.missing, a.missing, b.missing, t[1], a[1])
            if t.missing then print(1) end
        "#,
        );
        let _ = diagnostics;
    }

    /// Functions that return inside a `for` loop, or index an empty table
    /// filled later, are not constantly nil.
    #[test]
    fn test_loop_return_and_filled_table_are_not_constant() {
        let mut ws = VirtualWorkspace::new_with_init_std_lib();
        assert!(ws.has_no_diagnostic(
            DiagnosticCode::UnnecessaryIf,
            r#"
        local function first(t)
            for _, v in ipairs(t) do
                return v
            end
        end
        if first({1}) then print(1) end

        local prev = {}
        for i = 1, 3 do
            local item = prev[i]
            if item then print(item) end
            prev[i + 1] = i
        end

        local seen = {}
        table.insert(seen, 1)
        if seen[1] then print(2) end

        ---@param word string
        local function look(word, full)
            if word and not full then print(word) end
        end
        look("x", true)
        "#
        ));
    }
}
