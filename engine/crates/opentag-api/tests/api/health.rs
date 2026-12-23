//! What a monitoring system asks without signing in.

use std::sync::atomic::Ordering;

use serde_json::json;

use crate::engine::{api, DEV};

#[tokio::test]
async fn health_and_metrics_are_open() {
    let (a, _) = api();
    assert_eq!(a.get("/health").await.expect(200)["status"], "ok");
    let metrics = a.get("/metrics").await;
    assert_eq!(metrics.header("Content-Type"), "text/plain; version=0.0.4; charset=utf-8");
    assert!(metrics.expect(200).as_str().unwrap().contains("poll_requests_total"));
}

#[tokio::test]
async fn it_is_live_at_once_and_ready_when_the_engine_is() {
    let (a, engine) = api();
    assert_eq!(a.get("/health/live").await.expect(200), json!({"status": "live"}));
    assert_eq!(a.get("/health/ready").await.expect(503), json!({"ready": false, "waiting": [DEV]}));
    engine.reloads.fetch_add(1, Ordering::SeqCst);
    assert_eq!(a.get("/health/ready").await.expect(200), json!({"ready": true, "waiting": []}));
}
