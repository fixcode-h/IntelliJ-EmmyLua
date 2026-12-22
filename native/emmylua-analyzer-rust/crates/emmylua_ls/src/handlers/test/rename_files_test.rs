#[cfg(test)]
mod tests {
    use crate::handlers::{test_lib::ProviderVirtualWorkspace, workspace::require_edits};

    /// What the `require` calls in `text` are after `old` is renamed to `new`. Lines without an
    /// edit are left out.
    fn after_rename(files: &[&str], old: &str, new: &str, text: &str) -> Vec<String> {
        let mut ws = ProviderVirtualWorkspace::new();
        for file in files {
            ws.def_file(file, "return {}\n");
        }
        ws.def_file("user.lua", text);
        let old_uri = ws.virtual_url_generator.new_uri(old);
        let new_uri = ws.virtual_url_generator.new_uri(new);
        ws.analysis.remove_file_by_uri(&old_uri);
        ws.def_file(new, "return {}\n");

        let edits = require_edits(&ws.analysis, &[(old_uri, new_uri)]);
        let mut edits: Vec<_> = edits.into_values().flatten().collect();
        edits.sort_by_key(|edit| edit.range.start.line);
        let lines: Vec<&str> = text.lines().collect();
        edits
            .into_iter()
            .map(|edit| {
                let line = lines[edit.range.start.line as usize];
                let start = edit.range.start.character as usize;
                let end = edit.range.end.character as usize;
                format!("{}{}{}", &line[..start], edit.new_text, &line[end..])
            })
            .collect()
    }

    #[test]
    fn a_renamed_file_is_required_by_its_new_name() {
        let text =
            "require('UI.Shop')\nrequire \"UI/Shop\"\nrequire('UI.ShopItem')\nprint('UI.Shop')\n";
        assert_eq!(
            after_rename(
                &["UI/Shop.lua", "UI/ShopItem.lua"],
                "UI/Shop.lua",
                "UI/Store.lua",
                text
            ),
            ["require('UI.Store')", "require \"UI/Store\""]
        );
    }

    #[test]
    fn modules_with_a_name_that_ends_alike_stay() {
        assert_eq!(
            after_rename(
                &["UI/BigShop.lua", "Shop.lua"],
                "UI/BigShop.lua",
                "UI/Store.lua",
                "require('Shop')\nrequire('UI.BigShop')\n"
            ),
            ["require('UI.Store')"]
        );
        // `Shop` is the file next to it, not `UI/Shop.lua`.
        assert_eq!(
            after_rename(
                &["UI/Shop.lua", "Shop.lua"],
                "UI/Shop.lua",
                "UI/Store.lua",
                "require('Shop')\n"
            ),
            [""; 0]
        );
    }

    #[test]
    fn a_name_below_the_workspace_stays_below_it() {
        let files = &["Script/UI/Shop.lua"];
        let text = "require('UI.Shop')\n";
        assert_eq!(
            after_rename(files, "Script/UI/Shop.lua", "Script/Bag/Shop.lua", text),
            ["require('Bag.Shop')"]
        );
        assert_eq!(
            after_rename(files, "Script/UI/Shop.lua", "Other/Shop.lua", text),
            ["require('Other.Shop')"]
        );
    }
}
