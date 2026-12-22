//! `/api/v1/opcua-server` over HTTP (IF-07, IF-08): the settings read, the limits write with the rules of the config writes
//! (roles, `If-Match`, 422 naming the key, the audit line, the comments kept in node.yaml) and the certificate trust list
//! (trust, reject, delete by an admin only, each audited). The engine is faked here; the OPC UA server itself is tested in
//! `engine/north/opcua/tests`.

use std::sync::{Arc, Mutex};

use opentag_api::{CertAction, CertFailure, EngineView};
use serde_json::{json, Value};

use crate::client::{empty_project, revision, Api, Dir, ADMIN, OPERATOR, VIEWER};

const SERVER: &str = "/api/v1/opcua-server";
const THUMB: &str = "0123456789abcdef0123456789abcdef01234567";

/// A server that has rejected one certificate, and what was done with it since.
#[derive(Default)]
struct Server {
    actions: Mutex<Vec<CertAction>>,
}

impl EngineView for Server {
    fn opcua_server(&self) -> Value {
        json!({"enabled": true, "running": true, "last_error": null,
               "sessions": {"current": 1, "max": 100}, "limits": {"max_sessions": 100}})
    }

    fn opcua_certificates(&self) -> Result<Value, String> {
        let rejected = json!([{"thumbprint": THUMB, "subject": "CN=scada"}]);
        Ok(json!({"pki_dir": "pki", "own": null, "trusted": [], "rejected": rejected}))
    }

    fn opcua_certificate_action(&self, thumbprint: &str, action: CertAction) -> Result<Value, CertFailure> {
        if thumbprint.len() != 40 {
            return Err(CertFailure::BadThumbprint);
        }
        if thumbprint != THUMB {
            return Err(CertFailure::NotFound);
        }
        self.actions.lock().unwrap().push(action);
        Ok(json!({"thumbprint": thumbprint, "subject": "CN=scada"}))
    }
}

const NODE: &str = "instance: t
opcua_server:
  enabled: true   # kept
  anonymous: true
  max_sessions: 7
";

fn setup() -> (Dir, Api, Arc<Server>) {
    let d = Dir::with_project(&empty_project(), NODE);
    let server = Arc::new(Server::default());
    let a = Api::of(server.clone(), &d);
    (d, a, server)
}

#[tokio::test]
async fn the_settings_are_read_with_the_defaults_and_the_live_status() {
    let (_d, a, _) = setup();
    let r = a.get(SERVER).by(VIEWER).await;
    let etag = r.header("ETag").to_string();
    let r = r.expect(200);
    assert_eq!(etag, format!("\"{}\"", revision(&r)));
    assert_eq!(r["settings"]["max_sessions"], 7);
    assert_eq!(r["defaults"]["max_sessions"], 100);
    assert_eq!(r["status"]["running"], true);
    assert!(r["editable"].as_array().unwrap().iter().any(|k| k == "max_queue_size"));
    assert_eq!(a.read("/api/v1/opcua-server/status").await["sessions"]["max"], 100);
}

#[tokio::test]
async fn limits_are_written_with_the_rules_of_config_writes() {
    let (d, a, _) = setup();
    let rev = revision(&a.read(SERVER).await);
    let put = |body: &Value| a.put("/api/v1/opcua-server/limits").json(body.clone());
    let body = json!({"max_sessions": 12, "max_queue_size": 50});
    for who in [OPERATOR, VIEWER] {
        put(&body).by(who).at(&rev).await.expect(403);
    }
    put(&body).by(ADMIN).await.expect(428);
    put(&body).by(ADMIN).at("0000").await.expect(412);
    // what the configuration refuses is a 422 that names the key; unknown keys and non-numbers too
    for bad in [
        json!({"max_queue_size": 500}),
        json!({"max_sessions": 0}),
        json!({"max_sessions": "many"}),
        json!({"anonymous": false}),
        json!({}),
    ] {
        put(&bad).by(ADMIN).at(&rev).await.expect(422);
    }
    assert_eq!(d.text("node.yaml"), NODE, "a refused write changes nothing");
    put(&body).by(ADMIN).at(&rev).await.expect(200);
    let node = d.text("node.yaml");
    assert!(node.contains("max_sessions: 12") && node.contains("max_queue_size: 50"), "{node}");
    assert!(node.contains("anonymous: true"), "other settings are kept: {node}");
    let after = a.read(SERVER).await;
    assert_eq!(after["settings"]["max_sessions"], 12);
    assert_ne!(revision(&after), rev);
    // the old revision is now stale
    put(&json!({"max_sessions": 13})).by(ADMIN).at(&rev).await.expect(412);
    assert_eq!(d.actions(), ["opcua_server.limits.update"]);
}

#[tokio::test]
async fn certificate_decisions_are_for_admins_and_are_audited() {
    let (d, a, server) = setup();
    let list = a.read("/api/v1/opcua-server/certificates").await;
    assert_eq!(list["rejected"][0]["thumbprint"], THUMB);
    let certificate = format!("/api/v1/opcua-server/certificates/{THUMB}");
    let trust = format!("{certificate}/trust");
    for who in [OPERATOR, VIEWER] {
        a.post(&trust).by(who).await.expect(403);
    }
    a.post(&trust).by(ADMIN).await.expect(200);
    a.post(&format!("{certificate}/reject")).by(ADMIN).await.expect(200);
    a.delete(&certificate).by(ADMIN).await.expect(200);
    assert_eq!(*server.actions.lock().unwrap(), [CertAction::Trust, CertAction::Reject, CertAction::Delete]);
    let unknown = format!("/api/v1/opcua-server/certificates/{}/trust", "f".repeat(40));
    a.post(&unknown).by(ADMIN).await.expect(404);
    a.post("/api/v1/opcua-server/certificates/abc/trust").by(ADMIN).await.expect(422);
    let actions = ["trust", "reject", "delete"].map(|action| format!("opcua_server.certificate.{action}"));
    assert_eq!(d.actions(), actions);
}
