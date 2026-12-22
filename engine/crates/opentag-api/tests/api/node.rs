//! What the node says about itself, and the reload.

use std::sync::atomic::Ordering;

use serde_json::{json, Value};

use crate::client::{Api, ADMIN, VIEWER};
use crate::engine::api;

#[tokio::test]
async fn about_is_open_and_support_is_not() {
    let (a, _) = api();
    assert_eq!(a.get("/api/v1/about").await.expect(200)["engine"], "rust");
    a.get("/api/v1/support").await.expect(401);
    assert_eq!(a.read("/api/v1/support").await["config_revision"], "0123456789abcdef");
}

#[tokio::test]
async fn the_status_is_what_the_other_routes_say_in_one_answer() {
    let (a, _) = api();
    let status = a.read("/api/v1/status").await;
    assert_eq!(status["health"], a.get("/health").await.expect(200));
    assert_eq!(status["channels"], a.read("/channels").await);
    assert_eq!(status["config"], a.read("/api/v1/project/pending").await);
    assert_eq!((&status["config"]["pending_reload"], &status["config"]["available"]), (&json!(false), &json!(false)));
}

#[tokio::test]
async fn a_reload_knows_who_asked_for_it_and_from_where() {
    let (a, engine) = api();
    for path in ["/api/v1/reload", "/reload"] {
        let done = a.post(path).by(ADMIN).await.expect(200);
        assert_eq!((&done["restarted"], &done["who"], &done["via"]), (&json!(["X"]), &json!("boss"), &json!("api")));
        let done = a.post(path).by(ADMIN).header("X-OpenTag-Client", "ui").await.expect(200);
        assert_eq!(done["via"], "ui");
    }
    assert_eq!(engine.reloads.load(Ordering::SeqCst), 4);
}

async fn events(a: &Api, query: &str) -> (Vec<String>, Value) {
    let page = a.read(&format!("/api/v1/events{query}")).await;
    let name = |event: &Value| event["event"].as_str().unwrap().to_string();
    (page["items"].as_array().unwrap().iter().map(name).collect(), page)
}

#[tokio::test]
async fn the_events_are_the_newest_first_with_filters_and_pages() {
    let (a, _) = api();
    assert_eq!(events(&a, "").await.0, ["mqtt_disconnected", "device.offline", "device.online"]);
    let (names, page) = events(&a, "?severity=warning&limit=1").await;
    assert_eq!(names, ["mqtt_disconnected"]);
    let before = page["next_before"].as_u64().unwrap();
    assert_eq!(events(&a, &format!("?severity=warning&before={before}")).await.0, ["device.offline"]);
    assert_eq!(events(&a, "?source=device&since=2026-01-01T00:00:02Z").await.0, ["device.offline"]);
    for bad in ["limit=x", "severity=loud", "since=yesterday", "before=-1"] {
        a.get(&format!("/api/v1/events?{bad}")).by(VIEWER).await.expect(422);
    }
    a.get("/api/v1/events").await.expect(401);
}
