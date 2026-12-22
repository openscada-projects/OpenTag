//! What a build **without** the `writes` feature does with the write routes (RFC 0002): they do not exist, and an
//! `operator` token is read-only exactly as a `viewer` is. (With the feature, `opentag-engine/tests/writes_e2e.rs`
//! drives the real routes.)
#![cfg(not(feature = "writes"))]

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use opentag_api::{router, Auth, EngineView, ReadOnceError, Role, TokenSpec};
use serde_json::{json, Value};
use tower::ServiceExt;

struct Stub;

#[async_trait]
impl EngineView for Stub {
    fn health(&self) -> Value {
        json!({"status": "ok"})
    }
    fn channels_summary(&self) -> Value {
        json!([])
    }
    fn device_detail(&self, _: &str) -> Option<Value> {
        None
    }
    fn device_values(&self, _: &str) -> Option<Value> {
        None
    }
    async fn read_once(&self, _: &str) -> Result<Value, ReadOnceError> {
        Err(ReadOnceError::UnknownDevice)
    }
    async fn reload(&self) -> Result<Value, String> {
        Ok(json!({}))
    }
    fn metrics(&self) -> String {
        String::new()
    }
    fn readiness(&self) -> Value {
        json!({"ready": true})
    }
    fn about(&self) -> Value {
        json!({})
    }
    fn support(&self) -> Value {
        json!({})
    }
}

fn app() -> axum::Router {
    let specs = [
        TokenSpec { name: "olga".into(), role: Role::Operator, token_env: "OLGA".into() },
        TokenSpec { name: "ada".into(), role: Role::Admin, token_env: "ADA".into() },
    ];
    let env = |k: &str| Some(format!("secret-{k}"));
    router(std::sync::Arc::new(Stub), Auth::new(None, &specs, env).unwrap())
}

async fn status(method: &str, path: &str, token: &str) -> StatusCode {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer secret-{token}"))
        .body(Body::empty())
        .unwrap();
    app().oneshot(req).await.unwrap().status()
}

#[tokio::test]
async fn without_the_feature_there_is_no_write_route_and_an_operator_is_read_only() {
    for path in
        ["/api/v1/writes/request", "/api/v1/writes/off", "/api/v1/writes/maintenance", "/api/v1/writes/w_1/approve"]
    {
        assert_eq!(status("POST", path, "OLGA").await, StatusCode::FORBIDDEN, "operator {path}: read-only, as before");
        assert_eq!(status("POST", path, "ADA").await, StatusCode::NOT_FOUND, "admin {path}: no such route");
    }
    for path in ["/api/v1/writes", "/api/v1/writes/status", "/api/v1/writes/w_1"] {
        assert_eq!(status("GET", path, "OLGA").await, StatusCode::NOT_FOUND, "{path}");
    }
}
