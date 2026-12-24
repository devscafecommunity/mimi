//! Checks of the real Zenoh session (`zenoh-bus` feature).
//!
//! The test that publishes is ignored by default: it needs a router on
//! `tcp/127.0.0.1:7447`. Run with:
//!
//! ```bash
//! docker run --rm -d --name mimi-zenoh-test -p 7447:7447 eclipse/zenoh:latest
//! cargo test -p mimi-core --features zenoh-bus --test zenoh_router_live -- --ignored
//! docker stop mimi-zenoh-test
//! ```

#![cfg(feature = "zenoh-bus")]

use mimi_core::state_machine::MimiState;
use mimi_core::{ZenohBusAdapter, ZenohConfig};

/// Client mode only opens once the handshake with a router has completed.
fn client_of(endpoint: &str) -> ZenohConfig {
    ZenohConfig {
        mode: "client".to_string(),
        connect: vec![endpoint.to_string()],
        listen: vec![],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
#[ignore = "needs a Zenoh router on tcp/127.0.0.1:7447"]
async fn client_session_publishes_through_a_router() {
    let adapter = ZenohBusAdapter::with_config(client_of("tcp/127.0.0.1:7447"))
        .await
        .expect("session with the router");

    adapter
        .publish_state_change(MimiState::Idle, MimiState::Listening, chrono::Utc::now())
        .await
        .expect("state change published");
    adapter
        .publish_task_timeout("task-live", Some("container-live"))
        .await
        .expect("task timeout published");

    adapter.close().await.expect("session closed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn client_session_fails_without_a_router() {
    // Port 1 is never a Zenoh router.
    let result = ZenohBusAdapter::with_config(client_of("tcp/127.0.0.1:1")).await;

    assert!(
        result.is_err(),
        "client mode must not open without a router"
    );
}
