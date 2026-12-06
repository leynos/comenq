//! Entry point for the opt-in live workflow smoke harness.
//!
//! The harness dispatches repository-owned GitHub Actions workflows, follows
//! the run it created, verifies the requested and assigned runners, and checks
//! that a non-publishing rehearsal left no comments, releases, or artefacts
//! behind. It refuses to run without `COMENQ_SMOKE_LIVE=1` and an explicit
//! `--repo owner/name`, so it can never join an ordinary test run.

mod config;
mod github;
mod release_baseline;
mod report;
mod run;
mod runners;
mod scenarios;

use std::process::ExitCode;

fn main() -> ExitCode {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            report::write_line(&format!(
                "workflow-smoke: could not start the runtime: {error}"
            ));
            return ExitCode::from(report::ExitStatus::Config.code());
        }
    };
    runtime.block_on(run())
}

async fn run() -> ExitCode {
    let config = match config::Config::load() {
        Ok(config) => config,
        Err(error) => {
            report::write_line(&format!("workflow-smoke: {error}"));
            return ExitCode::from(report::ExitStatus::Config.code());
        }
    };
    scenarios::run(&config).await.into()
}
