#[cfg(test)]
mod tests {
    use crate::{
        context::ClientId,
        handlers::{
            code_lens::{build_code_lens, resolve_code_lens},
            test_lib::ProviderVirtualWorkspace,
        },
    };

    #[test]
    fn a_lens_counts_the_uses_and_not_the_definitions() {
        let mut ws = ProviderVirtualWorkspace::new();
        let file_id = ws.def_file(
            "bag.lua",
            concat!(
                "---@class Bag\n",
                "---@field Open fun(self: Bag)\n",
                "local M = {}\n",
                "function M:Open() end\n",
                "function M:Unused() end\n",
                "local function helper() end\n",
                "local function unused() end\n",
                "helper()\n",
                "function M:Reopen() self:Open() helper() end\n",
                "return M\n",
            ),
        );
        // The receiver is only known by its type.
        ws.def_file(
            "use.lua",
            "---@param bag Bag\nlocal function run(bag) bag:Open() bag:Reopen() end\n",
        );
        let db = &ws.analysis.db;
        let model = ws.analysis.semantic_model(file_id);
        let lenses = build_code_lens(&model, &db.document(file_id).unwrap()).unwrap();
        let shown: Vec<(u32, String)> = lenses
            .into_iter()
            .map(|lens| resolve_code_lens(db, lens, ClientId::Intellij).unwrap())
            .map(|lens| (lens.range.start.line, lens.command.unwrap().title))
            .collect();
        let expected = [
            (3, "2 usages"),
            (4, "0 usages"),
            (5, "2 usages"),
            (6, "0 usages"),
            (8, "1 usage"),
        ];
        assert_eq!(
            shown,
            expected.map(|(line, title)| (line, title.to_string()))
        );
    }
}
