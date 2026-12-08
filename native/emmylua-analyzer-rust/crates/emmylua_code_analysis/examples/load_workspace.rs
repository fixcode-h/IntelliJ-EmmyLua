//! 量一个工作区的冷启动：收集文件、建索引的耗时和建完后的内存。
//! 用法：cargo run --release --example load_workspace -- <工作区目录>
use std::{path::PathBuf, sync::Arc, time::Instant};

use emmylua_code_analysis::{
    EmmyLuaAnalysis, Emmyrc, WorkspaceFolder, build_workspace_folders, collect_workspace_files,
};

// 和 emmylua_ls 用同一个分配器，内存数字才可比。
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn rss_mb() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .map(|l| l.split_whitespace().nth(1).unwrap_or("0").to_string())
        })
        .and_then(|kb| kb.parse::<u64>().ok())
        .map(|kb| format!("{} MB", kb / 1024))
        .unwrap_or_else(|| "?".to_string())
}

fn main() {
    let _ = env_logger_like();
    emmylua_code_analysis::set_memory_released_hook(collect_this_thread);
    let root = PathBuf::from(std::env::args().nth(1).expect("工作区目录"));
    let emmyrc = Arc::new(Emmyrc::default());
    let mut analysis = EmmyLuaAnalysis::new();
    analysis.update_config(emmyrc.clone());
    analysis.init_std_lib(None);
    let folders = build_workspace_folders(&[WorkspaceFolder::new(root.clone(), false)], &emmyrc);

    let t = Instant::now();
    let files = collect_workspace_files(&folders, &emmyrc, None, None);
    let files: Vec<_> = files.into_iter().map(|f| f.into_tuple()).collect();
    println!(
        "collect {} files: {:.2?}  rss {}",
        files.len(),
        t.elapsed(),
        rss_mb()
    );

    let t = Instant::now();
    analysis.add_main_workspace(root);
    analysis.reload_workspace_files(files, Vec::new());
    println!("index: {:.2?}  rss {}", t.elapsed(), rss_mb());
    let t = Instant::now();
    let released = analysis.release_file_caches(&[]);
    collect_freed_memory();
    println!(
        "release caches of {} files: {:.2?}  rss {}",
        released,
        t.elapsed(),
        rss_mb()
    );
    // What is left once a workspace diagnosis has gone over every file.
    analysis.release_all_file_caches(&[]);
    collect_freed_memory();
    println!("release use sites as well: rss {}", rss_mb());
    if std::env::var_os("DIAGNOSE").is_some() {
        use rayon::prelude::*;
        let t = Instant::now();
        let ids = analysis.db.main_workspace_file_ids();
        for chunk in ids.chunks(200) {
            let problems: usize = chunk
                .par_iter()
                .map(|id| {
                    analysis
                        .diagnose_file(*id, tokio_util::sync::CancellationToken::new())
                        .map_or(0, |d| d.len())
                })
                .sum();
            std::hint::black_box(problems);
            analysis.release_file_caches(&[]);
        }
        collect_freed_memory();
        println!(
            "diagnose {} files: {:.2?}  rss {}",
            ids.len(),
            t.elapsed(),
            rss_mb()
        );
        analysis.release_all_file_caches(&[]);
        collect_freed_memory();
        println!("release everything: rss {}", rss_mb());
    }
}

fn env_logger_like() -> Option<()> {
    struct L;
    impl log::Log for L {
        fn enabled(&self, m: &log::Metadata) -> bool {
            m.level() <= log::Level::Info && m.target().starts_with("emmylua")
        }
        fn log(&self, r: &log::Record) {
            if self.enabled(r.metadata()) {
                eprintln!("[{}] {}", r.level(), r.args());
            }
        }
        fn flush(&self) {}
    }
    static LOGGER: L = L;
    log::set_logger(&LOGGER).ok()?;
    log::set_max_level(log::LevelFilter::Info);
    Some(())
}

unsafe extern "C" {
    fn mi_collect(force: bool);
}

/// 让各线程的 mimalloc 堆把已经释放的页还给系统，RSS 才反映真实占用。
fn collect_freed_memory() {
    emmylua_code_analysis::return_freed_memory();
}

fn collect_this_thread() {
    unsafe { mi_collect(true) };
}
