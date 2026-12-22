//! What a group's switch and scan rate do to the tags below it (D-511, D-512): the engine reads the tags as if each
//! said it itself, and the planner's scan classes follow.

use std::fs;

use opentag_core::config::load_config;
use serde_json::{json, Value};

fn project(groups: Value, tags: Value, device: Value, extra: Value) -> Value {
    let mut dev = json!({"id": "Plant A/PLC1", "channel": "Plant A", "name": "PLC1", "driver": "simulator",
                         "host": "192.0.2.1", "port": 502, "scan_ms": 1000, "min_scan_ms": 100,
                         "tags": tags, "groups": groups});
    for (k, v) in device.as_object().unwrap() {
        dev[k] = v.clone();
    }
    let mut p = json!({"version": 2, "revision": 1, "channels": [{"name": "Plant A", "devices": [dev]}]});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    p
}

fn tag(name: &str, scan: Option<i64>) -> Value {
    let mut t = json!({"name": name, "address": "1", "dtype": "int16"});
    if let Some(s) = scan {
        t["scan_ms"] = json!(s);
    }
    t
}

fn load(name: &str, p: &Value) -> Result<opentag_core::config::LoadedConfig, String> {
    let d = std::env::temp_dir().join(format!("opentag-group-effect-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("project.json"), p.to_string()).unwrap();
    let r = load_config(&d).map_err(|e| e.to_string());
    fs::remove_dir_all(&d).unwrap();
    r
}

fn rates(cfg: &opentag_core::config::LoadedConfig) -> Vec<(String, i64)> {
    let dev = &cfg.channels[0].devices[0];
    dev.tags.iter().map(|t| (t.name.clone(), dev.effective_rate_ms(t))).collect()
}

#[test]
fn a_tag_takes_its_own_rate_else_the_nearest_group_that_sets_one_else_the_device() {
    let tags = json!([
        tag("Own.Inner.T", Some(300)),  // the tag's own rate wins over both groups
        tag("Own.Inner.U", None),       // the inner group
        tag("Own.Other", None),         // the outer group
        tag("Own.Inner.Deep.V", None),  // a group below the inner one that sets nothing: still the inner one
        tag("Own.Inner.Zero", Some(0)), // 0 is "none", as for a tag today
        tag("Bare", None),              // no group: the device
        tag("Plain.W", None),           // a group with no rate: the device
    ]);
    let groups = json!([
        {"path": "Own", "scan_ms": 2000},
        {"path": "Own.Inner", "scan_ms": 500},
        {"path": "Own.Inner.Deep"},
        {"path": "Plain"}
    ]);
    let cfg = load("rates", &project(groups, tags, json!({}), json!({}))).unwrap();
    let got: std::collections::HashMap<String, i64> = rates(&cfg).into_iter().collect();
    assert_eq!(got["Own.Inner.T"], 300);
    assert_eq!(got["Own.Inner.U"], 500);
    assert_eq!(got["Own.Other"], 2000);
    assert_eq!(got["Own.Inner.Deep.V"], 500);
    assert_eq!(got["Own.Inner.Zero"], 500);
    assert_eq!(got["Bare"], 1000);
    assert_eq!(got["Plain.W"], 1000);
    // the planner's scan classes are the effective rates
    let classes: Vec<i64> = cfg.channels[0].devices[0].rate_groups().iter().map(|(r, _)| *r).collect();
    assert_eq!(classes, [300, 500, 1000, 2000]);
}

#[test]
fn the_device_minimum_still_raises_a_group_rate_as_it_does_a_tags() {
    let cfg = load(
        "min",
        &project(
            json!([{"path": "G", "scan_ms": 50}]),
            json!([tag("G.A", None), tag("B", Some(50))]),
            json!({}),
            json!({}),
        ),
    )
    .unwrap();
    assert_eq!(rates(&cfg), [("G.A".to_string(), 100), ("B".to_string(), 100)]);
}

#[test]
fn a_disabled_group_disables_every_tag_below_it_and_only_those() {
    let tags = json!([
        tag("Off.A", None),
        tag("Off.In.B", None),
        tag("On.C", None),
        tag("D", None),
        tag("Mixed.E", None),
        tag("Mixed.Sub.F", None)
    ]);
    // an enabled group below a disabled one does not switch it back on; a disabled group below an enabled one switches only its own
    let groups = json!([
        {"path": "Off", "enabled": false},
        {"path": "Off.In", "enabled": true},
        {"path": "On", "enabled": true},
        {"path": "Mixed.Sub", "enabled": false}
    ]);
    let cfg = load("switch", &project(groups, tags, json!({}), json!({}))).unwrap();
    let dev = &cfg.channels[0].devices[0];
    let on: Vec<&str> = dev.tags.iter().filter(|t| t.enabled).map(|t| t.name.as_str()).collect();
    assert_eq!(on, ["On.C", "D", "Mixed.E"]);
    // exactly what a tag with its own `enabled: false` is: it is not in any scan class
    let planned: usize = dev.rate_groups().iter().map(|(_, t)| t.len()).sum();
    assert_eq!(planned, 3);
    // the group objects are still on the device (the OPC UA folders of a disabled group stay as they were)
    assert_eq!(dev.groups.len(), 4);
}

#[test]
fn a_reference_to_a_tag_in_a_disabled_group_is_what_a_reference_to_a_disabled_tag_is() {
    let extra = json!({"derived": [{"id": "d1", "path": "Derived/Calc/A", "dtype": "float64",
                                    "inputs": {"a": "Plant A/PLC1/Off.A"}, "expression": "a"}]});
    let tags = json!([tag("Off.A", None)]);
    let by_group = project(json!([{"path": "Off", "enabled": false}]), tags.clone(), json!({}), extra.clone());
    let e_group = load("ref-group", &by_group).unwrap_err();
    let mut own = tags.clone();
    own[0]["enabled"] = json!(false);
    let e_tag = load("ref-tag", &project(json!([]), own, json!({}), extra)).unwrap_err();
    assert_eq!(e_group, e_tag, "the same refusal, word for word");
    assert!(e_group.contains("is not a tag of the project"), "{e_group}");
}

#[test]
fn a_write_grant_under_a_disabled_group_is_refused_like_one_on_a_disabled_tag() {
    let mut t = tag("Off.SP", None);
    t["write"] = json!({"roles": ["operator"], "interfaces": ["rest"], "min": 0, "max": 85, "max_step": 10,
                        "max_per_minute": 6, "confirm": "single", "read_back": true});
    let p = project(
        json!([{"path": "Off", "enabled": false}]),
        json!([t]),
        json!({"driver": "modbus_tcp", "writes": {"enabled": true, "identity": {"vendor": "ACME", "serial": "1"}}}),
        json!({}),
    );
    let e = load("grant", &p).unwrap_err();
    assert!(e.contains("only an enabled tag can be written") && e.contains("tag group 'Off' is disabled"), "{e}");
}

#[test]
fn a_negative_group_rate_is_refused_and_zero_is_none() {
    let e =
        load("neg", &project(json!([{"path": "G", "scan_ms": -5}]), json!([tag("G.A", None)]), json!({}), json!({})))
            .unwrap_err();
    assert!(e.contains("a scan rate cannot be negative (got -5)"), "{e}");
    let cfg =
        load("zero", &project(json!([{"path": "G", "scan_ms": 0}]), json!([tag("G.A", None)]), json!({}), json!({})))
            .unwrap();
    assert_eq!(rates(&cfg), [("G.A".to_string(), 1000)]);
}

#[test]
fn a_project_without_group_switches_is_read_exactly_as_before() {
    let cfg = load(
        "plain",
        &project(
            json!([{"path": "G", "description": "x"}]),
            json!([tag("G.A", Some(250)), tag("B", None)]),
            json!({}),
            json!({}),
        ),
    )
    .unwrap();
    assert_eq!(rates(&cfg), [("G.A".to_string(), 250), ("B".to_string(), 1000)]);
    assert!(cfg.channels[0].devices[0].tags.iter().all(|t| t.enabled));
    let dev = &cfg.channels[0].devices[0];
    assert_eq!(dev.tags[1].scan_ms, None, "a tag that gets no rate from a group is not touched");
}
