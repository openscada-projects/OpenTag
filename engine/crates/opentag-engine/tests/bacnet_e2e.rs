//! BACnet/IP end to end: `check` plans with no device there, a real `opentag-engine run` reads the testkit's
//! device (polled and COV tags), the REST routes browse it and generate tags with the device's names,
//! descriptions and units, and nothing but reads and subscriptions reaches the device.

use std::time::{Duration, Instant};

use opentag_bacnet::names;
use opentag_bacnet::{BacValue, ObjectId};
use opentag_testkit::{BacnetOptions, BacnetSim};
use serde_json::{json, Value};

mod common;
use common::Node;

const DEV: &str = "BMS/AHU1";

/// The node with these channels as its project (and the harness's `node.yaml` without its `writes:` section).
fn project_node(name: &str, devices: Value) -> Node {
    let node = Node::prepare(name, json!({"version": 2, "revision": 1, "name": "x", "channels": []}), false);
    let cfg = node.dir.join("cfg");
    let yaml = std::fs::read_to_string(cfg.join("node.yaml")).unwrap();
    let yaml: String = yaml.lines().take_while(|l| !l.starts_with("writes:")).map(|l| format!("{l}\n")).collect();
    std::fs::write(cfg.join("node.yaml"), yaml).unwrap();
    std::fs::write(
        cfg.join("project.json"),
        json!({"version": 2, "revision": 1, "name": "x", "channels": devices}).to_string(),
    )
    .unwrap();
    node
}

fn device(id: &str, host: &str, port: u16, tags: Value) -> Value {
    let (channel, name) = id.split_once('/').unwrap();
    json!({"id": id, "channel": channel, "name": name, "driver": "bacnet_ip", "host": host, "port": port,
           "params": {"device_instance": 1234}, "scan_ms": 200, "min_scan_ms": 100, "timeout_ms": 500, "retries": 0,
           "tags": tags})
}

fn tag(name: &str, address: &str, dtype: &str) -> Value {
    json!({"name": name, "address": address, "dtype": dtype})
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !ok() {
        assert!(t0.elapsed() < Duration::from_secs(30), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn run(node: &Node, args: &[&str]) -> (bool, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_opentag-engine"))
        .args(args)
        .arg("--config")
        .arg(node.dir.join("cfg"))
        .current_dir(&node.dir)
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// `check` is pure: the device's address is a documentation network nothing answers on.
#[test]
fn check_plans_a_bacnet_device_without_a_socket() {
    let tags = json!([
        tag("t", "AI:1", "float32"),
        tag("u", "AI:2", "float32"),
        tag("on", "BinaryValue.2.PresentValue COV", "bool"),
        tag("bad", "AV:1 PRIORITY 8", "float32"),
    ]);
    let node =
        project_node("bacnet-check", json!([{"name": "BMS", "devices": [device(DEV, "192.0.2.77", 47808, tags)]}]));
    let started = Instant::now();
    let (_, text) = run(&node, &["check", "--verbose"]);
    assert!(started.elapsed() < Duration::from_secs(10), "{text}");
    assert!(text.contains("RPM AI:1..2 (2 objects, 4 properties)"), "{text}");
    assert!(text.contains("COV BV:2"), "{text}");
    assert!(text.contains("PRIORITY and RELINQUISH are write modifiers"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_engine_reads_and_browses_a_bacnet_device_and_only_reads() {
    let sim = BacnetSim::start(BacnetOptions::default()).await.unwrap();
    sim.analog(names::ANALOG_INPUT, 1, "ZoneTemp", 21.5, 62);
    sim.analog(names::ANALOG_VALUE, 3, "Setpoint", 19.0, 62);
    sim.binary(names::BINARY_VALUE, 2, "Enable", true);
    sim.multistate(names::MULTI_STATE_VALUE, 4, "Season", 3, &["Spring", "Summer", "Autumn"]);
    let tags = json!([tag("Temp", "AI:1", "float32"), tag("Enable", "BV:2 COV", "bool")]);
    let mut node =
        project_node("bacnet-e2e", json!([{"name": "BMS", "devices": [device(DEV, "127.0.0.1", sim.port(), tags)]}]));
    node.start();
    wait_for("the first read", || node.value(DEV, "Temp") == json!(21.5) && node.value(DEV, "Enable") == json!(true));

    // a polled change and a notified one
    sim.present_value(ObjectId::new(names::ANALOG_INPUT, 1), BacValue::Real(23.0));
    sim.present_value(ObjectId::new(names::BINARY_VALUE, 2), BacValue::Enumerated(0));
    wait_for("the changes", || node.value(DEV, "Temp") == json!(23.0) && node.value(DEV, "Enable") == json!(false));
    assert_eq!(sim.counters().subscribe, 1, "one subscription, no re-subscribing every scan");

    // browse: folders, then a folder's objects with names, descriptions and units
    let (st, root) = node.http("GET", &format!("/api/v1/devices/{DEV}/browse"), "ada", None);
    assert_eq!(st, 200, "{root}");
    let folders: Vec<&str> = root["nodes"].as_array().unwrap().iter().map(|n| n["name"].as_str().unwrap()).collect();
    assert_eq!(folders, ["AnalogInput", "AnalogValue", "BinaryValue", "MultiStateValue"]);
    let (st, all) = node.http("POST", &format!("/api/v1/devices/{DEV}/browse"), "ada", Some(&json!({"depth": 8})));
    assert_eq!(st, 200, "{all}");
    let found: Vec<Value> = all["nodes"].as_array().unwrap().iter().filter(|n| n["kind"] == "tag").cloned().collect();
    let temp = found.iter().find(|n| n["address"] == "AI:1").unwrap();
    assert_eq!(
        (&temp["name"], &temp["dtype"], &temp["description"]),
        (&json!("ZoneTemp"), &json!("float32"), &json!("ZoneTemp description [°C]"))
    );
    assert_eq!(temp["tag"], "Temp", "the device has a tag at this address");
    // the wizard browses a device that is not saved
    let unsaved = device("New/AHU", "127.0.0.1", sim.port(), json!([]));
    let (st, u) = node.http("POST", "/api/v1/devices/browse", "ada", Some(&json!({"device": unsaved})));
    assert_eq!(st, 200, "{u}");

    // generate tags as the browse dialog does, then read them after a reload
    let tags: Vec<Value> = found
        .iter()
        .map(|n| {
            let mut t = json!({"name": n["name"], "address": n["address"], "dtype": n["dtype"]});
            if !n["description"].is_null() {
                t["description"] = n["description"].clone();
            }
            t
        })
        .collect();
    let path = format!("/api/v1/devices/{DEV}/tags:generate");
    let (st, dry) = node.http("POST", &path, "ada", Some(&json!({"tags": tags, "on_duplicate": "skip"})));
    assert_eq!((st, &dry["summary"]["invalid"]), (200, &json!(0)), "{dry}");
    let rev = format!("\"{}\"", dry["revision"].as_str().unwrap());
    let (st, done) = node
        .try_http(
            "POST",
            &path,
            Some("ada"),
            &[("If-Match", rev)],
            Some(&json!({"tags": tags, "on_duplicate": "skip", "dry_run": false})),
        )
        .unwrap();
    assert_eq!(st, 200, "{done}");
    assert_eq!(node.http("POST", "/api/v1/reload", "ada", None).0, 200);
    wait_for("the generated tags", || {
        node.value(DEV, "Season") == json!(3) && node.value(DEV, "Setpoint") == json!(19.0)
    });
    let (_, list) = node.http("GET", &format!("/api/v1/devices/{DEV}/tags"), "vera", None);
    let season = list["tags"].as_array().unwrap().iter().find(|t| t["name"] == "ZoneTemp").unwrap();
    assert_eq!(season["description"], "ZoneTemp description [°C]");
    node.stop();

    // the command line
    let (ok, read) = run(&node, &["read", DEV]);
    assert!(ok && read.contains("23.0"), "{read}");
    let (ok, identity) = run(&node, &["identity", DEV]);
    assert!(ok && identity.contains("opentag testkit"), "{identity}");

    let c = sim.counters();
    assert_eq!(c.other_services, 0, "only reads and subscriptions: {c:?}");
}
