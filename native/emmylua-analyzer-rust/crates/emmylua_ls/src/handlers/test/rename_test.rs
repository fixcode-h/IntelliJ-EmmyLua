#[cfg(test)]
mod tests {
    use crate::handlers::rename::rename;
    use crate::handlers::test_lib::{ProviderVirtualWorkspace, check};
    use googletest::prelude::*;
    use lsp_types::{Position, Range, TextEdit};

    #[gtest]
    fn test_int_key() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        check!(ws.check_rename(
            r#"
                local export = {
                    [<??>1] = 1,
                }

                export[1] = 2
            "#,
            "2".to_string(),
            vec![(
                "virtual_0.lua".to_string(),
                vec![
                    TextEdit {
                        range: Range::new(Position::new(2, 21), Position::new(2, 22),),
                        new_text: "2".to_string(),
                    },
                    TextEdit {
                        range: Range::new(Position::new(5, 23), Position::new(5, 24),),
                        new_text: "2".to_string(),
                    },
                ],
            )]
        ));
        check!(ws.check_rename(
            r#"
                local export = {
                    [1] = 1,
                }

                export[<??>1] = 2
            "#,
            "2".to_string(),
            vec![(
                "virtual_1.lua".to_string(),
                vec![
                    TextEdit {
                        range: Range::new(Position::new(2, 21), Position::new(2, 22),),
                        new_text: "2".to_string(),
                    },
                    TextEdit {
                        range: Range::new(Position::new(5, 23), Position::new(5, 24),),
                        new_text: "2".to_string(),
                    },
                ],
            )]
        ));
        Ok(())
    }

    #[gtest]
    fn test_int_key_in_class() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        check!(ws.check_rename(
            r#"
                ---@class Test
                ---@field [<??>1] number
                local Test = {}

                Test[1] = 2
            "#,
            "2".to_string(),
            vec![(
                "virtual_0.lua".to_string(),
                vec![
                    TextEdit {
                        range: Range::new(Position::new(2, 27), Position::new(2, 28)),
                        new_text: "2".to_string(),
                    },
                    TextEdit {
                        range: Range::new(Position::new(5, 21), Position::new(5, 22)),
                        new_text: "2".to_string(),
                    },
                ],
            )],
        ));
        Ok(())
    }

    #[gtest]
    fn test_rename_class_field() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        check!(ws.check_rename(
            r#"
                ---@class AnonymousObserver
                local AnonymousObserver

                function AnonymousObserver:__init(next)
                    self.ne<??>xt = next
                end

                function AnonymousObserver:onNextCore(value)
                    self.next(value)
                end
            "#,
            "_next".to_string(),
            vec![(
                "virtual_0.lua".to_string(),
                vec![
                    TextEdit {
                        range: Range::new(Position::new(5, 25), Position::new(5, 29),),
                        new_text: "_next".to_string(),
                    },
                    TextEdit {
                        range: Range::new(Position::new(9, 25), Position::new(9, 29),),
                        new_text: "_next".to_string(),
                    },
                ],
            )]
        ));
        Ok(())
    }

    #[gtest]
    fn test_rename_generic_type() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        check!(ws.check_rename(
            r#"
                ---@class Params<T>

                ---@type Para<??>ms<number>
            "#,
            "Params1".to_string(),
            vec![(
                "virtual_0.lua".to_string(),
                vec![
                    TextEdit {
                        range: Range::new(Position::new(3, 25), Position::new(3, 31)),
                        new_text: "Params1".to_string(),
                    },
                    TextEdit {
                        range: Range::new(Position::new(1, 26), Position::new(1, 32)),
                        new_text: "Params1".to_string(),
                    },
                ],
            )]
        ));
        Ok(())
    }

    #[gtest]
    fn test_rename_class_field_1() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        check!(ws.check_rename(
            r#"
                ---@class ABC
                local ABC = {}

                local function test()
                end
                ABC.te<??>st = test

                ABC.test()
            "#,
            "test1".to_string(),
            vec![(
                "virtual_0.lua".to_string(),
                vec![
                    TextEdit {
                        range: Range::new(Position::new(8, 20), Position::new(8, 24)),
                        new_text: "test1".to_string(),
                    },
                    TextEdit {
                        range: Range::new(Position::new(6, 20), Position::new(6, 24)),
                        new_text: "test1".to_string(),
                    },
                ],
            )]
        ));
        Ok(())
    }

    #[gtest]
    fn test_doc_param() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        {
            check!(ws.check_rename(
                r#"
                    ---@param aaa<??> number
                    local function test(aaa)
                        local b = aaa
                    end
                "#,
                "aaa1".to_string(),
                vec![(
                    "virtual_0.lua".to_string(),
                    vec![
                        TextEdit {
                            range: Range::new(Position::new(1, 30), Position::new(1, 33)),
                            new_text: "aaa1".to_string(),
                        },
                        TextEdit {
                            range: Range::new(Position::new(2, 40), Position::new(2, 43)),
                            new_text: "aaa1".to_string(),
                        },
                        TextEdit {
                            range: Range::new(Position::new(3, 34), Position::new(3, 37)),
                            new_text: "aaa1".to_string(),
                        },
                    ],
                )]
            ));
        }
        {
            check!(ws.check_rename(
                r#"
                    ---@param aaa<??> number
                    function testA(aaa)
                        local b = aaa
                    end
                "#,
                "aaa1".to_string(),
                vec![(
                    "virtual_1.lua".to_string(),
                    vec![
                        TextEdit {
                            range: Range::new(Position::new(1, 30), Position::new(1, 33),),
                            new_text: "aaa1".to_string(),
                        },
                        TextEdit {
                            range: Range::new(Position::new(2, 35), Position::new(2, 38),),
                            new_text: "aaa1".to_string(),
                        },
                        TextEdit {
                            range: Range::new(Position::new(3, 34), Position::new(3, 37),),
                            new_text: "aaa1".to_string(),
                        },
                    ],
                )]
            ));
        }
        Ok(())
    }

    #[gtest]
    fn test_namespace_class() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        ws.def_file(
            "a.lua",
            r#"
                ---@param a Luakit.Test.Abc
                local function Of(a)
                end
            "#,
        );
        check!(ws.check_rename(
            r#"
                ---@namespace Luakit
                ---@class Test.Abc<??>
                local Test = {}
            "#,
            "Abc".to_string(),
            vec![
                (
                    "virtual_0.lua".to_string(),
                    vec![TextEdit {
                        range: Range::new(Position::new(2, 26), Position::new(2, 34)),
                        new_text: "Abc".to_string(),
                    }]
                ),
                (
                    "a.lua".to_string(),
                    vec![TextEdit {
                        range: Range::new(Position::new(1, 28), Position::new(1, 43)),
                        new_text: "Luakit.Abc".to_string(),
                    }],
                ),
            ]
        ));
        Ok(())
    }

    #[gtest]
    fn test_namespace_class_1() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        check!(ws.check_rename(
            r#"
                ---@namespace Luakit
                ---@class Abc
                local Test = {}

                ---@type Abc<??>
                local a = Test
            "#,
            "AAA".to_string(),
            vec![(
                "virtual_0.lua".to_string(),
                vec![
                    TextEdit {
                        range: Range::new(Position::new(5, 25), Position::new(5, 28)),
                        new_text: "AAA".to_string(),
                    },
                    TextEdit {
                        range: Range::new(Position::new(2, 26), Position::new(2, 29)),
                        new_text: "AAA".to_string(),
                    },
                ],
            )]
        ));
        Ok(())
    }

    /// The lines that a rename changes, as they read afterwards.
    fn renamed(ws: &ProviderVirtualWorkspace, edit: lsp_types::WorkspaceEdit) -> Vec<String> {
        let mut lines = Vec::new();
        for (uri, mut edits) in edit.changes.unwrap_or_default() {
            let file_id = ws.analysis.get_file_id(&uri).unwrap();
            let text = ws.analysis.db.get_file_text(file_id).unwrap();
            let mut text: Vec<String> = text.lines().map(str::to_string).collect();
            edits.sort_by_key(|edit| std::cmp::Reverse(edit.range.start));
            let mut changed: Vec<usize> = Vec::new();
            for edit in edits {
                let (start, end) = (edit.range.start, edit.range.end);
                let line = &mut text[start.line as usize];
                line.replace_range(
                    start.character as usize..end.character as usize,
                    &edit.new_text,
                );
                changed.push(start.line as usize);
            }
            changed.dedup();
            lines.extend(changed.iter().map(|&line| text[line].trim().to_string()));
        }
        lines.sort();
        lines
    }

    #[gtest]
    fn test_rename_member_in_all_files() -> Result<()> {
        let mut ws = ProviderVirtualWorkspace::new();
        let (class, position) = check!(ProviderVirtualWorkspace::handle_file_content(
            r#"
            ---@class Window
            ---@field title string
            local Window = {}
            function Window:sh<??>ow() self.title = "a" end
            local other = { show = 1 }
            print(other.show)
            return Window
            "#,
        ));
        let file_id = ws.def_file("window.lua", &class);
        ws.def_file(
            "user.lua",
            r#"
            local Window = require("window")
            Window:show()
            ---@type Window
            local w
            w["show"](w)
            w.title = "b"
            "#,
        );
        ws.def_file(
            "more.lua",
            r#"
            ---@class Window
            local Window = require("window")
            function Window:close() self:show() self.title = nil end
            "#,
        );
        let edit = rename(&ws.analysis, file_id, position, "open".to_string()).or_fail()?;
        verify_eq!(
            renamed(&ws, edit),
            vec![
                "Window:open()",
                r#"function Window:close() self:open() self.title = nil end"#,
                r#"function Window:open() self.title = "a" end"#,
                r#"w["open"](w)"#,
            ]
        )?;

        // From any declaration of the field: here the assignment in the method.
        let position = Position::new(4, 42);
        let edit = rename(&ws.analysis, file_id, position, "caption".to_string()).or_fail()?;
        verify_eq!(
            renamed(&ws, edit),
            vec![
                "---@field caption string",
                r#"function Window:close() self:show() self.caption = nil end"#,
                r#"function Window:show() self.caption = "a" end"#,
                r#"w.caption = "b""#,
            ]
        )
    }
}
