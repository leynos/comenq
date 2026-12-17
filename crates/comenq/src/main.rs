//! CLI client for the Comenq service.
//! Parses user input and forwards it to the daemon.

use clap::Parser;
use comenq::{Args, execute};
use std::process;
use tracing_subscriber::EnvFilter;

/// Build the runtime explicitly so a failure is reported rather than a panic.
fn main() {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("failed to build the Tokio runtime: {error}");
            process::exit(1);
        }
    };
    process::exit(runtime.block_on(run_cli()).into());
}

/// Initialise logging, parse the arguments, run the client and pick the exit status.
///
/// Successful commands exit 0. `isdone` exits 1 while the request is still
/// queued, and 2 on any error; other commands exit 1 on error.
async fn run_cli() -> u8 {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    let error_exit_code = args.command.error_exit_code();
    match execute(args).await {
        Ok(outcome) => outcome.exit_code(),
        Err(error) => {
            eprintln!("{error}");
            error_exit_code
        }
    }
}
