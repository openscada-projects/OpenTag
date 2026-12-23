//! The first login: while the API has no token, the web UI on this machine may set the one of the admin, and the MQTT
//! broker with it (`/api/v1/setup`). Once there is a token this says `needed: false` or 409, and settings are changed as
//! any others are.
//!
//! Nobody has a token here, so little is let through: only while there is none, only to a loopback host name, only
//! with the header of the UI and a body that says it is JSON (a page of another site cannot send both without a CORS
//! preflight, which the API never grants), only 16 KiB, and one at a time. No secret is answered or logged.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

use opentag_core::config::audit::Change;
use opentag_core::config::setup::{apply, current, MqttSetup, SetupError, SetupRequest, MIN_TOKEN_LEN};

use crate::answer::{self, Answer, Problem};
use crate::auth::{is_for_this_machine, DEFAULT_TOKEN};
use crate::extract::Caller;
use crate::guard::is_the_ui;
use crate::state::App;
use crate::work::blocking;

pub(crate) const PATH: &str = "/api/v1/setup";
pub(crate) const BODY_MAX: usize = 16 * 1024;

pub(crate) fn routes() -> Router<App> {
    Router::new().route("/api/v1/setup", get(state).post(first_login))
}

/// May a first login come from where these headers come from? The guard asks before it reads the body.
pub(crate) fn check_headers(headers: &HeaderMap) -> Result<(), Problem> {
    if !is_for_this_machine(headers) {
        return Err(forbidden("the first-login setup answers requests to localhost only"));
    }
    if !is_the_ui(headers) {
        return Err(forbidden("the first-login setup is made from the web UI"));
    }
    let content = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    if !content.trim().to_ascii_lowercase().starts_with("application/json") {
        return Err(Problem::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "send the setup as application/json"));
    }
    Ok(())
}

fn forbidden(text: &str) -> Problem {
    Problem::new(StatusCode::FORBIDDEN, text)
}

/// Is a first login needed, and what are the settings of the broker now?
async fn state(State(app): State<App>, headers: HeaderMap) -> Answer {
    if !app.auth.is_open() {
        return answer::json(json!({"needed": false}));
    }
    if !is_for_this_machine(&headers) {
        return Err(forbidden("no API token is configured: only requests to localhost are answered"));
    }
    if !app.has_config() {
        return answer::json(json!({"needed": false, "reason": "the API runs without a config directory"}));
    }
    let mqtt = blocking("the read of node.yaml", move || Ok::<_, Problem>(current(app.reader()?.dir()))).await??;
    let mqtt =
        mqtt.map_err(|why| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, format!("cannot read node.yaml: {why}")))?;
    answer::json(json!({"needed": true, "min_token_length": MIN_TOKEN_LEN, "mqtt": mqtt}))
}

fn bad(text: impl Into<String>) -> Problem {
    Problem::new(StatusCode::BAD_REQUEST, text)
}

fn too_late() -> Problem {
    Problem::new(StatusCode::CONFLICT, "the API token is already set: the first-login setup is done")
}

/// Set the token of the admin, and the broker if the body has one.
async fn first_login(State(app): State<App>, caller: Caller, body: Bytes) -> Answer {
    let _one_at_a_time = app.setup_lock.lock().await;
    if !app.auth.is_open() {
        return Err(too_late());
    }
    if !app.has_config() {
        return Err(Problem::new(StatusCode::SERVICE_UNAVAILABLE, "the API runs without a config directory"));
    }
    let body: Value = serde_json::from_slice(&body).map_err(|e| bad(format!("invalid JSON: {e}")))?;
    let asked = asked(&body).map_err(bad)?;
    let (token, with_mqtt) = (asked.token.clone().unwrap_or_default(), asked.mqtt.is_some());
    let done = {
        let app = app.clone();
        blocking("the setup", move || Ok::<_, Problem>(apply(app.reader()?.dir(), &asked))).await??
    };
    let done = done.map_err(|failure| match failure {
        SetupError::Invalid(why) => bad(why),
        SetupError::Io(why) => Problem::new(StatusCode::INTERNAL_SERVER_ERROR, why),
        SetupError::Refused(why) => Problem::new(StatusCode::CONFLICT, why.to_string()),
    })?;
    if !app.auth.set_first_admin(&token) {
        return Err(too_late());
    }
    let change = Change {
        action: "setup.first_login".into(),
        target: "node".into(),
        files: Some(done.files.iter().map(|file| file.display().to_string()).collect()),
        detail: Some(json!({"token_set": true, "mqtt_set": with_mqtt, "token_env": done.token_env})),
        ..Default::default()
    };
    if let Err(e) = app.audit.record(&caller.clone().actor(), &change) {
        tracing::warn!(error = %e, "setup_audit_failed");
    }
    tracing::info!(mqtt = with_mqtt, restart = done.mqtt_restart_needed, "setup_first_login");
    // the prefix of the topics follows a reload; the link to the broker is made at the start (`mqtt_restart_needed`)
    let reloaded = !with_mqtt || app.view.reload_by(&caller.name, caller.via).await.is_ok();
    answer::json(json!({
        "ok": true,
        "name": DEFAULT_TOKEN,
        "role": "admin",
        "mqtt_restart_needed": done.mqtt_restart_needed,
        "reloaded": reloaded,
    }))
}

/// The body as the setup takes it: `{"token", "mqtt"?: {"host"?, "port"?, "tls"?, "username"?, "password"?,
/// "topic_prefix"?}}`.
fn asked(body: &Value) -> Result<SetupRequest, String> {
    let token = field(body, "token", "token must be text", text)?.ok_or("the admin token is required")?;
    let object = |mqtt: &Value| mqtt.is_object().then(|| mqtt.clone());
    let mqtt = field(body, "mqtt", "mqtt must be an object", object)?;
    let mqtt = mqtt.map(|mqtt| {
        let string = |name: &str| field(&mqtt, name, &format!("{name} must be text"), text);
        Ok::<_, String>(MqttSetup {
            host: string("host")?,
            port: field(&mqtt, "port", "port must be a whole number", Value::as_i64)?,
            tls: field(&mqtt, "tls", "tls must be true or false", Value::as_bool)?,
            username: string("username")?,
            password: string("password")?,
            topic_prefix: string("topic_prefix")?,
        })
    });
    Ok(SetupRequest { token: Some(token), mqtt: mqtt.transpose()? })
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

/// A field that may be left out or `null`; `Err` when `parse` does not take its value.
fn field<T>(of: &Value, name: &str, wrong: &str, parse: impl Fn(&Value) -> Option<T>) -> Result<Option<T>, String> {
    match &of[name] {
        Value::Null => Ok(None),
        value => parse(value).map(Some).ok_or_else(|| wrong.to_string()),
    }
}
