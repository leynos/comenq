//! CLI client for the Comenq service.
//! Parses user input and forwards it to the daemon.

use clap::Parser;
use comenq::{Args, execute};
use std::process;
use tracing_subscriber::EnvFilter;

/// Parse the arguments, then build the runtime explicitly.
///
/// Parsing comes first so that a runtime failure exits with the command's own
/// error status: for `isdone`, 1 would mean "still queued".
fn main() {
    let args = Args::parse();
    let error_exit_code = args.command.error_exit_code();
    // Tokio panics, rather than returning an error, for some bad settings
    // (`TOKIO_WORKER_THREADS=0`); a panic would exit with neither status.
    let built = std::panic::catch_unwind(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
    });
    let runtime = match built {
        Ok(Ok(runtime)) => runtime,
        Ok(Err(error)) => {
            eprintln!("failed to build the Tokio runtime: {error}");
            process::exit(error_exit_code.into());
        }
        // The panic hook has already reported the reason.
        Err(_) => process::exit(error_exit_code.into()),
    };
    process::exit(runtime.block_on(run_cli(args, error_exit_code)).into());
}

/// Initialise logging, run the client and pick the exit status.
///
/// Successful commands exit 0. `isdone` exits 1 while the request is still
/// queued, and 2 on any error; other commands exit 1 on error.
async fn run_cli(args: Args, error_exit_code: u8) -> u8 {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    match execute(args).await {
        Ok(outcome) => outcome.exit_code(),
        Err(error) => {
            eprintln!("{error}");
            error_exit_code
        }
    }
}
