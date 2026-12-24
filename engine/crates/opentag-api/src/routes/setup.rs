//! The first login: while there is no account, the web UI on the computer of the engine may make the first one, an admin, and set the
//! MQTT broker with it (`/api/v1/setup`). Once there are accounts this says `needed: false` or 409, and settings are changed as any
//! others are.
//!
//! Nobody is signed in here, so little is let through: only while there is no account, only from this computer (RFC 0005 section 3),
//! only with the header of the UI and a body that says it is JSON (a page of another site cannot send both without a CORS preflight,
//! which the API never grants), and only a small body. Of two at once the second is told that there is an account.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::get;
use axum::{Extension, Router};
use serde_json::{json, Value};

use opentag_core::accounts::{password, Note, Refused};
use opentag_core::config::setup::{current, first_login, FirstLogin, MqttSetup, SetupError};

use super::login::signed_in;
use crate::answer::{self, Answer, Problem};
use crate::auth::{record_in, Client};
use crate::fields::{required, Fields};
use crate::guard::is_the_ui;
use crate::state::{App, AppState};
use crate::work::{blocking, hashing};

pub(crate) const PATH: &str = "/api/v1/setup";

pub(crate) fn routes() -> Router<App> {
    Router::new().route("/api/v1/setup", get(state).post(make_the_first_account))
}

/// May a first login come from this client, with these headers? The guard asks before it reads the body.
pub(crate) fn may_begin(app: &AppState, client: Client, headers: &HeaderMap) -> Result<(), Problem> {
    if app.auth.has_accounts() {
        app.auth.can_sign_in()?;
        return Err(Refused::NotTheFirst.into());
    }
    is_from_here(client, headers)?;
    if !app.auth.offers_first_login() {
        return Err(Refused::CommandLineOnly.into());
    }
    if !is_the_ui(headers) {
        let text = "the first account is made in the web UI";
        return Err(Problem::because(StatusCode::FORBIDDEN, "origin", text));
    }
    let content = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    if !content.trim().to_ascii_lowercase().starts_with("application/json") {
        return Err(Problem::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "send the setup as application/json"));
    }
    Ok(())
}

fn is_from_here(client: Client, headers: &HeaderMap) -> Result<(), Problem> {
    if client.address.is_this_computer(headers) {
        return Ok(());
    }
    let text =
        "the first account is made on the computer of the engine: open the web UI there as http://localhost, or run \
                `opentag-engine user add <name> --role admin`";
    Err(Problem::because(StatusCode::FORBIDDEN, "no_accounts", text))
}

/// Is a first login needed, and what are the settings of the broker now?
async fn state(State(app): State<App>, Extension(client): Extension<Client>, headers: HeaderMap) -> Answer {
    if app.auth.has_accounts() {
        return answer::json(json!({"needed": false}));
    }
    is_from_here(client, &headers)?;
    if !app.auth.offers_first_login() {
        return answer::json(json!({"needed": false, "reason": Refused::CommandLineOnly.to_string()}));
    }
    if !app.has_config() {
        return answer::json(json!({"needed": false, "reason": "the API runs without a config directory"}));
    }
    let mqtt = blocking("the read of node.yaml", move || Ok::<_, Problem>(current(app.reader()?.dir()))).await??;
    let mqtt =
        mqtt.map_err(|why| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, format!("cannot read node.yaml: {why}")))?;
    answer::json(json!({"needed": true, "min_password_length": password::MIN_LEN, "mqtt": mqtt}))
}

/// `{name, password, mqtt}`: makes the account, sets the broker if the body has one, and signs in.
async fn make_the_first_account(State(app): State<App>, Extension(client): Extension<Client>, body: Bytes) -> Answer {
    let asked = asked(&body)?;
    let with_mqtt = asked.mqtt.is_some();
    let made = {
        let app = app.clone();
        hashing("the setup", move || {
            let record = record_in(&app.audit);
            let done = first_login(app.reader()?.dir(), app.auth.accounts(), &asked, client.via, &record)?;
            done.notes.iter().for_each(Note::log);
            app.auth.have_changed(&[]);
            let session = app.auth.sign_in_first(&done.account, &client, &app.audit)?;
            Ok::<_, Problem>((session, done))
        })
    };
    let (session, done) = made.await??;
    tracing::info!(who = %done.account.name, mqtt = with_mqtt, restart = done.mqtt_restart_needed, "setup_first_login");
    // the prefix of the topics follows a reload; the link to the broker is made at the start (`mqtt_restart_needed`)
    let reloaded = !with_mqtt || app.view.reload_by(&done.account.name, client.via).await.is_ok();
    let mut answer = signed_in(&session, &done.account);
    answer["mqtt_restart_needed"] = json!(done.mqtt_restart_needed);
    answer["reloaded"] = json!(reloaded);
    answer::json(answer)
}

impl From<SetupError> for Problem {
    fn from(failure: SetupError) -> Self {
        match failure {
            SetupError::Invalid(why) => bad(why),
            SetupError::Io(why) => Self::new(StatusCode::INTERNAL_SERVER_ERROR, why),
            SetupError::Refused(why) => why.into(),
        }
    }
}

fn bad(text: impl Into<String>) -> Problem {
    Problem::new(StatusCode::BAD_REQUEST, text)
}

/// The body as the setup takes it: `{"name", "password", "mqtt"?: {"host"?, "port"?, "tls"?, "username"?, "password"?,
/// "topic_prefix"?}}`.
fn asked(body: &[u8]) -> Result<FirstLogin, Problem> {
    let mut fields = Fields::of(body)?;
    let (name, password) = (fields.text("name")?, fields.text("password")?);
    let mqtt = fields.take("mqtt", "an object", |mqtt| mqtt.is_object().then(|| mqtt.clone()))?;
    fields.end()?;
    Ok(FirstLogin {
        name: required("name", name)?,
        password: required("password", password)?,
        mqtt: mqtt.as_ref().map(broker).transpose().map_err(bad)?,
    })
}

fn broker(mqtt: &Value) -> Result<MqttSetup, String> {
    let string = |name: &str| field(mqtt, name, &format!("{name} must be text"), |v| v.as_str().map(str::to_string));
    Ok(MqttSetup {
        host: string("host")?,
        port: field(mqtt, "port", "port must be a whole number", Value::as_i64)?,
        tls: field(mqtt, "tls", "tls must be true or false", Value::as_bool)?,
        username: string("username")?,
        password: string("password")?,
        topic_prefix: string("topic_prefix")?,
    })
}

/// A field that may be left out or `null`; `Err` when `parse` does not take its value.
fn field<T>(of: &Value, name: &str, wrong: &str, parse: impl Fn(&Value) -> Option<T>) -> Result<Option<T>, String> {
    match &of[name] {
        Value::Null => Ok(None),
        value => parse(value).map(Some).ok_or_else(|| wrong.to_string()),
    }
}
