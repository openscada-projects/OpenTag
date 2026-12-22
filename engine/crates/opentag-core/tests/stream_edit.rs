//! Editing `streams` of a project v2 (`config::stream_edit`, RFC 0006, D-215): what the writer does on disk.
//! The HTTP side (status codes, roles, audit lines) is `opentag-api`'s `streams_routes_...` test.

use std::fs;
use std::path::PathBuf;

use opentag_core::config::audit::{Actor, AuditLog};
use opentag_core::config::stream_edit::{read_connections, read_stream, read_streams};
use opentag_core::config::writes::ConfigWriter;
use opentag_core::config::{config_revision, load_config};
use serde_json::{json, Value};

fn setup(name: &str) -> (PathBuf, ConfigWriter, AuditLog) {
    let d = std::env::temp_dir().join(format!("opentag-stream-edit-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let project = json!({"version": 2, "revision": 3, "name": "p", "title": "T", "channels": [{"name": "Plant A", "devices": [
        {"id": "Plant A/PLC1", "channel": "Plant A", "name": "PLC1", "driver": "simulator", "host": "192.0.2.1", "port": 502,
         "tags": [{"name": "FLOW_1", "address": "1", "dtype": "int16"}, {"name": "FLOW_2", "address": "2", "dtype": "int16"}]}]}]});
    fs::write(d.join("project.json"), serde_json::to_string_pretty(&project).unwrap()).unwrap();
    fs::write(
        d.join("node.yaml"),
        "# the node\ninstance: t\nconnections:\n  historian: {type: mqtt, host: 192.0.2.30}\n  other: {type: mqtt, host: 192.0.2.31}\n",
    )
    .unwrap();
    let audit = AuditLog::new(Some(d.join("audit.jsonl")));
    (d.clone(), ConfigWriter::new(d), audit)
}

fn actor() -> Actor {
    Actor { who: "ops".into(), role: "admin".into(), via: "api".into() }
}

fn stream(id: &str) -> Value {
    json!({"id": id, "select": {"include": ["Plant A/**"]}, "trigger": {"kind": "interval", "every_ms": 1000},
           "shape": {"kind": "jq", "program": ".samples"}, "sink": {"type": "mqtt", "connection": "historian", "topic": "t"}})
}

#[test]
fn create_replace_delete_round_trip_and_the_file_stays_loadable() {
    let (d, w, audit) = setup("rt");
    let rev = config_revision(&d);
    let o = w.create_stream(&audit, &actor(), &stream("a"), Some(&rev)).unwrap();
    assert_eq!(
        (o.action.as_str(), o.target.as_str(), o.files.clone()),
        ("stream.create", "a", vec!["project.json".to_string()])
    );
    assert_ne!(o.revision, rev);
    assert_eq!(o.revision, config_revision(&d));
    // the channels are as they were, the old file is kept
    let file: Value = serde_json::from_str(&fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
    assert_eq!(file["channels"][0]["devices"][0]["tags"].as_array().unwrap().len(), 2);
    assert_eq!((file["name"].clone(), file["revision"].clone()), (json!("p"), json!(3)));
    assert!(fs::read_to_string(d.join("project.json.bak")).unwrap().contains("\"channels\""));
    assert!(!fs::read_to_string(d.join("project.json.bak")).unwrap().contains("\"streams\""));
    // the engine loads it, and the reader sees the stream with defaults
    assert_eq!(load_config(&d).unwrap().channels.len(), 1);
    let list = read_streams(&d).unwrap();
    assert_eq!((list["supported"].clone(), list["total"].clone()), (json!(true), json!(1)));
    assert_eq!(list["streams"][0]["delivery"]["retry"]["max_ms"], json!(30000));
    let (r, one) = read_stream(&d, "a").unwrap().unwrap();
    assert_eq!((r, one["id"].clone()), (o.revision.clone(), json!("a")));
    assert!(read_stream(&d, "zzz").unwrap().is_none());
    // replace: changes only that stream
    w.create_stream(&audit, &actor(), &stream("b"), Some(&o.revision)).unwrap();
    let mut changed = stream("a");
    changed["trigger"]["every_ms"] = json!(5000);
    let rev = config_revision(&d);
    let u = w.put_stream(&audit, &actor(), "a", &changed, Some(&rev)).unwrap();
    assert_eq!(u.changes[0]["old"]["trigger"]["every_ms"], json!(1000));
    assert_eq!(u.changes[0]["new"]["trigger"]["every_ms"], json!(5000));
    let order: Vec<String> = read_streams(&d).unwrap()["streams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(order, ["a", "b"], "a replace keeps the position");
    // the same stream again is a no-change: no new revision, no new audit line
    let before = fs::read_to_string(d.join("audit.jsonl")).unwrap().lines().count();
    let rev = config_revision(&d);
    let same = w.put_stream(&audit, &actor(), "a", &changed, Some(&rev)).unwrap();
    assert!(same.files.is_empty() && same.revision == rev);
    assert_eq!(fs::read_to_string(d.join("audit.jsonl")).unwrap().lines().count(), before);
    // delete the last ones: the key goes away
    let d1 = w.delete_stream(&audit, &actor(), "a", Some(&rev)).unwrap();
    w.delete_stream(&audit, &actor(), "b", Some(&d1.revision)).unwrap();
    let file: Value = serde_json::from_str(&fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
    assert!(file.get("streams").is_none());
    assert_eq!(read_streams(&d).unwrap()["total"], json!(0));
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn nothing_else_can_be_changed_and_a_refusal_writes_nothing() {
    let (d, w, audit) = setup("refuse");
    let before = fs::read(d.join("project.json")).unwrap();
    let rev = config_revision(&d);
    // a stream that names a missing connection, a duplicate, a bad body: 422 / 409, file unchanged
    let mut lost = stream("x");
    lost["sink"]["connection"] = json!("nowhere");
    assert_eq!(w.create_stream(&audit, &actor(), &lost, Some(&rev)).unwrap_err().status, 422);
    assert_eq!(w.create_stream(&audit, &actor(), &json!([1]), Some(&rev)).unwrap_err().status, 422);
    assert_eq!(w.create_stream(&audit, &actor(), &stream("x"), None).unwrap_err().status, 428);
    assert_eq!(w.create_stream(&audit, &actor(), &stream("x"), Some("0000")).unwrap_err().status, 412);
    assert_eq!(w.delete_stream(&audit, &actor(), "x", Some(&rev)).unwrap_err().status, 404);
    assert_eq!(fs::read(d.join("project.json")).unwrap(), before);
    assert!(!d.join("project.json.bak").exists());
    // a stream cannot smuggle a write grant or a host in: unknown keys are refused
    let mut smuggled = stream("y");
    smuggled["sink"]["host"] = json!("203.0.113.9");
    let e = w.create_stream(&audit, &actor(), &smuggled, Some(&rev)).unwrap_err();
    assert!(e.message.contains("unknown field"), "{}", e.message);
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn an_unaudited_change_is_not_made() {
    let (d, _, _) = setup("audit");
    // the audit path is a directory: the line cannot be appended
    fs::create_dir_all(d.join("broken-audit")).unwrap();
    let broken = AuditLog::new(Some(d.join("broken-audit")));
    let w = ConfigWriter::new(&d);
    let before = fs::read(d.join("project.json")).unwrap();
    let rev = config_revision(&d);
    let e = w.create_stream(&broken, &actor(), &stream("a"), Some(&rev)).unwrap_err();
    assert_eq!(e.status, 503);
    assert_eq!(fs::read(d.join("project.json")).unwrap(), before, "the old file is put back");
    assert_eq!(config_revision(&d), rev);
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn v1_and_connections() {
    let (d, w, audit) = setup("v1");
    // connections: names and types only; the unused one has no users
    let c = read_connections(&d).unwrap();
    assert_eq!(
        c["connections"],
        json!([{"name": "historian", "type": "mqtt", "used_by": []}, {"name": "other", "type": "mqtt", "used_by": []}])
    );
    // a v1 directory
    fs::remove_file(d.join("project.json")).unwrap();
    fs::write(d.join("poller.yaml"), "instance: t\n").unwrap();
    fs::write(d.join("devices.json"), r#"{"version": 1, "channels": []}"#).unwrap();
    let list = read_streams(&d).unwrap();
    assert_eq!((list["supported"].clone(), list["streams"].clone()), (json!(false), json!([])));
    let rev = config_revision(&d);
    assert_eq!(w.create_stream(&audit, &actor(), &stream("a"), Some(&rev)).unwrap_err().status, 409);
    assert!(!d.join("project.json").exists());
    fs::remove_dir_all(&d).unwrap();
}
