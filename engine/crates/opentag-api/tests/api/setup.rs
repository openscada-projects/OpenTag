//! The first login: who may make it, what it writes, and that it is made once.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use opentag_api::{router, ApiOptions, Auth};
use serde_json::{json, Value};

use crate::client::{empty_project, Api, Ask, Dir};
use crate::engine::Engine;

const SETUP: &str = "/api/v1/setup";
const TOKEN: &str = "a-long-enough-token";

/// The request the web UI makes.
fn login(a: &Api, body: Value) -> Ask {
    a.post(SETUP).header("X-OpenTag-Client", "ui").header("Content-Type", "application/json").json(body)
}

/// `api.audit_log: ""`.
#[tokio::test]
async fn a_node_without_an_audit_log_has_a_first_login_and_an_empty_log() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let options = ApiOptions { config_dir: Some(d.to_path_buf()), ..Default::default() };
    let a = Api(router(Arc::new(Engine::default()), Auth::default(), options));
    login(&a, json!({"token": TOKEN})).await.expect(200);
    assert_eq!(a.get("/api/v1/audit").by(TOKEN).await.expect(200)["entries"], json!([]));
    assert!(!d.join("audit.jsonl").exists());
}

#[tokio::test]
async fn the_first_login_sets_the_token_once_and_the_token_works_at_once() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let engine = Arc::new(Engine::default());
    let a = Api::with(engine.clone(), Auth::default(), &d);
    let mqtt = json!({"host": "broker.example", "port": 8883, "tls": true, "username": "u", "password": "pw"});
    let good = json!({"token": TOKEN, "mqtt": mqtt});

    // it says that it is needed, with the settings of the broker as they are
    let state = a.get(SETUP).await.expect(200);
    assert_eq!((&state["needed"], &state["mqtt"]["host"]), (&json!(true), &json!("localhost")));

    // refused: another host name, not from the UI, not JSON, a short token, a port that is none
    login(&a, good.clone()).host("evil.example").await.expect(403);
    a.post(SETUP).json(good.clone()).await.expect(403);
    let as_text = a.post(SETUP).header("X-OpenTag-Client", "ui").header("Content-Type", "text/plain");
    as_text.body(good.to_string()).await.expect(415);
    login(&a, json!({"token": "short"})).await.expect(400);
    login(&a, json!({"token": TOKEN, "mqtt": {"port": 0}})).await.expect(400);
    assert!(!d.join("opentag.ui.env").exists());
    assert_eq!(a.get("/api/v1/auth-info").await.expect(200)["open"], true);

    let done = login(&a, good.clone()).await.expect(200);
    assert_eq!((&done["mqtt_restart_needed"], &done["role"]), (&json!(true), &json!("admin")));
    assert_eq!(a.get("/api/v1/auth-info").await.expect(200)["open"], false);
    let me = a.get("/api/v1/whoami").by(TOKEN).await.expect(200);
    assert_eq!((&me["role"], &me["config_writable"]), (&json!("admin"), &json!(true)));
    a.get("/api/v1/whoami").by("wrong").await.expect(401);
    // the secrets are in a file of their own, the settings of the broker in node.yaml
    let secrets = d.text("opentag.ui.env");
    assert!(secrets.contains(&format!("OPENTAG_API_TOKEN={TOKEN}")), "{secrets}");
    assert!(secrets.contains("OPENTAG_MQTT_PASSWORD=pw"), "{secrets}");
    let node = d.text("node.yaml");
    assert!(node.contains("broker.example") && !node.contains("pw\n") && !node.contains(TOKEN), "{node}");
    assert_eq!(engine.reloads.load(Ordering::SeqCst), 1);
    assert_eq!(d.actions(), ["setup.first_login"]);
    assert!(!d.text("audit.jsonl").contains(TOKEN));

    // from now on nobody sets another, not even the admin
    assert_eq!(a.get(SETUP).await.expect(200), json!({"needed": false}));
    login(&a, good.clone()).await.expect(401);
    login(&a, good).by(TOKEN).await.expect(409);
}

#[tokio::test]
async fn it_takes_no_large_body_and_answers_this_machine_only() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let a = Api::with(Arc::new(Engine::default()), Auth::default(), &d);
    login(&a, json!({"token": "x".repeat(20_000)})).await.expect(413);
    a.get(SETUP).host("192.0.2.1:8080").await.expect(403);
    // without a configuration there is nothing to write
    let bare = Api::bare(Arc::new(Engine::default()), Auth::default());
    assert_eq!(bare.get(SETUP).await.expect(200)["needed"], false);
}
