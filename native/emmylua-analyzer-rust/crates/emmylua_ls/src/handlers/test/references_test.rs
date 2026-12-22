#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use crate::handlers::references::references;
    use crate::handlers::test_lib::{ProviderVirtualWorkspace, VirtualLocation, check};
    use googletest::prelude::*;

    #[gtest]
    fn test_vararg_references_stay_in_the_declaring_function() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        check!(
            ws.check_references(
                r#"
                local function outer(...)
                    print(.<??>..)
                    local function inner(...)
                        print(...)
                    end
                    return ...
                end
            "#,
                vec![],
                vec![1, 2, 6]
                    .into_iter()
                    .map(|line| VirtualLocation {
                        file: "".to_string(),
                        line,
                    })
                    .collect()
            )
        );
        Ok(())
    }

    // M3 batch 2 retirement: module export alias following (`export.flush = flush` → `require("mod").flush`
    // binding chain) requires cross-file alias chain queries at the semantic layer; see migration notes §M3.
    #[gtest]
    fn test_function_references() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        check!(ws.check_references(
            r#"
                local export = {}
                local function fl<??>ush()
                end
                export.flush = flush
                return export
            "#,
            vec![(
                "1.lua",
                r#"
                    local flush = require("virtual_0").flush
                    flush()
                "#,
            )],
            vec![
                VirtualLocation {
                    file: "".to_string(),
                    line: 2,
                },
                VirtualLocation {
                    file: "".to_string(),
                    line: 4,
                },
                VirtualLocation {
                    file: "1.lua".to_string(),
                    line: 1,
                },
                VirtualLocation {
                    file: "1.lua".to_string(),
                    line: 1,
                },
                VirtualLocation {
                    file: "1.lua".to_string(),
                    line: 2,
                },
                VirtualLocation {
                    file: "1.lua".to_string(),
                    line: 1,
                },
                VirtualLocation {
                    file: "".to_string(),
                    line: 4,
                },
            ]
        ));
        Ok(())
    }

    // M3 batch 2 retirement: module export alias following; see migration notes §M3.
    #[gtest]
    fn test_function_references_2() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        check!(ws.check_references(
            r#"
                local function fl<??>ush()
                end
                return {
                    flush = flush,
                }
            "#,
            vec![(
                "1.lua",
                r#"
                    local flush = require("virtual_0").flush
                    flush()
                "#,
            )],
            vec![
                VirtualLocation {
                    file: "".to_string(),
                    line: 1,
                },
                VirtualLocation {
                    file: "".to_string(),
                    line: 4,
                },
                VirtualLocation {
                    file: "1.lua".to_string(),
                    line: 1,
                },
                VirtualLocation {
                    file: "1.lua".to_string(),
                    line: 1,
                },
                VirtualLocation {
                    file: "1.lua".to_string(),
                    line: 2,
                },
                VirtualLocation {
                    file: "1.lua".to_string(),
                    line: 1,
                },
                VirtualLocation {
                    file: "".to_string(),
                    line: 4,
                },
            ]
        ));
        Ok(())
    }

    // M3 batch 2 retirement: `return init` module export → require binding alias following; see migration notes §M3.
    #[gtest]
    fn test_module_return() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();

        check!(ws.check_references(
            r#"
                local function init()
                end
                return in<??>it
            "#,
            vec![(
                "a.lua",
                r#"
                local init = require("virtual_0")
                init()
            "#,
            )],
            vec![
                VirtualLocation {
                    file: "virtual_0.lua".to_string(),
                    line: 1,
                },
                VirtualLocation {
                    file: "a.lua".to_string(),
                    line: 1,
                },
                VirtualLocation {
                    file: "a.lua".to_string(),
                    line: 2,
                },
                VirtualLocation {
                    file: "virtual_0.lua".to_string(),
                    line: 3,
                },
            ],
        ));
        Ok(())
    }

    #[gtest]
    fn test_module_return_2() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        ws.def_file(
            "a.lua",
            r#"
            local function getA()
            end
            return {
                getA = getA
            }
        "#,
        );

        check!(ws.check_references(
            r#"
                local AModule = require("a")
                AMo<??>dule.getA()
            "#,
            vec![],
            vec![
                VirtualLocation {
                    file: "virtual_0.lua".to_string(),
                    line: 1,
                },
                VirtualLocation {
                    file: "virtual_0.lua".to_string(),
                    line: 2,
                },
            ],
        ));
        Ok(())
    }

    #[gtest]
    fn test_module_return_required_by_path_with_slashes() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        let (manager, position) = check!(ProviderVirtualWorkspace::handle_file_content(
            r#"
                local Man<??>ager = {}
                function Manager:get() return 1 end
                return Manager
            "#,
        ));
        let file_id = ws.def_file("ui/manager.lua", &manager);
        // `first` holds what a method returned, not the manager itself.
        ws.def_file(
            "user.lua",
            r#"
                local Other = require("ui/manager")
                local t = { first = Other:get() }
                print(t.first)
            "#,
        );

        let result = references(&ws.analysis, file_id, position, true)
            .ok_or("failed to get references")
            .or_fail()?;

        let mut found = result
            .iter()
            .map(|at| (at.uri.as_str().ends_with("user.lua"), at.range.start.line))
            .collect::<Vec<_>>();
        found.sort();
        verify_eq!(
            found,
            vec![(false, 1), (false, 2), (false, 3), (true, 1), (true, 2)]
        )
    }

    #[gtest]
    fn test_constructor_attribute_references_class_call() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new_with_init_std_lib();
        check!(ws.check_references(
            r#"
                ---@generic T
                ---@[constructor("init")]
                ---@param class `T`
                ---@return T
                function meta(class)
                    return {}
                end

                ---@class AAAA
                local AAAA = meta("AAAA")

                function AAAA:in<??>it()
                end

                local c = AAAA()
            "#,
            vec![],
            vec![
                VirtualLocation {
                    file: "".to_string(),
                    line: 12,
                },
                VirtualLocation {
                    file: "".to_string(),
                    line: 15,
                },
            ],
        ));
        Ok(())
    }

    #[gtest]
    fn test_goto_label_references() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        check!(ws.check_references(
            r#"
                while true do
                    goto cont
                    ::co<??>nt::
                end
            "#,
            vec![],
            vec![
                VirtualLocation {
                    file: "".to_string(),
                    line: 2,
                },
                VirtualLocation {
                    file: "".to_string(),
                    line: 3,
                },
            ],
        ));
        Ok(())
    }

    #[gtest]
    fn test_references_excludes_declaration_when_requested() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();

        let (main_content, position) = check!(ProviderVirtualWorkspace::handle_file_content(
            r#"
                local tar<??>get = 1
                print(target)
                target = 2
            "#,
        ));
        let file_id = ws.def(&main_content);

        let result = references(&ws.analysis, file_id, position, false)
            .ok_or("failed to get references")
            .or_fail()?;

        let mut lines = result
            .iter()
            .map(|location| location.range.start.line)
            .collect::<Vec<_>>();
        lines.sort();
        verify_eq!(lines, vec![2, 3])
    }

    #[gtest]
    fn test_member_references_alias_cycle_does_not_stack_overflow() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();

        let (main_content, position) = check!(ProviderVirtualWorkspace::handle_file_content(
            r#"
                local t = {}
                t.m<??> = function() end
                local x = t.m
                t.m = x
            "#,
        ));
        let file_id = ws.def(&main_content);

        let result = references(&ws.analysis, file_id, position, true)
            .ok_or("failed to get references")
            .or_fail()?;

        let lines: HashSet<u32> = result.iter().map(|l| l.range.start.line).collect();
        assert!(lines.contains(&2));
        assert!(lines.contains(&3));
        assert!(lines.contains(&4));
        Ok(())
    }

    /// `self.Open` is looked at in a file whose class inherits it, or that names a `self`.
    #[gtest]
    fn test_member_references_on_self_of_other_classes() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        ws.def_file(
            "child.lua",
            "---@class Child : Base\nlocal M = {}\nfunction M:Run()\n    self:Open()\nend\n",
        );
        ws.def_file(
            "own.lua",
            "---@class Own : Base\nlocal M = {}\nfunction M:Open()\n    self:Open()\nend\n",
        );
        ws.def_file(
            "two.lua",
            "---@class Two : Base\nlocal A = {}\nfunction A:Run()\n    self:Open()\nend\n---@class Three\nlocal B = {}\nfunction B:Open()\n    self:Open()\nend\n",
        );
        ws.def_file(
            "param.lua",
            "---@class Param\nlocal M = {}\nfunction M:Open() end\n---@param self Base\nlocal function run(self)\n    self:Open()\nend\n",
        );
        ws.def_file(
            "callback.lua",
            "---@class Callback\nlocal M = {}\nfunction M:Open() end\n---@param run fun(self: Base)\nlocal function load(run) end\nfunction M:Load()\n    self:Open()\n    load(function(self) self:Open() end)\nend\n",
        );
        let file_id = ws.def_file(
            "base.lua",
            "---@class Base\nlocal M = {}\nfunction M:Open() end\nreturn M\n",
        );
        let found =
            references(&ws.analysis, file_id, lsp_types::Position::new(2, 12), true).unwrap();
        let mut found: Vec<(String, u32)> = found
            .into_iter()
            .map(|location| {
                let uri = location.uri.as_str();
                let file = uri[uri.rfind('/').unwrap() + 1..].to_string();
                (file, location.range.start.line)
            })
            .collect();
        found.sort();
        let expected = [
            ("base.lua", 2),
            ("callback.lua", 7),
            ("child.lua", 3),
            ("param.lua", 5),
            ("two.lua", 3),
        ];
        assert_eq!(found, expected.map(|(file, line)| (file.to_string(), line)));
        Ok(())
    }
}
