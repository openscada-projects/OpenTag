//! docs/spec/alarms.md section 8 over HTTP: the active list, the history, acknowledgement (roles, audit, refusals) and
//! the definitions of a project v2.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use tower::ServiceExt;

use opentag_alarms::{Now, Service};
use opentag_api::{router_with_audit, Auth, EngineView, ReadOnceError, Role, TokenSpec};
use opentag_core::config::load_config;
use opentag_core::value::{TagValue, Value as Tv};

const DEVICE: &str = "Plant A/PLC1";

struct View(Option<Arc<Service>>);

#[async_trait]
impl EngineView for View {
    fn health(&self) -> Value {
        json!({})
    }
    fn channels_summary(&self) -> Value {
        json!({})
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
        json!({})
    }
    fn about(&self) -> Value {
        json!({})
    }
    fn support(&self) -> Value {
        json!({})
    }
    fn alarms(&self) -> Result<Arc<Service>, String> {
        self.0.clone().ok_or_else(|| "the alarm file cannot be opened: no space".into())
    }
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("opentag-api-alarms-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn project() -> Value {
    json!({"version": 2, "revision": 1, "channels": [{"name": "Plant A", "devices": [
    {"id": DEVICE, "channel": "Plant A", "name": "PLC1", "driver": "simulator", "host": "192.0.2.1", "port": 1,
     "tags": [{"name": "LEVEL", "address": "1", "dtype": "float32"}, {"name": "TRIP", "address": "2", "dtype": "bool"}]}]}],
    "derived": [{"id": "twice", "path": "Derived/Calc/TWICE", "dtype": "float64", "inputs": {"a": "Plant A/PLC1/LEVEL"},
                 "expression": "a * 2"}],
    "alarms": [
        {"id": "level", "tag": "Plant A/PLC1/LEVEL", "type": "limit", "limits": {"hi": {"value": 80}}},
        {"id": "trip", "tag": "Plant A/PLC1/TRIP", "type": "digital", "severity": 900},
    ]})
}

fn app(d: &Path, service: Option<Arc<Service>>, audit: PathBuf) -> Router {
    let spec = |name: &str, role, env: &str| TokenSpec { name: name.into(), role, token_env: env.into() };
    let auth = Auth::new(
        None,
        &[spec("boss", Role::Admin, "A"), spec("shift", Role::Operator, "O"), spec("wall", Role::Viewer, "V")],
        |e| {
            Some(
                match e {
                    "A" => "adm",
                    "O" => "ope",
                    _ => "view",
                }
                .to_string(),
            )
        },
    )
    .unwrap();
    router_with_audit(Arc::new(View(service)), auth, Some(d.to_path_buf()), Some(audit))
}

fn setup(name: &str) -> (PathBuf, Arc<Service>, Router) {
    let d = dir(name);
    std::fs::write(d.join("project.json"), serde_json::to_string_pretty(&project()).unwrap()).unwrap();
    std::fs::write(d.join("node.yaml"), "instance: t\n").unwrap();
    let loaded = load_config(&d).unwrap();
    let s = Service::open(&d.join("alarms.sqlite"), &loaded.poller.alarms).unwrap();
    s.configure(&loaded.alarms, &loaded.channels, &loaded.poller.alarms, Now::real());
    let a = app(&d, Some(s.clone()), d.join("audit.jsonl"));
    (d, s, a)
}

fn feed(s: &Service, tag: &str, v: Tv) {
    let now = Now::real();
    s.observe(DEVICE, [(tag, &TagValue::good(v, now.utc))], now);
}

/// Remove a test's directory. Every handle on the alarm file (the router, the service) must be gone first: Windows
/// refuses to delete an open file.
fn cleanup(d: &Path) {
    std::fs::remove_dir_all(d).unwrap();
}

struct Answer {
    status: StatusCode,
    body: Value,
    etag: Option<String>,
    location: Option<String>,
}

async fn call(
    a: &Router,
    method: &str,
    path: &str,
    token: &str,
    body: Option<Value>,
    if_match: Option<&str>,
) -> Answer {
    let mut req = Request::builder()
        .method(method)
        .uri(path.replace(' ', "%20"))
        .header("Host", "127.0.0.1")
        .header("Authorization", format!("Bearer {token}"));
    if let Some(r) = if_match {
        req = req.header("If-Match", r);
    }
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let resp = a.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
    let status = resp.status();
    let header = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
    let (etag, location) = (header("etag"), header("location"));
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    Answer { status, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null), etag, location }
}

async fn get(a: &Router, path: &str) -> Value {
    let r = call(a, "GET", path, "view", None, None).await;
    assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.body);
    r.body
}

async fn post(a: &Router, path: &str, token: &str, body: Value) -> Answer {
    call(a, "POST", path, token, Some(body), None).await
}

fn audit_lines(d: &Path) -> Vec<Value> {
    std::fs::read_to_string(d.join("audit.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[tokio::test]
async fn list_acknowledge_and_history() {
    let (d, s, a) = setup("ack");
    let empty = get(&a, "/api/v1/alarms").await;
    assert_eq!((empty["supported"].clone(), empty["total"].clone()), (json!(true), json!(0)));
    assert_eq!(empty["summary"]["highest_severity"], Value::Null);
    feed(&s, "LEVEL", Tv::Float(85.0));
    feed(&s, "TRIP", Tv::Bool(true));
    let list = get(&a, "/api/v1/alarms").await;
    assert_eq!(list["total"], 2);
    let first = &list["items"][0];
    assert_eq!(
        (&first["key"], &first["state"], &first["priority"], &first["tag"]),
        (&json!("trip:state"), &json!("active"), &json!("critical"), &json!("Plant A/PLC1/TRIP"))
    );
    assert_eq!(list["summary"]["unacknowledged"], 2);
    let filtered = get(&a, "/api/v1/alarms?tag=level&state=active,unacked_cleared&limit=1").await;
    assert_eq!((filtered["total"].clone(), filtered["items"][0]["key"].clone()), (json!(1), json!("level:hi")));
    for bad in ["state=on", "min_severity=0", "sort=colour", "order=up", "limit=0", "offset=-1"] {
        let r = call(&a, "GET", &format!("/api/v1/alarms?{bad}"), "view", None, None).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }

    // a viewer may not acknowledge; an operator may, and nothing else an operator posts is let through
    let ack = "/api/v1/alarms/level:hi/ack";
    assert_eq!(post(&a, ack, "view", json!({})).await.status, StatusCode::FORBIDDEN);
    for path in ["/api/v1/alarms/definitions", "/api/v1/reload", "/api/v1/streams"] {
        assert_eq!(post(&a, path, "ope", json!({})).await.status, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(post(&a, ack, "ope", json!({"who": "x"})).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        post(&a, ack, "ope", json!({"comment": "c".repeat(501)})).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(post(&a, ack, "ope", json!({"occurrence": 9})).await.status, StatusCode::CONFLICT);
    assert_eq!(post(&a, "/api/v1/alarms/nope:hi/ack", "ope", json!({})).await.status, StatusCode::NOT_FOUND);
    assert!(audit_lines(&d).is_empty(), "a refused acknowledgement is not audited");

    let done = post(&a, ack, "ope", json!({"occurrence": 1, "comment": "checking"})).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.body);
    assert_eq!((done.body["state"].clone(), done.body["ack_by"].clone()), (json!("acknowledged"), json!("shift")));
    assert!(done.body["ack_at"].is_string());
    assert_eq!(post(&a, ack, "ope", json!({})).await.status, StatusCode::CONFLICT);
    let line = &audit_lines(&d)[0];
    assert_eq!(
        (&line["action"], &line["who"], &line["role"], &line["target"]),
        (&json!("alarm.ack"), &json!("shift"), &json!("operator"), &json!("level:hi"))
    );
    assert_eq!((&line["detail"]["occurrence"], &line["detail"]["comment"]), (&json!(1), &json!("checking")));
    assert!(line["ts"].is_string());

    // no body at all is fine for ack-all
    let all = call(&a, "POST", "/api/v1/alarms/ack-all", "adm", None, None).await;
    assert_eq!((all.status, all.body["acknowledged"].clone()), (StatusCode::OK, json!(1)), "{}", all.body);
    assert_eq!(all.body["keys"], json!(["trip:state"]));
    assert_eq!(audit_lines(&d)[1]["action"], "alarm.ack_all");
    assert_eq!(
        post(&a, "/api/v1/alarms/ack-all", "ope", json!({"min_severity": 1500})).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(post(&a, "/api/v1/alarms/ack-all", "ope", json!({})).await.body["acknowledged"], 0);
    assert_eq!(audit_lines(&d).len(), 2, "nothing to do: nothing audited");

    feed(&s, "LEVEL", Tv::Float(10.0));
    let h = get(&a, "/api/v1/alarms/history?limit=2").await;
    assert_eq!(h["items"][0]["event"], "cleared");
    assert_eq!((h["items"][1]["event"].clone(), h["items"][1]["who"].clone()), (json!("acknowledged"), json!("boss")));
    let before = h["next_before"].as_i64().unwrap();
    let rest = get(&a, &format!("/api/v1/alarms/history?before={before}")).await;
    assert_eq!((rest["items"].as_array().unwrap().len(), rest["next_before"].clone()), (3, Value::Null));
    let one =
        get(&a, "/api/v1/alarms/history?alarm=level&event=activated&min_severity=600&from=2020-01-01T00:00:00Z").await;
    assert_eq!(one["items"].as_array().unwrap().len(), 1);
    let none = get(&a, "/api/v1/alarms/history?to=2020-01-01T00:00:00%2B05:30").await;
    assert_eq!(none["items"], json!([]));
    for bad in ["from=yesterday", "event=raised", "limit=1001", "before=x"] {
        let r = call(&a, "GET", &format!("/api/v1/alarms/history?{bad}"), "view", None, None).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    drop((a, s));
    cleanup(&d);
}

#[tokio::test]
async fn an_acknowledgement_that_cannot_be_audited_is_not_made() {
    let (d, s, _) = setup("noaudit");
    // the audit path is a directory: nothing can be appended
    std::fs::create_dir_all(d.join("audit-dir")).unwrap();
    let a = app(&d, Some(s.clone()), d.join("audit-dir"));
    feed(&s, "TRIP", Tv::Bool(true));
    let r = post(&a, "/api/v1/alarms/trip:state/ack", "ope", json!({})).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.body);
    assert_eq!(post(&a, "/api/v1/alarms/ack-all", "ope", json!({})).await.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(get(&a, "/api/v1/alarms").await["summary"]["unacknowledged"], 1);
    drop((a, s));
    cleanup(&d);
}

#[tokio::test]
async fn definitions_are_edited_with_the_rules_of_config_writes() {
    let (d, _, a) = setup("defs");
    let list = get(&a, "/api/v1/alarms/definitions").await;
    assert_eq!(
        (list["supported"].clone(), list["total"].clone(), list["problems"].clone()),
        (json!(true), json!(2), json!([]))
    );
    let mut rev = list["revision"].as_str().unwrap().to_string();
    let new = json!({"id": "low", "tag": "Plant A/PLC1/LEVEL", "type": "limit", "limits": {"lo": {"value": 5}}});
    let path = "/api/v1/alarms/definitions";
    assert_eq!(call(&a, "POST", path, "ope", Some(new.clone()), Some(&rev)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(post(&a, path, "adm", new.clone()).await.status, StatusCode::PRECONDITION_REQUIRED);
    assert_eq!(
        call(&a, "POST", path, "adm", Some(new.clone()), Some("0000")).await.status,
        StatusCode::PRECONDITION_FAILED
    );
    for (body, loc) in [
        (json!({"id": "x", "tag": "Plant A/PLC1/NOPE", "type": "digital"}), json!(["alarms", "x", "tag"])),
        (
            json!({"id": "x", "tag": "Plant A/PLC1/TRIP", "type": "limit", "limits": {"hi": {"value": 1}}}),
            json!(["alarms", "x", "tag"]),
        ),
        (
            json!({"id": "x", "tag": "Plant A/PLC1/LEVEL", "type": "limit", "limits": {"hi": {"value": 1, "severity": 2000}}}),
            json!(["alarms", "x", "limits", "hi", "severity"]),
        ),
    ] {
        let r = call(&a, "POST", path, "adm", Some(body.clone()), Some(&rev)).await;
        assert_eq!(
            (r.status, r.body["detail"][0]["loc"].clone()),
            (StatusCode::UNPROCESSABLE_ENTITY, loc),
            "{body}: {}",
            r.body
        );
    }
    let made = call(&a, "POST", path, "adm", Some(new.clone()), Some(&rev)).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    assert_eq!(made.location.as_deref(), Some("/api/v1/alarms/definitions/low"));
    rev = made.body["revision"].as_str().unwrap().to_string();
    assert_eq!(call(&a, "POST", path, "adm", Some(new.clone()), Some(&rev)).await.status, StatusCode::CONFLICT);
    let one = call(&a, "GET", "/api/v1/alarms/definitions/low", "view", None, None).await;
    assert_eq!((one.body["limits"]["lo"]["value"].clone(), one.etag), (json!(5.0), Some(format!("\"{rev}\""))));

    let mut changed = new.clone();
    changed["on_delay_ms"] = json!(2000);
    let put = call(&a, "PUT", "/api/v1/alarms/definitions/low", "adm", Some(changed), Some(&rev)).await;
    assert_eq!(put.status, StatusCode::OK, "{}", put.body);
    rev = put.body["revision"].as_str().unwrap().to_string();
    let gone = call(&a, "DELETE", "/api/v1/alarms/definitions/low", "adm", None, Some(&rev)).await;
    assert_eq!(gone.status, StatusCode::OK, "{}", gone.body);
    rev = gone.body["revision"].as_str().unwrap().to_string();
    assert_eq!(
        call(&a, "DELETE", "/api/v1/alarms/definitions/low", "adm", None, Some(&rev)).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(&a, "GET", "/api/v1/alarms/definitions/low", "view", None, None).await.status,
        StatusCode::NOT_FOUND
    );
    let actions: Vec<String> = audit_lines(&d).iter().map(|l| l["action"].as_str().unwrap().to_string()).collect();
    assert_eq!(actions, ["alarm.create", "alarm.update", "alarm.delete"]);
    let rev = get(&a, "/api/v1/alarms/definitions").await["revision"].as_str().unwrap().to_string();

    // a derived tag's path is a tag like any other
    let derived = json!({"id": "twice", "tag": "Derived/Calc/TWICE", "type": "limit", "limits": {"hi": {"value": 1}}});
    let made = call(&a, "POST", path, "adm", Some(derived), Some(&rev)).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    assert!(load_config(&d).unwrap().warnings.iter().all(|w| !w.contains("alarm ")));

    // a tag that disappears by hand leaves the definition listed with its problem, and the project still loads
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
    doc["channels"][0]["devices"][0]["tags"].as_array_mut().unwrap().pop();
    std::fs::write(d.join("project.json"), doc.to_string()).unwrap();
    let list = get(&a, "/api/v1/alarms/definitions").await;
    assert_eq!(list["problems"][0]["id"], "trip");
    assert!(load_config(&d).unwrap().warnings.iter().any(|w| w.contains("alarm trip")));
    drop(a);
    cleanup(&d);
}

#[tokio::test]
async fn a_v1_config_and_an_engine_without_alarms() {
    let d = dir("v1");
    std::fs::write(d.join("poller.yaml"), "instance: t\n").unwrap();
    std::fs::write(d.join("devices.json"), r#"{"version": 1, "channels": []}"#).unwrap();
    let a = app(&d, None, d.join("audit.jsonl"));
    let list = get(&a, "/api/v1/alarms/definitions").await;
    assert_eq!((list["supported"].clone(), list["definitions"].clone()), (json!(false), json!([])));
    let rev = list["revision"].as_str().unwrap();
    let body = json!({"id": "x", "tag": "a/b/c", "type": "digital"});
    assert_eq!(
        call(&a, "POST", "/api/v1/alarms/definitions", "adm", Some(body), Some(rev)).await.status,
        StatusCode::CONFLICT
    );
    assert!(!d.join("project.json").exists());
    for (method, path) in
        [("GET", "/api/v1/alarms"), ("GET", "/api/v1/alarms/history"), ("POST", "/api/v1/alarms/ack-all")]
    {
        let r = call(&a, method, path, "adm", None, None).await;
        assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert!(r.body["detail"].as_str().unwrap().contains("no space"), "{}", r.body);
    }
    drop(a);
    cleanup(&d);
}
