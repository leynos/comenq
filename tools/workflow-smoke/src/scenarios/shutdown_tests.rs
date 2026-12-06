//! The persistent shutdown signal.

use std::time::Duration;

use super::Shutdown;

#[tokio::test]
async fn a_requested_shutdown_stays_visible() {
    let shutdown = Shutdown::default();
    shutdown.request();

    assert!(shutdown.is_requested());
    tokio::time::timeout(Duration::from_millis(10), shutdown.wait())
        .await
        .expect("a requested shutdown completes immediately")
        .expect("the shutdown wait succeeds");
}

#[tokio::test(start_paused = true)]
async fn a_waiting_phase_is_woken_by_a_later_request() {
    let shutdown = Shutdown::default();
    let requester = shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1)).await;
        requester.request();
    });

    tokio::time::timeout(Duration::from_secs(1), shutdown.wait())
        .await
        .expect("the wait is woken")
        .expect("the shutdown wait succeeds");

    assert!(shutdown.is_requested(), "the flag persists after the wait");
}
