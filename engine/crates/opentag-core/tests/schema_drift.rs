//! Drift test for the frozen configuration schemas (`schema/*.json`).
//!
//! The schemas are committed files, edited by hand together with the Rust models (D-157). These tests fail
//! when the two disagree: every valid conformance fixture is loaded by the Rust models and serialized
//! again, and the result is checked against the committed schema. A key the Rust models write that the
//! schema does not list (the schema forbids additional properties), a `required` key the Rust models do not write, or a
//! value the schema's `enum` does not have, is a drift. So are lists of dtypes or drivers that differ, and a difference
//! between the two schemas of a node's settings. Not compared: types, ranges, defaults and what no fixture uses.

mod common;

use std::path::{Path, PathBuf};

use common::repo;
use opentag_core::config::loader::from_json;
use opentag_core::config::{DType, DevicesFile, PollerConfig, ProjectV2, KNOWN_DRIVERS};
use serde_json::Value;

fn read(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())))
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// `schema/<document>.schema.json` for a conformance fixture's `document`.
fn schema_file(document: &str) -> String {
    format!("schema/{document}.schema.json")
}

fn resolve<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    match node.get("$ref").and_then(Value::as_str) {
        Some(r) => r
            .strip_prefix("#/")
            .and_then(|p| p.split('/').try_fold(root, |v, k| v.get(k)))
            .unwrap_or_else(|| panic!("unresolvable $ref {r}")),
        None => node,
    }
}

/// Differences between a serialized value and its schema node, as readable lines.
fn check(root: &Value, node: &Value, value: &Value, at: &str, out: &mut Vec<String>) {
    let node = resolve(root, node);
    for key in ["anyOf", "oneOf"] {
        if let Some(alts) = node.get(key).and_then(Value::as_array) {
            let attempts: Vec<Vec<String>> = alts
                .iter()
                .map(|alt| {
                    let mut o = Vec::new();
                    check(root, alt, value, at, &mut o);
                    o
                })
                .collect();
            if !attempts.iter().any(Vec::is_empty) {
                out.extend(attempts.into_iter().next().unwrap_or_default());
            }
            return;
        }
    }
    if let Some(allowed) = node.get("enum").and_then(Value::as_array).filter(|allowed| !allowed.contains(value)) {
        out.push(format!("{at}: Rust writes {value}, the schema allows only {}", Value::from(allowed.clone())));
    }
    match (node.get("type").and_then(Value::as_str), value) {
        (Some("null"), Value::Null) => {}
        (Some("null"), _) => out.push(format!("{at}: schema says null, Rust wrote {value}")),
        (_, Value::Object(map)) => {
            if let Some(props) = node.get("properties").and_then(Value::as_object) {
                for (k, v) in map {
                    match props.get(k) {
                        Some(sub) => check(root, sub, v, &format!("{at}.{k}"), out),
                        None => out.push(format!("{at}: Rust writes `{k}`, the schema has no such property")),
                    }
                }
                for k in node.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
                {
                    if !map.contains_key(k) {
                        out.push(format!("{at}: the schema requires `{k}`, Rust does not write it"));
                    }
                }
            } else if let Some(extra) = node.get("additionalProperties").filter(|a| a.is_object()) {
                for (k, v) in map {
                    check(root, extra, v, &format!("{at}.{k}"), out);
                }
            }
        }
        (_, Value::Array(items)) => {
            if let Some(item_schema) = node.get("items") {
                for (i, v) in items.iter().enumerate() {
                    check(root, item_schema, v, &format!("{at}[{i}]"), out);
                }
            }
        }
        _ => {}
    }
}

/// Load `data` through the Rust model of `document` and write it out again.
fn through_rust(document: &str, data: Value) -> Result<Value, String> {
    let json = |r: Result<Value, serde_json::Error>| r.map_err(|e| e.to_string());
    match document {
        "devices" => json(serde_json::to_value(from_json::<DevicesFile>(data)?)),
        "project" => json(serde_json::to_value(from_json::<ProjectV2>(data)?)),
        "poller" | "node" => json(serde_json::to_value(from_json::<PollerConfig>(data)?)),
        other => panic!("fixture document {other:?} has no Rust model: add it here"),
    }
}

#[test]
fn the_frozen_schemas_exist_and_say_what_they_are() {
    for doc in ["devices", "project", "poller", "node"] {
        let schema = read(&repo(&schema_file(doc)));
        assert!(schema.get("$id").is_some() && schema.get("version").is_some(), "{doc}: no $id or version");
        assert_eq!(schema["additionalProperties"], false, "{doc}: unknown keys must be refused");
    }
}

/// `poller.schema.json` is `node.schema.json` under its older name (`schema/README.md`).
#[test]
fn the_two_schemas_of_the_settings_of_a_node_are_the_same() {
    let [node, poller] = ["node", "poller"].map(|document| {
        let mut schema = read(&repo(&schema_file(document)));
        for own in ["$id", "title", "description"] {
            schema.as_object_mut().expect("a schema is an object").shift_remove(own);
        }
        schema
    });
    let (node, poller) = (node.as_object().unwrap(), poller.as_object().unwrap());
    assert!(node.keys().eq(poller.keys()));
    for (key, of_node) in node {
        let of_poller = &poller[key];
        let differ: std::collections::BTreeSet<&String> = match (of_node.as_object(), of_poller.as_object()) {
            (Some(a), Some(b)) => a.keys().chain(b.keys()).filter(|k| a.get(*k) != b.get(*k)).collect(),
            _ => (of_node != of_poller).then_some(key).into_iter().collect(),
        };
        assert!(
            differ.is_empty(),
            "{key}: {differ:?} in node.schema.json and poller.schema.json: change the two together"
        );
    }
}

#[test]
fn what_the_rust_models_write_matches_the_frozen_schemas() {
    let dir = repo("tests/conformance/config/valid");
    let mut fixtures: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("fixtures")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    fixtures.sort();
    assert!(fixtures.len() >= 10, "the conformance fixtures are missing");
    let mut drift = Vec::new();
    for path in fixtures {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let fx = read(&path);
        let document = fx["document"].as_str().expect("document");
        let written = through_rust(document, fx["data"].clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
        let schema = read(&repo(&schema_file(document)));
        let mut found = Vec::new();
        check(&schema, &schema, &written, "$", &mut found);
        drift.extend(found.into_iter().map(|l| format!("{name} ({document}): {l}")));
    }
    drift.sort();
    drift.dedup();
    assert!(drift.is_empty(), "the Rust models and schema/*.json disagree (edit both):\n{}", drift.join("\n"));
}

/// Every `enum` below `v` that has all of `members`, with where it is.
fn enums_with(v: &Value, members: &[&str], at: &str, found: &mut Vec<(String, Vec<String>)>) {
    match v {
        Value::Object(o) => {
            if let Some(Value::Array(items)) = o.get("enum") {
                let names: Vec<String> = items.iter().filter_map(|i| i.as_str().map(str::to_string)).collect();
                if members.iter().all(|m| names.iter().any(|n| n == m)) {
                    found.push((at.to_string(), names));
                }
            }
            for (k, child) in o {
                enums_with(child, members, &format!("{at}/{k}"), found);
            }
        }
        Value::Array(a) => a.iter().enumerate().for_each(|(i, c)| enums_with(c, members, &format!("{at}/{i}"), found)),
        _ => {}
    }
}

/// Every enum of `files` that has all of `members` is `want`, in the same order. Returns how many there are.
fn assert_enums(files: &[&str], members: &[&str], want: &[&str]) -> usize {
    let mut seen = 0;
    for file in files {
        let mut found = Vec::new();
        enums_with(&read(&repo(file)), members, file, &mut found);
        assert!(!found.is_empty(), "{file} has no list with {members:?}");
        for (at, names) in found {
            assert_eq!(names, want, "{at}");
            seen += 1;
        }
    }
    seen
}

/// Every list of dtypes in the schemas is the list the Rust models accept (`DType::ALL`), in the same order: a dtype
/// added to the code and not to a schema, or the other way round, is a drift (D-470).
#[test]
fn every_dtype_enum_in_the_schemas_is_the_models_list() {
    let files = ["schema/devices.schema.json", "schema/project.schema.json"];
    let seen = assert_enums(&files, &["float64", "uint16"], &DType::ALL.map(|d| d.as_str()));
    assert!(seen >= 3, "{seen}");
}

/// The same for the drivers: every list of them, in the API contract too, is the driver table (`config/drivers.rs`).
#[test]
fn every_driver_enum_in_the_schemas_is_the_driver_table() {
    let files = ["schema/devices.schema.json", "schema/project.schema.json", "api/openapi.json"];
    let seen = assert_enums(&files, &["modbus_tcp", "simulator"], &KNOWN_DRIVERS);
    assert!(seen >= 6, "{seen}");
}
