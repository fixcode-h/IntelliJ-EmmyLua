//! IntelliJ-EmmyLua: the performance numbers the regression gate (tools/regression) compares
//! with its baseline, printed as one line of JSON on stdout.
//!
//! Loads a workspace the way emmylua_ls does (its `.emmyrc.json`, library folders, parallel
//! reload), then measures:
//!   - `load_ms`: collecting the files and building the index;
//!   - `idle_mb`: resident memory once everything that can be rebuilt is released (what the
//!     server holds between requests when whole-workspace diagnosis is off);
//!   - `edit_ms`: median incremental update after typing near the top of `--edit <file>`,
//!     with dependents deferred like the language server does;
//!   - with `--diagnose`: `diagnose_ms` (every workspace file, all cores, releasing as the
//!     server does) and `peak_mb` (resident memory at the end of it, before the final release);
//!   - `calibrate_ms`: a fixed amount of work that shares no code with emmylua, to tell a slow
//!     machine from slow code. CI machines differ by almost a factor of two.
//!
//! Usage: cargo run --release -p emmylua_code_analysis --example regression_bench --
//!        <workspace> [--edit <relative path>] [--edits 20] [--diagnose]
use std::{path::PathBuf, sync::Arc, time::Instant};

use emmylua_code_analysis::{
    EmmyLuaAnalysis, WorkspaceFolder, build_workspace_folders, collect_workspace_files,
    crash_context, load_configs,
};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn rss_mb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|kb| kb.parse::<u64>().ok())
        })
        .map(|kb| kb / 1024)
        .unwrap_or(0)
}

unsafe extern "C" {
    fn mi_collect(force: bool);
}

fn collect_this_thread() {
    unsafe { mi_collect(true) };
}

/// What analysis mostly does, without any of its code: many small allocations, string
/// hashing, lookups all over a table larger than the caches, sorting, on every core.
/// Changing this changes what the baseline means: measure the baseline again.
fn calibrate() -> u128 {
    use rayon::prelude::*;
    use std::collections::HashMap;
    const PARTS: u64 = 32;
    const ENTRIES: u64 = 40_000;
    let round = || {
        let t = Instant::now();
        let total: u64 = (0..PARTS)
            .into_par_iter()
            .map(|part| {
                // xorshift: the same numbers on every machine.
                let mut state = part * 0x9E37_79B9 + 88_172_645_463_325_252;
                let mut next = || {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    state
                };
                let mut table: HashMap<String, Vec<u64>> = HashMap::new();
                for i in 0..ENTRIES {
                    let name = format!("name_{}", next() % ENTRIES);
                    table.entry(name).or_default().push(i);
                }
                let mut hits = 0;
                for _ in 0..ENTRIES * 2 {
                    let name = format!("name_{}", next() % ENTRIES);
                    hits += table.get(&name).map_or(0, |uses| uses.len() as u64);
                }
                let mut names: Vec<(&String, &Vec<u64>)> = table.iter().collect();
                names.sort();
                hits + names.len() as u64
            })
            .sum();
        std::hint::black_box(total);
        t.elapsed().as_millis()
    };
    (0..5).map(|_| round()).min().unwrap_or(0)
}

fn main() {
    // The same stacks as in emmylua_ls, so that the same amount of analysis is measured.
    crash_context::set_up_analysis_threads();
    std::thread::Builder::new()
        .stack_size(crash_context::THREAD_STACK_SIZE)
        .spawn(run)
        .expect("start the thread")
        .join()
        .expect("the benchmark panicked");
}

fn run() {
    let mut root = None;
    let mut edit = None;
    let mut edits = 20usize;
    let mut diagnose = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--edit" => edit = args.next(),
            "--edits" => edits = args.next().and_then(|n| n.parse().ok()).unwrap_or(edits),
            "--diagnose" => diagnose = true,
            _ => root = Some(PathBuf::from(arg)),
        }
    }
    let root = root.expect("usage: regression_bench <workspace> [--edit <file>] [--diagnose]");
    let root = root.canonicalize().unwrap_or(root);
    // First, so that its memory is reused and does not show up in the numbers below.
    let calibrate_ms = calibrate();
    emmylua_code_analysis::set_memory_released_hook(collect_this_thread);

    let configs = [root.join(".luarc.json"), root.join(".emmyrc.json")]
        .into_iter()
        .filter(|p| p.exists())
        .collect();
    let mut emmyrc = load_configs(configs, None);
    emmyrc.pre_process_emmyrc(&root);
    let emmyrc = Arc::new(emmyrc);
    let mut analysis = EmmyLuaAnalysis::new();
    analysis.update_config(emmyrc.clone());
    analysis.init_std_lib(None);

    let t = Instant::now();
    let folders = build_workspace_folders(&[WorkspaceFolder::new(root.clone(), false)], &emmyrc);
    for folder in &folders {
        if folder.is_library {
            analysis.add_library_workspace(folder);
        } else {
            analysis.add_main_workspace(folder.root.clone());
        }
    }
    let files: Vec<_> = collect_workspace_files(&folders, &emmyrc, None, None)
        .into_iter()
        .map(|f| f.into_tuple())
        .collect();
    let file_count = files.len();
    analysis.reload_workspace_files(files, Vec::new());
    let load_ms = t.elapsed().as_millis();

    analysis.release_all_file_caches(&[]);
    let idle_mb = rss_mb();

    let mut edit_ms = None;
    if let Some(rel) = edit {
        analysis.db.set_defer_dependent_references(true);
        let path = root.join(&rel);
        let text = std::fs::read_to_string(&path).expect("read the file to edit");
        let line_end = text.find('\n').unwrap_or(0);
        let mut samples = Vec::with_capacity(edits);
        for i in 0..edits {
            let edited = format!(
                "{}\nlocal zz = {}{}",
                &text[..line_end],
                "1".repeat(i + 1),
                &text[line_end..]
            );
            let t = Instant::now();
            analysis.update_file_by_path(&path, Some(edited));
            samples.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        analysis.update_file_by_path(&path, Some(text));
        analysis.db.flush_stale_references();
        analysis.db.set_defer_dependent_references(false);
        samples.sort_by(|a, b| a.total_cmp(b));
        edit_ms = samples.get(samples.len() / 2).copied();
    }

    let mut diagnose_ms = None;
    let mut peak_mb = None;
    if diagnose {
        use rayon::prelude::*;
        let t = Instant::now();
        let ids = analysis.db.main_workspace_file_ids();
        let mut peak = 0;
        // Same rhythm as emmylua_ls: release every 2000 files (RELEASE_EVERY).
        for chunk in ids.chunks(2000) {
            let problems: usize = chunk
                .par_iter()
                .map(|id| {
                    analysis
                        .diagnose_file(*id, tokio_util::sync::CancellationToken::new())
                        .map_or(0, |d| d.len())
                })
                .sum();
            std::hint::black_box(problems);
            peak = peak.max(rss_mb());
            analysis.release_file_caches(&[]);
        }
        diagnose_ms = Some(t.elapsed().as_millis());
        peak_mb = Some(peak);
        analysis.release_all_file_caches(&[]);
    }

    let mut fields = vec![
        format!("\"files\":{file_count}"),
        format!("\"calibrate_ms\":{calibrate_ms}"),
        format!("\"load_ms\":{load_ms}"),
        format!("\"idle_mb\":{idle_mb}"),
    ];
    if let Some(v) = edit_ms {
        fields.push(format!("\"edit_ms\":{v:.2}"));
    }
    if let Some(v) = diagnose_ms {
        fields.push(format!("\"diagnose_ms\":{v}"));
    }
    if let Some(v) = peak_mb {
        fields.push(format!("\"peak_mb\":{v}"));
    }
    println!("{{{}}}", fields.join(","));
}
