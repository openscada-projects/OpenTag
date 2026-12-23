//! The project as a whole: read, exported, checked, described, and what was done to it.

use std::sync::Arc;

use opentag_core::config::audit::{Actor, AuditLog, Change};
use serde_json::{json, Value};

use crate::client::{detail, empty_project, revision, Api, Dir, ADMIN, VIEWER};
use crate::engine::{api, Engine};

/// Two devices, one of them with two tags.
fn project() -> Value {
    let tag = |name: &str| json!({"name": name, "address": "400001", "dtype": "int16"});
    let device = |name: &str, group: &str, tags: Vec<Value>| {
        json!({"id": format!("Site 001/{name}"), "channel": "Site 001", "name": name, "driver": "modbus_tcp",
               "host": "192.0.2.1", "port": 502, "publish": {"sub_device_id": group}, "tags": tags})
    };
    json!({"version": 2, "channels": [{"name": "Site 001", "devices": [
        device("PUMP2", "SUB_2", vec![tag("A"), tag("B.C")]), device("PUMP10", "SUB_10", vec![])]}]})
}

#[tokio::test]
async fn every_read_has_the_revision_and_the_etag() {
    let d = Dir::with_project(&project(), "instance: t\n");
    let a = Api::of(Arc::new(Engine::default()), &d);
    let channels = a.get("/api/v1/channels").by(VIEWER).await;
    let etag = channels.header("ETag").to_string();
    let channels = channels.expect(200);
    assert_eq!(etag, format!("\"{}\"", revision(&channels)));
    assert_eq!((&channels["total"], &channels["channels"][0]["devices"]), (&json!(1), &json!(2)));
    assert_eq!(a.read("/api/v1/channels/Site 001/devices").await["devices"][1]["name"], "PUMP10");
    let unknown = a.get("/api/v1/channels/Nope").by(VIEWER).await.expect(404);
    assert_eq!(detail(&unknown), "unknown channel 'Nope'");

    // a list: sorted as people do, in pages, and a 422 for a field it cannot be sorted by
    let devices = a.read("/api/v1/devices?sort=name&order=desc&limit=1").await;
    assert_eq!(
        (&devices["devices"][0]["name"], &devices["total"], &devices["limit"]),
        (&json!("PUMP10"), &json!(2), &json!(1))
    );
    let refused = a.get("/api/v1/channels?sort=port").by(VIEWER).await.expect(422);
    assert_eq!(refused["detail"][0]["loc"], json!(["query", "sort"]));
    a.get("/api/v1/devices?limit=0").by(VIEWER).await.expect(422);

    // one device, with a `/` and a space in its id, and its tags
    let device = &a.read("/api/v1/devices/Site 001/PUMP2").await["device"];
    assert_eq!((&device["host"], &device["publish"]["sub_device_id"]), (&json!("192.0.2.1"), &json!("SUB_2")));
    let tags = a.read("/api/v1/devices/Site 001/PUMP2/tags?q=b").await;
    assert_eq!((&tags["total"], &tags["tags"][0]["name"]), (&json!(1), &json!("B.C")));
    assert_eq!(a.read("/api/v1/devices/Site 001/PUMP2/tags/B.C").await["tag"]["dtype"], "int16");
    a.get("/api/v1/devices/Site 001/NOPE").by(VIEWER).await.expect(404);

    let status = a.read("/api/v1/project/status").await;
    assert_eq!((&status["counts"]["devices"], &status["valid"]), (&json!(2), &json!(true)));
    let export = a.get("/api/v1/project?download=true").by(VIEWER).await;
    assert!(export.header("Content-Disposition").starts_with("attachment; filename=\"opentag-config-"));
    export.expect(200);
    // these files went with the layout they belonged to
    for gone in ["/api/v1/map", "/api/v1/overrides", "/api/v1/map/devices/Site 001/PUMP2"] {
        a.get(gone).by(VIEWER).await.expect(404);
    }
    a.get("/api/v1/channels").await.expect(401);

    // an API without a configuration says so
    let (bare, _) = api();
    for path in ["/api/v1/channels", "/api/v1/devices/Site 001/8 PUMP"] {
        bare.get(path).by(VIEWER).await.expect(503);
    }
}

#[tokio::test]
async fn the_schemas_are_what_a_client_edits_each_with_all_definitions() {
    let (a, _) = api();
    let schemas = a.read("/api/v1/project/schema").await;
    for name in ["channel", "device", "tag", "publish"] {
        let schema = &schemas[name];
        assert_eq!(schema["type"], "object", "{name}");
        assert!(schema["properties"].is_object() && schema["$defs"].is_object(), "{name}");
    }
    assert!(schemas["tag"]["properties"]["dtype"]["enum"].as_array().unwrap().contains(&json!("float32")));
}

#[tokio::test]
async fn a_viewer_can_have_the_project_checked() {
    let (a, _) = api();
    let report = a.read("/api/v1/project/validate?verbose=true").await;
    assert_eq!((&report["ok"], &report["verbose"], &report["site"]), (&json!(true), &json!(true), &json!(null)));
    let report = a.read("/api/v1/project/validate?site=A").await;
    assert_eq!((&report["ok"], &report["verbose"], &report["site"]), (&json!(false), &json!(false), &json!("A")));
    a.get("/api/v1/project/validate").await.expect(401);
}

#[tokio::test]
async fn the_audit_log_is_read_newest_first_and_the_revisions_are_the_entries_that_wrote_files() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let a = Api::of(Arc::new(Engine::default()), &d);
    assert_eq!(a.read("/api/v1/audit").await["entries"], json!([]));
    let log = AuditLog::new(Some(d.join("audit.jsonl")));
    let ops = Actor { who: "ops".into(), role: "admin".into(), via: "api".into() };
    for (action, revision) in [("channel.create", Some("r1")), ("reload", None), ("device.update", Some("r2"))] {
        let change = Change {
            action: action.into(),
            target: "Site 001".into(),
            revision: revision.map(Into::into),
            files: revision.map(|_| vec!["project.json".to_string()]),
            ..Default::default()
        };
        log.record(&ops, &change).unwrap();
    }
    let each = |list: &Value, field: &str| -> Vec<String> {
        list.as_array().unwrap().iter().map(|entry| entry[field].as_str().unwrap().to_string()).collect()
    };
    let last_two = a.read("/api/v1/audit?limit=2").await;
    assert_eq!(each(&last_two["entries"], "action"), ["device.update", "reload"]);
    assert_eq!(each(&a.read("/api/v1/audit?action=channel").await["entries"], "action"), ["channel.create"]);
    let revisions = a.read("/api/v1/project/revisions").await;
    assert_eq!(each(&revisions["revisions"], "revision"), ["r2", "r1"]);
    assert_eq!(revisions["current"], a.revision().await);
    a.get("/api/v1/audit?limit=0").by(ADMIN).await.expect(422);
}
