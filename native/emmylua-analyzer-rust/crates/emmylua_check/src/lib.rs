pub mod cmd_args;
mod init;
mod output;
mod terminal_display;

pub use cmd_args::*;
use output::output_result;
use rayon::prelude::*;
use std::{error::Error, sync::Arc};
use tokio_util::sync::CancellationToken;

use crate::init::setup_logger;
use emmylua_code_analysis::{CheckConfig, CheckProfile};

/// Files checked per thread before their results are reported.
const FILES_PER_THREAD: usize = 16;

pub async fn run_check(cmd_args: CmdArgs) -> Result<(), Box<dyn Error + Sync + Send>> {
    setup_logger(cmd_args.verbose);

    let cwd = std::env::current_dir()?;
    let workspaces: Vec<_> = cmd_args
        .workspace
        .into_iter()
        .map(|workspace| {
            let path = if workspace.is_absolute() {
                workspace
            } else {
                cwd.join(workspace)
            };
            // Canonicalize to resolve ".." components so the path matches
            // the workspace root registered via add_main_workspace.
            path.canonicalize().unwrap_or(path)
        })
        .collect();
    let main_path = workspaces
        .first()
        .ok_or("Failed to load workspace")?
        .clone();

    let mut analysis = match init::load_workspace(
        main_path.clone(),
        workspaces.clone(),
        cmd_args.config,
        cmd_args.ignore,
    )
    .await
    {
        Some(analysis) => analysis,
        None => {
            return Err("Failed to load workspace".into());
        }
    };

    // EMMYLUA_CHECK_RELEASE_CACHES=1: drop syntax trees, flow graphs and use sites right after
    // indexing, the way the language server does, so every check rebuilds them from the text.
    // The regression gate (tools/regression) runs both ways and expects identical output.
    if std::env::var("EMMYLUA_CHECK_RELEASE_CACHES").is_ok_and(|v| v == "1") {
        analysis.release_all_file_caches(&[]);
    }

    let db = &analysis.db;
    let need_check_files = db.main_workspace_file_ids();

    // Optional `--profile`: collect per-checker timings while running all files.
    let profile_state = if cmd_args.profile {
        let collector = Arc::new(CheckProfile::default());
        let config =
            CheckConfig::new(analysis.get_emmyrc().as_ref()).with_profile(collector.clone());
        Some((collector, Arc::new(config)))
    } else {
        None
    };
    let profile_task = profile_state.clone();

    let (sender, receiver) = tokio::sync::mpsc::channel(100);
    let analysis = Arc::new(analysis);
    let total_count = need_check_files.len();
    let task_analysis = analysis.clone();
    // The files are checked on all cores and reported in order, a batch at a time so output
    // keeps coming. Timings of single checkers are only meaningful one file at a time.
    let sender_for_task = sender.clone();
    let batch = match &profile_task {
        Some(_) => 1,
        None => rayon::current_num_threads() * FILES_PER_THREAD,
    };
    tokio::task::spawn_blocking(move || {
        for file_ids in need_check_files.chunks(batch) {
            let checked: Vec<_> = file_ids
                .par_iter()
                .map(|&file_id| {
                    let diagnostics = match &profile_task {
                        Some((_, config)) => {
                            task_analysis.diagnose_file_with_config(file_id, config.clone())
                        }
                        None => task_analysis.diagnose_file(file_id, CancellationToken::new()),
                    };
                    (file_id, diagnostics)
                })
                .collect();
            for result in checked {
                if sender_for_task.blocking_send(result).is_err() {
                    return;
                }
            }
        }
    });
    // Drop the original sender so the receiver can detect when the worker has finished.
    drop(sender);
    let db = &analysis.db;

    let exit_code = output_result(
        total_count,
        db,
        main_path,
        receiver,
        cmd_args.output_format,
        cmd_args.output,
        cmd_args.warnings_as_errors,
        cmd_args.severity,
    )
    .await;

    if let Some((collector, _)) = &profile_state {
        print_profile_summary(collector, total_count);
    }

    if exit_code != 0 {
        return Err(format!("exit code: {}", exit_code).into());
    }

    eprintln!("Check finished");
    Ok(())
}

fn print_profile_summary(profile: &CheckProfile, file_count: usize) {
    eprintln!(
        "
==== Checker profile ({} files) ====",
        file_count
    );
    eprintln!("{:<44} {:>12} {:>10}", "checker", "total", "avg/file");
    for (name, duration) in profile.snapshot() {
        let short_name = name.rsplit("::").next().unwrap_or(name);
        let total_ms = duration.as_secs_f64() * 1000.0;
        let avg_ms = total_ms / file_count.max(1) as f64;
        eprintln!("{:<44} {:>9.3}ms {:>9.3}ms", short_name, total_ms, avg_ms);
    }
    eprintln!("=====================================");
}
