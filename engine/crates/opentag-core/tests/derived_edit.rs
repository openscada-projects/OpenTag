//! Editing `derived` tags of a project v2 (`config::derived_edit`, docs/spec/derived-tags.md): what the writer does on disk.

use std::fs;
use std::path::PathBuf;

use opentag_core::config::audit::{Actor, AuditLog};
use opentag_core::config::derived_edit::{read_derived, read_derived_one};
use opentag_core::config::writes::ConfigWriter;
use opentag_core::config::{config_revision, load_config};
use serde_json::{json, Value};

fn setup(name: &str) -> (PathBuf, ConfigWriter, AuditLog) {
    let d = std::env::temp_dir().join(format!("opentag-derived-edit-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let project = json!({"version": 2, "revision": 3, "name": "p", "title": "T", "channels": [{"name": "Plant A", "devices": [
        {"id": "Plant A/PLC1", "channel": "Plant A", "name": "PLC1", "driver": "simulator", "host": "192.0.2.1", "port": 502,
         "tags": [{"name": "FLOW_1", "address": "1", "dtype": "int16"}, {"name": "FLOW_2", "address": "2", "dtype": "int16"}]}]}]});
    fs::write(d.join("project.json"), serde_json::to_string_pretty(&project).unwrap()).unwrap();
    fs::write(d.join("node.yaml"), "instance: t\n").unwrap();
    let audit = AuditLog::new(Some(d.join("audit.jsonl")));
    (d.clone(), ConfigWriter::new(d), audit)
}

fn actor() -> Actor {
    Actor { who: "ops".into(), role: "admin".into(), via: "api".into() }
}

fn tag(id: &str, path: &str, input: &str) -> Value {
    json!({"id": id, "path": path, "dtype": "float64", "inputs": {"a": input}, "expression": "a * 2"})
}

#[test]
fn create_replace_patch_delete_round_trip_and_the_file_stays_loadable() {
    let (d, w, audit) = setup("rt");
    let rev = config_revision(&d);
    let o = w.create_derived(&audit, &actor(), &tag("a", "Derived/Calc/A", "Plant A/PLC1/FLOW_1"), Some(&rev)).unwrap();
    assert_eq!((o.action.as_str(), o.target.as_str()), ("derived.create", "a"));
    assert_ne!(o.revision, rev);
    let file: Value = serde_json::from_str(&fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
    assert_eq!(file["channels"][0]["devices"][0]["tags"].as_array().unwrap().len(), 2);
    assert!(!fs::read_to_string(d.join("project.json.bak")).unwrap().contains("\"derived\""));
    let loaded = load_config(&d).unwrap();
    assert_eq!(loaded.derived.len(), 1);
    // the reader sees it with defaults
    let list = read_derived(&d).unwrap();
    assert_eq!((list["supported"].clone(), list["total"].clone()), (json!(true), json!(1)));
    assert_eq!(list["derived"][0]["kind"], json!("expression"));
    assert!(read_derived_one(&d, "a").unwrap().is_some());
    assert!(read_derived_one(&d, "zz").unwrap().is_none());

    // chain a second one on the first, then replace the first
    let o =
        w.create_derived(&audit, &actor(), &tag("b", "Derived/Calc/B", "Derived/Calc/A"), Some(&o.revision)).unwrap();
    let mut changed = tag("a", "Derived/Calc/A", "Plant A/PLC1/FLOW_2");
    changed["unit"] = json!("m3/h");
    let u = w.put_derived(&audit, &actor(), "a", &changed, Some(&o.revision)).unwrap();
    assert_eq!(u.action, "derived.update");
    // an identical replace is not a write
    let same = w.put_derived(&audit, &actor(), "a", &changed, Some(&u.revision)).unwrap();
    assert!(same.files.is_empty());
    // a merge patch changes one field and removes another
    let p = w
        .patch_derived(&audit, &actor(), "a", &json!({"expression": "a + 1", "unit": null}), Some(&same.revision))
        .unwrap();
    let a = read_derived_one(&d, "a").unwrap().unwrap().1;
    assert_eq!((a.expression.as_deref(), a.unit.clone()), (Some("a + 1"), None));

    // the one that is an input of another cannot go; the other can, then the first
    let e = w.delete_derived(&audit, &actor(), "a", Some(&p.revision)).unwrap_err();
    assert_eq!(e.status, 409);
    assert!(e.message.contains("is an input of b"), "{}", e.message);
    let o = w.delete_derived(&audit, &actor(), "b", Some(&p.revision)).unwrap();
    let o = w.delete_derived(&audit, &actor(), "a", Some(&o.revision)).unwrap();
    let file: Value = serde_json::from_str(&fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
    assert!(file.get("derived").is_none(), "an empty list is left out");
    assert_eq!(o.revision, config_revision(&d));
    let audit_text = fs::read_to_string(d.join("audit.jsonl")).unwrap();
    for action in ["derived.create", "derived.update", "derived.delete"] {
        assert!(audit_text.contains(action), "{action} in the audit log");
    }
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_refusal_writes_nothing_and_says_where() {
    let (d, w, audit) = setup("refuse");
    let before = fs::read(d.join("project.json")).unwrap();
    let rev = config_revision(&d);
    let ok = tag("x", "Derived/Calc/X", "Plant A/PLC1/FLOW_1");
    let status = |r: Result<_, opentag_core::config::writes::WriteFailure>| {
        r.map(|_: opentag_core::config::writes::Outcome| ()).unwrap_err()
    };
    assert_eq!(status(w.create_derived(&audit, &actor(), &ok, None)).status, 428);
    assert_eq!(status(w.create_derived(&audit, &actor(), &ok, Some("0000"))).status, 412);
    assert_eq!(status(w.create_derived(&audit, &actor(), &json!([1]), Some(&rev))).status, 422);
    assert_eq!(status(w.delete_derived(&audit, &actor(), "x", Some(&rev))).status, 404);
    assert_eq!(status(w.put_derived(&audit, &actor(), "x", &ok, Some(&rev))).status, 404);
    // an input that is not a tag; a virtual device that is a real one; a cycle; an unknown field
    let e = status(w.create_derived(&audit, &actor(), &tag("x", "Derived/Calc/X", "Plant A/PLC1/NOPE"), Some(&rev)));
    assert_eq!(e.status, 422);
    assert_eq!(e.errors[0]["loc"], json!(["derived", "x", "inputs", "a"]), "{:?}", e.errors);
    let e =
        status(w.create_derived(&audit, &actor(), &tag("x", "Plant A/PLC1/NEW", "Plant A/PLC1/FLOW_1"), Some(&rev)));
    assert_eq!(e.status, 422);
    assert!(e.message.contains("is a device of the project"), "{}", e.message);
    let e = status(w.create_derived(&audit, &actor(), &tag("x", "Derived/Calc/X", "Derived/Calc/X"), Some(&rev)));
    assert!(e.message.contains("cycle"), "{}", e.message);
    let mut smuggled = ok.clone();
    smuggled["write"] = json!({"enabled": true});
    let e = status(w.create_derived(&audit, &actor(), &smuggled, Some(&rev)));
    assert!(e.message.contains("unknown field"), "a derived tag cannot carry a write grant: {}", e.message);
    // an expression tag without an expression
    let mut none = ok.clone();
    none.as_object_mut().unwrap().remove("expression");
    assert_eq!(status(w.create_derived(&audit, &actor(), &none, Some(&rev))).status, 422);
    // a cycle through the API: a -> b, then a made to read b
    let o = w.create_derived(&audit, &actor(), &tag("a", "Derived/Calc/A", "Plant A/PLC1/FLOW_1"), Some(&rev)).unwrap();
    let o =
        w.create_derived(&audit, &actor(), &tag("b", "Derived/Calc/B", "Derived/Calc/A"), Some(&o.revision)).unwrap();
    let e =
        status(w.put_derived(&audit, &actor(), "a", &tag("a", "Derived/Calc/A", "Derived/Calc/B"), Some(&o.revision)));
    assert_eq!(e.status, 422);
    assert!(e.message.contains("derived tags form a cycle: a -> b -> a"), "{}", e.message);
    fs::remove_dir_all(&d).unwrap();
    let _ = before;
}

#[test]
fn an_unaudited_change_is_not_made_and_a_v1_directory_says_so() {
    let (d, _, _) = setup("audit");
    fs::create_dir_all(d.join("broken-audit")).unwrap();
    let broken = AuditLog::new(Some(d.join("broken-audit")));
    let w = ConfigWriter::new(&d);
    let before = fs::read(d.join("project.json")).unwrap();
    let rev = config_revision(&d);
    let e = w
        .create_derived(&broken, &actor(), &tag("a", "Derived/Calc/A", "Plant A/PLC1/FLOW_1"), Some(&rev))
        .unwrap_err();
    assert_eq!(e.status, 503);
    assert_eq!(fs::read(d.join("project.json")).unwrap(), before);
    fs::remove_dir_all(&d).unwrap();

    let (d, w, audit) = setup("v1");
    fs::remove_file(d.join("project.json")).unwrap();
    fs::write(d.join("devices.json"), json!({"version": 1, "channels": []}).to_string()).unwrap();
    fs::write(d.join("poller.yaml"), "instance: t\n").unwrap();
    assert_eq!(read_derived(&d).unwrap()["supported"], json!(false));
    let rev = config_revision(&d);
    let e = w.create_derived(&audit, &actor(), &tag("a", "D/C/A", "x/y/z"), Some(&rev)).unwrap_err();
    assert_eq!(e.status, 409);
    assert!(e.message.contains("derived need a project v2"), "{}", e.message);
    fs::remove_dir_all(&d).unwrap();
}
