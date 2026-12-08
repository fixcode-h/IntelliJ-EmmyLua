//! 量编辑一个文件后的增量更新耗时。
//! 用法：cargo run --release --example edit_file -- <工作区目录> <相对路径> [次数]
use std::{path::PathBuf, sync::Arc, time::Instant};

use emmylua_code_analysis::{
    EmmyLuaAnalysis, Emmyrc, WorkspaceFolder, build_workspace_folders, collect_workspace_files,
};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().expect("工作区目录"));
    let rel = args.next().expect("相对路径");
    let times: usize = args.next().and_then(|n| n.parse().ok()).unwrap_or(5);
    let emmyrc = Arc::new(Emmyrc::default());
    let mut analysis = EmmyLuaAnalysis::new();
    analysis.update_config(emmyrc.clone());
    analysis.init_std_lib(None);
    let folders = build_workspace_folders(&[WorkspaceFolder::new(root.clone(), false)], &emmyrc);
    let files = collect_workspace_files(&folders, &emmyrc, None, None);
    let files: Vec<_> = files.into_iter().map(|f| f.into_tuple()).collect();
    analysis.add_main_workspace(root.clone());
    let t = Instant::now();
    analysis.reload_workspace_files(files, Vec::new());
    println!("index: {:.2?}", t.elapsed());

    // EDIT_DEFER=1: what the language server does (dependents refreshed once typing pauses).
    let defer = std::env::var("EDIT_DEFER").is_ok_and(|v| v == "1");
    analysis.db.set_defer_dependent_references(defer);

    let path = root.join(&rel);
    let text = std::fs::read_to_string(&path).expect("读文件");
    for i in 0..times {
        let t = Instant::now();
        // Typing near the top of the file: every later position shifts.
        let edited = match text.find('\n') {
            Some(line_end) => format!(
                "{}\nlocal zz = {}{}",
                &text[..line_end],
                "1".repeat(i + 1),
                &text[line_end..]
            ),
            None => format!("local zz{i} = 1\n{text}"),
        };
        analysis.update_file_by_path(&path, Some(edited));
        println!("update #{i}: {:.2?}", t.elapsed());
    }
    if defer {
        let t = Instant::now();
        let rebuilt = analysis.db.flush_stale_references();
        println!("flush {rebuilt} files: {:.2?}", t.elapsed());
    }
}
