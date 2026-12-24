//! The daemon has to stop when it is asked the way service managers ask: with SIGTERM.
//!
//! This lives in its own test binary because the test signals the process it runs in,
//! and Tokio keeps its SIGTERM handler installed for the rest of that process.
#![cfg(unix)]

use std::process::Command;
use std::time::Duration;

use mimi_core::mimi_daemon::shutdown_requested;
use tokio::time::timeout;

#[tokio::test]
async fn sigterm_is_a_request_to_stop() {
    let stop = shutdown_requested();
    tokio::pin!(stop);

    // The first poll installs the handlers. Nothing was sent yet, so it stays pending.
    assert!(timeout(Duration::from_millis(100), &mut stop)
        .await
        .is_err());

    let kill = Command::new("kill")
        .args(["-TERM", &std::process::id().to_string()])
        .status()
        .expect("kill should be runnable");
    assert!(kill.success());

    timeout(Duration::from_secs(5), stop)
        .await
        .expect("SIGTERM should end the wait")
        .expect("signal handlers should install");
}
