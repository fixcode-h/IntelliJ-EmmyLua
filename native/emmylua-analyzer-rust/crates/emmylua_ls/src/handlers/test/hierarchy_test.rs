#[cfg(test)]
mod tests {
    use lsp_types::{CallHierarchyItem, Position, TypeHierarchyItem};

    use crate::handlers::{
        call_hierarchy::{self, incoming_calls, outgoing_calls},
        test_lib::ProviderVirtualWorkspace,
        type_hierarchy::{self, subtypes, supertypes},
    };

    fn workspace(files: &[(&str, &str)]) -> ProviderVirtualWorkspace {
        let mut ws = ProviderVirtualWorkspace::new();
        for (name, text) in files {
            ws.def_file(name, text);
        }
        ws
    }

    /// The start of the first `text` in the file.
    fn position_of(files: &[(&str, &str)], file: &str, text: &str) -> Position {
        let (_, content) = files.iter().find(|(name, _)| *name == file).unwrap();
        let before = &content[..content.find(text).unwrap()];
        let line = before.matches('\n').count() as u32;
        let character = before.len() - before.rfind('\n').map_or(0, |end| end + 1);
        Position::new(line, character as u32)
    }

    const CLASSES: &[(&str, &str)] = &[
        (
            "base.lua",
            "---@class Widget\nlocal Widget = {}\n\n---@class ui.Panel : Widget\n",
        ),
        (
            "shop.lua",
            "---@class Clickable\n\n---@class Shop : ui.Panel, Clickable\nlocal M = {}\n\nfunction M:Open()\n    local n = 1\nend\nreturn M\n",
        ),
        (
            "other.lua",
            "---@namespace ui\n\n---@class Bag : Panel\n\n---@class Panels\n\n---@class Row : Panels\n\n---@class List<T> : Panel\n",
        ),
        (
            "part.lua",
            "---@class (partial) Late\n\n---@class (partial) Late : Clickable\n",
        ),
        ("use.lua", "---@type Shop?\nlocal shop\nprint(shop)\n"),
    ];

    fn class_at(
        ws: &ProviderVirtualWorkspace,
        file: &str,
        text: &str,
    ) -> Option<TypeHierarchyItem> {
        let uri = ws.virtual_url_generator.new_uri(file);
        let items = type_hierarchy::prepare(&ws.analysis, &uri, position_of(CLASSES, file, text))?;
        assert_eq!(items.len(), 1);
        items.into_iter().next()
    }

    fn names(items: Option<Vec<TypeHierarchyItem>>) -> Vec<String> {
        items
            .unwrap_or_default()
            .into_iter()
            .map(|item| item.name)
            .collect()
    }

    #[test]
    fn a_class_is_found_by_name_by_value_and_from_inside_its_methods() {
        let ws = workspace(CLASSES);
        for (file, text) in [
            ("shop.lua", "Shop"),
            ("shop.lua", "M = {}"),
            ("shop.lua", "M:Open"),
            ("shop.lua", "Open"),
            ("shop.lua", "n = 1"),
            ("use.lua", "Shop"),
            ("use.lua", "shop\nprint"),
        ] {
            let found = class_at(&ws, file, text).map(|item| item.name);
            assert_eq!(found.as_deref(), Some("Shop"), "{file}: {text}");
        }
        assert!(class_at(&ws, "use.lua", "print").is_none());
    }

    #[test]
    fn supertypes_and_subtypes_are_the_direct_ones() {
        let ws = workspace(CLASSES);
        let db = &ws.analysis.db;
        let shop = class_at(&ws, "shop.lua", "Shop").unwrap();
        assert_eq!(names(supertypes(db, &shop)), ["ui.Panel", "Clickable"]);
        assert_eq!(names(subtypes(db, &shop)), [""; 0]);

        let panel = class_at(&ws, "base.lua", "ui.Panel").unwrap();
        assert_eq!(names(supertypes(db, &panel)), ["Widget"]);
        // `Row : Panels` is not one, `Bag` and `List` name it without the namespace.
        assert_eq!(names(subtypes(db, &panel)), ["Shop", "ui.Bag", "ui.List"]);

        // Only one of the definitions of `Late` names a parent.
        let clickable = class_at(&ws, "shop.lua", "Clickable").unwrap();
        assert_eq!(names(subtypes(db, &clickable)), ["Shop", "Late"]);
    }

    const CALLS: &[(&str, &str)] = &[
        (
            "bag.lua",
            concat!(
                "---@class Bag\n",
                "local M = {}\n",
                "function M:Open() end\n",
                "function M:Reopen()\n",
                "    self:Open()\n",
                "    self:Open()\n",
                "    self.Log('x')\n",
                "    local function later() self:Later() end\n",
                "    M.Each(function() self:Close() end)\n",
                "end\n",
                "M.Log = function(text) end\n",
                "function M:Later() end\n",
                "function M:Close() end\n",
                "function M.Each(callback) callback() end\n",
                "return M\n",
            ),
        ),
        (
            "use.lua",
            concat!(
                "local bag = require('bag')\n",
                "local function run()\n",
                "    bag:Open()\n",
                "end\n",
                "local handlers = { click = function() bag:Open() end }\n",
                "bag:Open()\n",
                "run()\n",
            ),
        ),
    ];

    fn function_at(ws: &ProviderVirtualWorkspace, file: &str, text: &str) -> CallHierarchyItem {
        let uri = ws.virtual_url_generator.new_uri(file);
        call_hierarchy::prepare(&ws.analysis, &uri, position_of(CALLS, file, text)).unwrap()
    }

    #[test]
    fn callers_are_listed_once_with_all_their_calls() {
        let ws = workspace(CALLS);
        let open = function_at(&ws, "bag.lua", "Open");
        assert_eq!(open.name, "M:Open");
        let calls: Vec<(String, usize)> = incoming_calls(&ws.analysis.db, &open)
            .unwrap()
            .into_iter()
            .map(|call| (call.from.name, call.from_ranges.len()))
            .collect();
        let expected = [("M:Reopen", 2), ("run", 1), ("click", 1), ("use.lua", 1)];
        assert_eq!(
            calls,
            expected.map(|(name, count)| (name.to_string(), count))
        );
    }

    #[test]
    fn callees_leave_out_those_of_inner_named_functions() {
        let ws = workspace(CALLS);
        let callees = |text: &str| -> Vec<(String, usize)> {
            let function = function_at(&ws, "bag.lua", text);
            outgoing_calls(&ws.analysis.db, &function)
                .unwrap()
                .into_iter()
                .map(|call| (call.to.name, call.from_ranges.len()))
                .collect()
        };
        let expected = [("M:Open", 2), ("M.Log", 1), ("M.Each", 1), ("M:Close", 1)];
        assert_eq!(
            callees("Reopen"),
            expected.map(|(name, count)| (name.to_string(), count))
        );
        // From inside the inner function.
        assert_eq!(callees("later"), [("M:Later".to_string(), 1)]);
    }
}
