//! `fini-sendd`: see the library docs. Started by launchd every 60 s while a Gmail scheduled
//! send exists (D85).
//!
//! Exit codes: 0 after a run (or when the app is running), 2 on a setup or queue error.

use std::process::ExitCode;
use std::sync::Arc;

use fini_core::HumanCaller;
use fini_platform::lock::WriterLock;
use fini_sendd::{GoogleTokens, RunOutcome, StoreQueue};
use fini_store::StorePaths;

fn main() -> ExitCode {
    let Some(dirs) = fini_platform::dirs::current() else {
        eprintln!("fini-sendd: no home directory");
        return ExitCode::from(2);
    };
    let dir = dirs.support;
    // The lock check comes before anything else, so a run while the app is up exits at once
    // and never touches the store (or writes a log).
    match WriterLock::try_acquire(&dir) {
        Ok(Some(lock)) => drop(lock), // `run` takes it again and holds it for the whole run
        Ok(None) => {
            eprintln!("fini-sendd: Fini is running and sends due messages itself; exiting");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("fini-sendd: writer.lock: {e}");
            return ExitCode::from(2);
        }
    }
    if let Some(logs) = dirs.logs {
        let _ = fini_platform::log::init(&logs.join("sendd"));
    }
    let platform = fini_platform::host();
    let secrets = match platform.secret_store() {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, "no secret store");
            eprintln!("fini-sendd: secret store: {e}");
            return ExitCode::from(2);
        }
    };
    // fini-sendd exists only to carry out sends a human scheduled by pressing Send
    // (REQ-USR-11), so it holds the one human-caller capability of its process.
    let Some(human) = HumanCaller::claim() else {
        eprintln!("fini-sendd: human-caller capability already claimed");
        return ExitCode::from(2);
    };
    let provider = fini_sendd::gmail_provider(Arc::new(GoogleTokens::new(secrets.clone())));
    let paths = StorePaths { data_dir: dir.clone(), cache_dir: dirs.cache };
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("fini-sendd: runtime: {e}");
            return ExitCode::from(2);
        }
    };
    let outcome = rt.block_on(fini_sendd::run(
        &dir,
        |lock| StoreQueue::open(paths, &*secrets, lock),
        &human,
        &provider,
        &*platform,
        now_ms,
    ));
    match outcome {
        Ok(RunOutcome::AppRunning) => {
            eprintln!("fini-sendd: Fini is running and sends due messages itself; exiting");
            ExitCode::SUCCESS
        }
        Ok(RunOutcome::Later) => {
            tracing::info!("the store is being replaced: nothing sent in this run");
            ExitCode::SUCCESS
        }
        Ok(RunOutcome::Ran { sent, overdue, failed, retry, remaining }) => {
            tracing::info!(sent = sent.len(), overdue = overdue.len(), failed = failed.len(), retry = retry.len(), remaining, "fini-sendd run");
            ExitCode::SUCCESS
        }
        Err(e) => {
            tracing::error!(error = %e, "fini-sendd run failed");
            eprintln!("fini-sendd: {e}");
            ExitCode::from(2)
        }
    }
}
