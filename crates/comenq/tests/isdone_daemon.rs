//! `isdone`, the real binary against a real listener and queue.
//!
//! It checks that the two programs agree on the wire, which the stand-in socket
//! of the transport tests cannot.

use comenqd::config::Config;
use comenqd::daemon::{SharedQueue, listener::run_listener};
use std::error::Error;
use std::process::Output;
use std::sync::Arc;
use std::time::Duration;
use test_support::temp_config;
use tokio::process::Command;
use tokio::sync::watch;

async fn comenq(config: &Config, arguments: &[&str]) -> Result<Output, Box<dyn Error>> {
    let run = Command::new(env!("CARGO_BIN_EXE_comenq"))
        .arg("--socket")
        .arg(&config.socket_path)
        .args(arguments)
        .env("RUST_LOG", "off")
        .kill_on_drop(true)
        .output();
    Ok(tokio::time::timeout(Duration::from_secs(10), run).await??)
}

/// The daemon keeps a request whose post failed, so it is not finished.
#[tokio::test]
async fn a_request_whose_attempt_failed_is_still_queued() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let config = Arc::new(Config::from(temp_config(&directory).with_cooldown(0)));
    let queue = SharedQueue::open(Arc::clone(&config))?;
    let (shutdown, stopped) = watch::channel(());
    let listener = tokio::spawn(run_listener(Arc::clone(&queue), stopped));
    while !config.socket_path.exists() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let put = comenq(&config, &["put", "o/r", "1", "retry me", "--now"]).await?;
    assert!(put.status.success(), "{put:?}");

    let (entry, _) = queue.claim_next_due().await?.ok_or("nothing due")?;
    queue.record_failure(&entry, "hash", "boom").await?;
    let token = entry.claim_token.as_deref().ok_or("not claimed")?;
    queue.release_claim(&entry.id, token).await?;
    let output = comenq(&config, &["isdone", &entry.id]).await?;

    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8(output.stdout)?.starts_with("queued ("));
    shutdown.send(())?;
    listener.await??;
    Ok(())
}
