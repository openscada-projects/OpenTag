//! An OPC UA client that is not ours (the async-opcua client stack) for the tests that read what the engine serves.

use std::sync::Arc;
use std::time::{Duration, Instant};

use opcua::client::{ClientBuilder, IdentityToken, Session};
use opcua::types::{MessageSecurityMode, StatusCode};
use tokio::task::JoinHandle;

/// An anonymous session without security with the server on this port; `None` when none answers there.
pub async fn connect(port: u16) -> Option<(Arc<Session>, JoinHandle<StatusCode>)> {
    let mut client = ClientBuilder::new()
        .application_name("t")
        .application_uri("urn:t")
        .product_uri("urn:t")
        .trust_server_certs(true)
        .create_sample_keypair(false)
        .session_retry_limit(0)
        .client()
        .ok()?;
    let url = format!("opc.tcp://127.0.0.1:{port}/opentag");
    let (session, event_loop) = client
        .connect_to_matching_endpoint((url.as_str(), "None", MessageSecurityMode::None), IdentityToken::Anonymous)
        .await
        .ok()?;
    let handle = event_loop.spawn();
    let connected = tokio::time::timeout(Duration::from_secs(10), session.wait_for_connection()).await;
    if connected != Ok(true) {
        handle.abort();
        return None;
    }
    Some((session, handle))
}

/// [`connect`] as soon as the server listens: the API of a node is ready a moment before its OPC UA server.
pub async fn connect_when_ready(port: u16) -> (Arc<Session>, JoinHandle<StatusCode>) {
    let t = Instant::now();
    loop {
        if let Some(connection) = connect(port).await {
            return connection;
        }
        assert!(t.elapsed() < Duration::from_secs(30), "no OPC UA server answers on port {port}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
