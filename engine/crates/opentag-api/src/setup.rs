//! First-login setup (`GET`/`POST /api/v1/setup`): while the API has no token, the web UI on this machine may set
//! the admin token and the MQTT broker settings. Once a token exists the route answers `needed: false` / 409 and the
//! settings are changed through the configuration API as before.
//!
//! An anonymous caller reaches this, so it is narrow on purpose: only while no token exists (open mode already
//! answers loopback `Host` names only), only with the UI's own header and a JSON body (a web page on another origin
//! cannot send both without a CORS preflight, which the API never grants), a 16 KiB body cap, one setup at a time,
//! and no secret is ever returned or logged.

use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use opentag_core::config::audit::{Actor, AuditLog, Change};
use opentag_core::config::setup::{self, MqttSetup, SetupError, SetupRequest};
use serde_json::{json, Value};
use std::sync::Arc;

use super::{detail, host_name, Caller, St, LOOPBACK_HOSTS};

pub const PATH: &str = "/api/v1/setup";
/// The most a setup request may carry.
pub const MAX_BODY: usize = 16 * 1024;

/// May this request reach the setup? Loopback `Host`, the UI's header and a JSON content type. `Err` is the answer.
#[allow(clippy::result_large_err)]
pub(crate) fn check_headers(headers: &HeaderMap) -> Result<(), Response> {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    if !LOOPBACK_HOSTS.contains(&host_name(host).as_str()) {
        return Err(detail(StatusCode::FORBIDDEN, "the first-login setup answers requests to localhost only"));
    }
    if headers.get("x-opentag-client").and_then(|v| v.to_str().ok()) != Some("ui") {
        return Err(detail(StatusCode::FORBIDDEN, "the first-login setup is made from the web UI"));
    }
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().to_ascii_lowercase().starts_with("application/json"));
    if !json {
        return Err(detail(StatusCode::UNSUPPORTED_MEDIA_TYPE, "send the setup as application/json"));
    }
    Ok(())
}

/// `GET /api/v1/setup` (no token): whether the first-login setup is open, and the broker settings to start from.
pub(crate) async fn get_setup(State(st): St, headers: HeaderMap) -> Response {
    if !st.auth.is_open() {
        return Json(json!({"needed": false})).into_response();
    }
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    if !LOOPBACK_HOSTS.contains(&host_name(host).as_str()) {
        return detail(StatusCode::FORBIDDEN, "no API token is configured: only requests to localhost are answered");
    }
    let Some(dir) = st.config.as_ref().map(|c| c.dir().to_path_buf()) else {
        return Json(json!({"needed": false, "reason": "the API runs without a config directory"})).into_response();
    };
    match tokio::task::spawn_blocking(move || setup::current(&dir)).await {
        Ok(Ok(mqtt)) => {
            Json(json!({"needed": true, "min_token_length": setup::MIN_TOKEN_LEN, "mqtt": mqtt})).into_response()
        }
        Ok(Err(e)) => detail(StatusCode::INTERNAL_SERVER_ERROR, format!("cannot read node.yaml: {e}")),
        Err(e) => detail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn text(v: &Value, key: &str) -> Result<Option<String>, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("{key} must be text")),
    }
}

/// The request body as the setup takes it.
fn parse(body: &Value) -> Result<SetupRequest, String> {
    let token = text(body, "token")?.ok_or("the admin token is required")?;
    let mqtt = match body.get("mqtt") {
        None | Some(Value::Null) => None,
        Some(m @ Value::Object(_)) => Some(MqttSetup {
            host: text(m, "host")?,
            port: match m.get("port") {
                None | Some(Value::Null) => None,
                Some(p) => Some(p.as_i64().ok_or("port must be a whole number")?),
            },
            tls: match m.get("tls") {
                None | Some(Value::Null) => None,
                Some(t) => Some(t.as_bool().ok_or("tls must be true or false")?),
            },
            username: text(m, "username")?,
            password: text(m, "password")?,
            topic_prefix: text(m, "topic_prefix")?,
        }),
        Some(_) => return Err("mqtt must be an object".into()),
    };
    Ok(SetupRequest { token: Some(token), mqtt })
}

/// `POST /api/v1/setup`: set the admin token (and the broker settings) while none exists.
pub(crate) async fn post_setup(
    State(st): St,
    Extension(audit): Extension<Arc<AuditLog>>,
    caller: Option<Extension<Caller>>,
    bytes: Bytes,
) -> Response {
    let _one = st.setup_lock.lock().await;
    if !st.auth.is_open() {
        return detail(StatusCode::CONFLICT, "the API token is already set: the first-login setup is done");
    }
    let Some(dir) = st.config.as_ref().map(|c| c.dir().to_path_buf()) else {
        return detail(StatusCode::SERVICE_UNAVAILABLE, "the API runs without a config directory");
    };
    let body: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => return detail(StatusCode::BAD_REQUEST, format!("invalid JSON: {e}")),
    };
    let req = match parse(&body) {
        Ok(r) => r,
        Err(e) => return detail(StatusCode::BAD_REQUEST, e),
    };
    let token = req.token.clone().unwrap_or_default();
    let with_mqtt = req.mqtt.is_some();
    let done = tokio::task::spawn_blocking(move || setup::apply(&dir, &req)).await;
    let outcome = match done {
        Ok(Ok(o)) => o,
        Ok(Err(SetupError::Invalid(m))) => return detail(StatusCode::BAD_REQUEST, m),
        Ok(Err(SetupError::Io(m))) => return detail(StatusCode::INTERNAL_SERVER_ERROR, m),
        Err(e) => return detail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if !st.auth.set_first_admin(&token) {
        return detail(StatusCode::CONFLICT, "the API token is already set: the first-login setup is done");
    }
    let via = caller.map_or("ui", |Extension(c)| c.via);
    let actor = Actor { who: "setup".into(), role: "admin".into(), via: via.into() };
    let files: Vec<String> = outcome.files.iter().map(|f| f.display().to_string()).collect();
    let entry = Change {
        action: "setup.first_login".into(),
        target: "node".into(),
        files: Some(files),
        detail: Some(json!({"token_set": true, "mqtt_set": with_mqtt, "token_env": outcome.token_env})),
        ..Default::default()
    };
    if let Err(e) = audit.record(&actor, &entry) {
        tracing::warn!(error = %e, "setup_audit_failed");
    }
    tracing::info!(mqtt = with_mqtt, restart = outcome.mqtt_restart_needed, "setup_first_login");
    // the topic prefix follows a reload; the broker link itself is built at start (mqtt_restart_needed)
    let reloaded = if with_mqtt { st.view.reload_by("setup", via).await.is_ok() } else { true };
    Json(json!({
        "ok": true,
        "name": super::LEGACY_NAME,
        "role": "admin",
        "mqtt_restart_needed": outcome.mqtt_restart_needed,
        "reloaded": reloaded,
    }))
    .into_response()
}
