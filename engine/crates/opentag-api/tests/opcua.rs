//! `/api/v1/opcua-server` over HTTP (IF-07, IF-08): the settings read, the limits write with the rules of the config writes
//! (roles, `If-Match`, 422 naming the key, the audit line, the comments kept in node.yaml) and the certificate trust list
//! (trust, reject, delete by an admin only, each audited). The engine is faked here; the OPC UA server itself is tested in
//! `engine/north/opcua/tests`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use tower::ServiceExt;

use opentag_api::{router_with_audit, Auth, CertAction, CertFailure, EngineView, ReadOnceError, Role, TokenSpec};

const THUMB: &str = "0123456789abcdef0123456789abcdef01234567";

#[derive(Default)]
struct View {
    actions: Mutex<Vec<String>>,
}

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
    fn opcua_server(&self) -> Value {
        json!({"enabled": true, "running": true, "last_error": null,
               "sessions": {"current": 1, "max": 100}, "limits": {"max_sessions": 100}})
    }
    fn opcua_certificates(&self) -> Result<Value, String> {
        Ok(
            json!({"pki_dir": "pki", "own": null, "trusted": [], "rejected": [{"thumbprint": THUMB, "subject": "CN=scada"}]}),
        )
    }
    fn opcua_certificate_action(&self, thumbprint: &str, action: CertAction) -> Result<Value, CertFailure> {
        if thumbprint.len() != 40 {
            return Err(CertFailure::BadThumbprint);
        }
        if thumbprint != THUMB {
            return Err(CertFailure::NotFound);
        }
        let name = match action {
            CertAction::Trust => "trust",
            CertAction::Reject => "reject",
            CertAction::Delete => "delete",
        };
        self.actions.lock().unwrap().push(name.to_string());
        Ok(json!({"thumbprint": thumbprint, "subject": "CN=scada"}))
    }
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("opentag-api-opcua-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

struct Answer {
    status: StatusCode,
    body: Value,
    etag: Option<String>,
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
    let etag = header("etag");
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    Answer { status, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null), etag }
}

fn setup(name: &str) -> (PathBuf, Router, Arc<View>) {
    let d = dir(name);
    std::fs::write(d.join("project.json"), r#"{"version": 2, "revision": 1, "channels": []}"#).unwrap();
    std::fs::write(d.join("node.yaml"), NODE).unwrap();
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
    let view = Arc::new(View::default());
    let router = router_with_audit(view.clone(), auth, Some(d.clone()), Some(d.join("audit.jsonl")));
    (d, router, view)
}

const NODE: &str = "instance: t
opcua_server:
  enabled: true   # kept
  anonymous: true
  max_sessions: 7
";

fn cleanup(d: &Path) {
    std::fs::remove_dir_all(d).unwrap();
}

fn audit_lines(d: &Path) -> Vec<Value> {
    std::fs::read_to_string(d.join("audit.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[tokio::test]
async fn the_settings_are_read_with_the_defaults_and_the_live_status() {
    let (d, a, _) = setup("read");
    let r = call(&a, "GET", "/api/v1/opcua-server", "view", None, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["settings"]["max_sessions"], 7);
    assert_eq!(r.body["defaults"]["max_sessions"], 100);
    assert_eq!(r.body["status"]["running"], true);
    assert!(r.body["editable"].as_array().unwrap().iter().any(|k| k == "max_queue_size"));
    assert!(r.etag.is_some(), "the revision is the ETag");
    let s = call(&a, "GET", "/api/v1/opcua-server/status", "view", None, None).await;
    assert_eq!(s.body["sessions"]["max"], 100);
    cleanup(&d);
}

#[tokio::test]
async fn limits_are_written_with_the_rules_of_config_writes() {
    let (d, a, _) = setup("limits");
    let path = "/api/v1/opcua-server/limits";
    let rev = call(&a, "GET", "/api/v1/opcua-server", "view", None, None).await.body["revision"]
        .as_str()
        .unwrap()
        .to_string();
    let body = json!({"max_sessions": 12, "max_queue_size": 50});
    for who in ["ope", "view"] {
        assert_eq!(call(&a, "PUT", path, who, Some(body.clone()), Some(&rev)).await.status, StatusCode::FORBIDDEN);
    }
    assert_eq!(call(&a, "PUT", path, "adm", Some(body.clone()), None).await.status, StatusCode::PRECONDITION_REQUIRED);
    assert_eq!(
        call(&a, "PUT", path, "adm", Some(body.clone()), Some("0000")).await.status,
        StatusCode::PRECONDITION_FAILED
    );
    // what the configuration refuses is a 422 that names the key; unknown keys and non-numbers too
    for bad in [
        json!({"max_queue_size": 500}),
        json!({"max_sessions": 0}),
        json!({"max_sessions": "many"}),
        json!({"anonymous": false}),
        json!({}),
    ] {
        let r = call(&a, "PUT", path, "adm", Some(bad.clone()), Some(&rev)).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {}", r.body);
    }
    let node = std::fs::read_to_string(d.join("node.yaml")).unwrap();
    assert!(
        node.contains("max_sessions: 7") && !node.contains("max_queue_size"),
        "a refused write changes nothing: {node}"
    );
    let ok = call(&a, "PUT", path, "adm", Some(body), Some(&rev)).await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.body);
    let node = std::fs::read_to_string(d.join("node.yaml")).unwrap();
    assert!(node.contains("max_sessions: 12") && node.contains("max_queue_size: 50"), "{node}");
    assert!(node.contains("anonymous: true"), "other settings are kept: {node}");
    let after = call(&a, "GET", "/api/v1/opcua-server", "view", None, None).await.body;
    assert_eq!(after["settings"]["max_sessions"], 12);
    assert_ne!(after["revision"].as_str().unwrap(), rev);
    // the old revision is now stale
    assert_eq!(
        call(&a, "PUT", path, "adm", Some(json!({"max_sessions": 13})), Some(&rev)).await.status,
        StatusCode::PRECONDITION_FAILED
    );
    let log = audit_lines(&d);
    assert!(log.iter().any(|l| l["action"] == "opcua_server.limits.update"), "{log:?}");
    cleanup(&d);
}

#[tokio::test]
async fn certificate_decisions_are_for_admins_and_are_audited() {
    let (d, a, view) = setup("certs");
    let list = call(&a, "GET", "/api/v1/opcua-server/certificates", "view", None, None).await;
    assert_eq!(list.status, StatusCode::OK);
    assert_eq!(list.body["rejected"][0]["thumbprint"], THUMB);
    let trust = format!("/api/v1/opcua-server/certificates/{THUMB}/trust");
    for who in ["ope", "view"] {
        assert_eq!(call(&a, "POST", &trust, who, None, None).await.status, StatusCode::FORBIDDEN);
    }
    assert_eq!(call(&a, "POST", &trust, "adm", None, None).await.status, StatusCode::OK);
    let reject = format!("/api/v1/opcua-server/certificates/{THUMB}/reject");
    assert_eq!(call(&a, "POST", &reject, "adm", None, None).await.status, StatusCode::OK);
    let delete = format!("/api/v1/opcua-server/certificates/{THUMB}");
    assert_eq!(call(&a, "DELETE", &delete, "adm", None, None).await.status, StatusCode::OK);
    assert_eq!(*view.actions.lock().unwrap(), ["trust", "reject", "delete"]);
    let unknown = format!("/api/v1/opcua-server/certificates/{}/trust", "f".repeat(40));
    assert_eq!(call(&a, "POST", &unknown, "adm", None, None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        call(&a, "POST", "/api/v1/opcua-server/certificates/abc/trust", "adm", None, None).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let actions: Vec<String> = audit_lines(&d).iter().map(|l| l["action"].as_str().unwrap().to_string()).collect();
    for a in ["trust", "reject", "delete"] {
        assert!(actions.contains(&format!("opcua_server.certificate.{a}")), "{actions:?}");
    }
    cleanup(&d);
}
