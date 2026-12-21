//! Alarms against a **real** `opentag-engine run` (docs/spec/alarms.md): simulator values cross limits; the REST API,
//! the event log and the MQTT messages (read from the store-and-forward outbox: the broker address is closed) show it;
//! an operator acknowledges; the process is killed and started again and the alarms are as they were. Simulator devices
//! only; nothing here can reach a PLC.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

mod common;
use common::Node;

const STATE: &str = "opentag/sim/s1/alarms/state";
const EVENT: &str = "opentag/sim/s1/alarms/event";

fn project() -> Value {
    let tags = json!([
        // 90 for two seconds, 10 for two seconds
        {"name": "LEVEL", "address": "SQUARE(4000, 10, 90)", "dtype": "float32"},
        {"name": "STUCK", "address": "CONST(99)", "dtype": "float32"},
        // 100 units a second
        {"name": "FILL", "address": "RAMP(10, 0, 1000000)", "dtype": "float32"},
    ]);
    json!({"version": 2, "revision": 1, "name": "alarms-e2e",
    "channels": [{"name": "Sim", "devices": [{"id": "Sim/S1", "channel": "Sim", "name": "S1", "driver": "simulator",
        "host": "sim", "port": 0, "scan_ms": 200, "min_scan_ms": 200,
        "publish": {"sub_device_id": "SIM_S1", "env": "test", "interval_ms": 500}, "tags": tags}]}],
    "derived": [{"id": "twice", "path": "Derived/Calc/Twice", "dtype": "float64", "inputs": {"s": "Sim/S1/STUCK"},
                 "expression": "s * 2"}],
    "alarms": [
        {"id": "level", "tag": "Sim/S1/LEVEL", "type": "limit", "limits": {"hi": {"value": 80, "message": "Level high"},
         "lo": {"value": 20}}, "deadband": 1},
        {"id": "stuck", "tag": "Sim/S1/STUCK", "type": "limit", "limits": {"hihi": {"value": 95}}},
        {"id": "fill", "tag": "Sim/S1/FILL", "type": "rate_of_change", "rate": 50, "direction": "rise",
         "window_ms": 1000},
        {"id": "double", "tag": "Derived/Calc/Twice", "type": "limit", "limits": {"hi": {"value": 150}},
         "on_delay_ms": 500},
    ]})
}

fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < Duration::from_secs(45), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn get(n: &Node, path: &str) -> Value {
    let (code, body) = n.http("GET", path, "vera", None);
    assert_eq!(code, 200, "{path}: {body}");
    body
}

fn standing(n: &Node, key: &str) -> Option<Value> {
    get(n, "/api/v1/alarms")["items"].as_array().unwrap().iter().find(|a| a["key"] == key).cloned()
}

fn history(n: &Node, key: &str) -> Vec<String> {
    let path = format!("/api/v1/alarms/history?limit=1000&key={key}");
    let mut events: Vec<String> =
        get(n, &path)["items"].as_array().unwrap().iter().map(|r| r["event"].as_str().unwrap().to_string()).collect();
    events.reverse();
    events
}

/// What the engine queued for the broker: `(topic, body, retain)`, read with the engine's own outbox type from a copy
/// of the file.
fn outbox(n: &Node) -> Vec<(String, Value, bool)> {
    let copy = n.dir.join("saf-read.sqlite");
    let src = n.dir.join("saf.sqlite");
    for ext in ["", "-wal", "-shm"] {
        let from = format!("{}{ext}", src.display());
        let to = format!("{}{ext}", copy.display());
        let _ = std::fs::remove_file(&to);
        if std::path::Path::new(&from).exists() {
            let _ = std::fs::copy(&from, &to);
        }
    }
    let Ok(saf) = opentag_north::saf::StoreAndForward::open(&copy, 256 << 20) else { return Vec::new() };
    saf.peek(100_000)
        .map(|all| {
            all.into_iter()
                .filter(|m| m.topic.contains("/alarms/"))
                .filter_map(|m| serde_json::from_slice(&m.payload).ok().map(|v| (m.topic, v, m.retain)))
                .collect()
        })
        .unwrap_or_default()
}

fn events_of(messages: &[(String, Value, bool)], id: &str) -> Vec<Value> {
    messages.iter().filter(|m| m.0 == EVENT && m.1["Alarm"]["Id"] == id).map(|m| m.1.clone()).collect()
}

fn newest_state(messages: &[(String, Value, bool)]) -> Option<Value> {
    messages.iter().rev().find(|m| m.0 == STATE).map(|m| {
        assert!(m.2, "the state topic is retained");
        m.1.clone()
    })
}

#[test]
fn alarms_follow_simulator_values_and_survive_a_killed_engine() {
    let mut n = Node::with_project("alarms", project(), false);

    // the constant, the derived tag (after its delay) and the ramp raise; the square wave raises and clears
    until("the standing alarms", || ["stuck:hihi", "double:hi", "fill:rate"].iter().all(|k| standing(&n, k).is_some()));
    until("the square wave to cross both limits twice", || {
        let hi = history(&n, "level:hi");
        let lo = history(&n, "level:lo");
        hi.iter().filter(|e| *e == "cleared").count() >= 2 && lo.iter().any(|e| e == "activated")
    });
    assert_eq!(history(&n, "level:hi")[..3], ["activated", "cleared", "activated"]);
    let stuck = standing(&n, "stuck:hihi").unwrap();
    assert_eq!(
        (&stuck["state"], &stuck["severity"], &stuck["priority"], &stuck["value"], &stuck["occurrence"]),
        (&json!("active"), &json!(900), &json!("critical"), &json!(99.0), &json!(1)),
        "{stuck}"
    );
    assert_eq!(standing(&n, "double:hi").unwrap()["value"], json!(198.0));

    // the events are in the engine's event log
    let log = get(&n, "/api/v1/events?source=alarm&limit=500");
    let activated: Vec<(&str, &Value)> = log["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == "alarm.activated")
        .map(|e| (e["alarm"].as_str().unwrap(), &e["alarm_severity"]))
        .collect();
    // every activation is written: the log's flood control does not drop alarms
    assert!(activated.contains(&("stuck:hihi", &json!(900))), "{log}");
    assert!(activated.iter().filter(|(k, _)| k.starts_with("level:")).count() >= 2, "{log}");

    // MQTT: events and the retained state, in the SubDevice envelope
    until("the alarm messages in the outbox", || {
        let m = outbox(&n);
        events_of(&m, "level:hi").iter().any(|e| e["Alarm"]["Event"] == "cleared")
            && newest_state(&m).is_some_and(|s| s["Alarms"].as_array().unwrap().iter().any(|a| a["Id"] == "stuck:hihi"))
    });
    let messages = outbox(&n);
    let first = &events_of(&messages, "level:hi")[0];
    assert_eq!(
        (&first["SubDeviceId"], &first["Env"], &first["isSecure"], &first["Alarm"]["Event"], &first["Alarm"]["Tag"]),
        (&json!("SIM_S1"), &json!("test"), &json!(false), &json!("activated"), &json!("LEVEL")),
        "{first}"
    );
    assert_eq!((&first["Alarm"]["Value"], &first["Alarm"]["Message"]), (&json!(90.0), &json!("Level high")));
    let seqs: Vec<i64> =
        messages.iter().filter(|m| m.0 == EVENT).map(|m| m.1["Alarm"]["Seq"].as_i64().unwrap()).collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "events are queued in order, once: {seqs:?}");
    assert!(
        messages.iter().any(|m| m.0 == "opentag/derived/calc/alarms/event" && m.1["Alarm"]["Id"] == "double:hi"),
        "the derived tag's alarm is published under its virtual device"
    );

    // acknowledgement: not by a viewer; by an operator, into the audit log
    assert_eq!(n.http("POST", "/api/v1/alarms/stuck:hihi/ack", "vera", None).0, 403);
    let (code, acked) = n.http("POST", "/api/v1/alarms/stuck:hihi/ack", "olga", Some(&json!({"comment": "known"})));
    assert_eq!(code, 200, "{acked}");
    assert_eq!((&acked["state"], &acked["ack_by"]), (&json!("acknowledged"), &json!("olga")));
    let line = n.audit_lines().into_iter().find(|l| l["action"] == "alarm.ack").expect("an audit line");
    assert_eq!((&line["who"], &line["target"]), (&json!("olga"), &json!("stuck:hihi")));
    assert!(n.audit_verify(), "the audit chain holds");
    until("the acknowledgement on the state topic", || {
        newest_state(&outbox(&n)).is_some_and(|s| {
            s["Alarms"].as_array().unwrap().iter().any(|a| a["Id"] == "stuck:hihi" && a["AckBy"] == "olga")
        })
    });

    // kill the process (no shutdown) and start it again: state, occurrence, times and acknowledgement are as they were
    let before = standing(&n, "stuck:hihi").unwrap();
    let double = standing(&n, "double:hi").unwrap();
    n.stop();
    n.start();
    until("the values to be read again", || n.value("Sim/S1", "STUCK") == json!(99.0));
    until("the square wave after the restart", || history(&n, "level:hi").len() >= 6);
    assert_eq!(standing(&n, "stuck:hihi").unwrap(), before, "unchanged by the restart");
    assert_eq!(standing(&n, "double:hi").unwrap()["active_since"], double["active_since"]);
    assert_eq!(history(&n, "stuck:hihi"), ["activated", "acknowledged"], "not raised a second time");
    assert_eq!(history(&n, "double:hi"), ["activated"]);

    // removing a definition and reloading drops its alarm, and the retained state follows
    let rev = get(&n, "/api/v1/alarms/definitions")["revision"].as_str().unwrap().to_string();
    let (code, gone) =
        n.try_http("DELETE", "/api/v1/alarms/definitions/stuck", Some("ada"), &[("If-Match", rev)], None).unwrap();
    assert_eq!(code, 200, "{gone}");
    assert_eq!(n.http("POST", "/api/v1/reload", "ada", None).0, 200);
    until("the alarm to be dropped", || standing(&n, "stuck:hihi").is_none());
    assert_eq!(history(&n, "stuck:hihi"), ["activated", "acknowledged", "removed"]);
    until("the state without it", || {
        newest_state(&outbox(&n))
            .is_some_and(|s| s["Alarms"].as_array().unwrap().iter().all(|a| a["Id"] != "stuck:hihi"))
    });
    // the task of the new configuration still evaluates
    let seen = history(&n, "level:hi").len();
    until("alarms after the reload", || history(&n, "level:hi").len() > seen);
    n.stop();
}
