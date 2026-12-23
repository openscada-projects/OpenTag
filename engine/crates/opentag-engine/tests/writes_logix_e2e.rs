//! The write path on the wire for a Logix controller (RFC 0002 phase 1, step 6): a real `opentag-engine run` polls a small
//! ControlLogix simulator through a counting proxy, and writes go through the REST routes. The proxy counts every CIP
//! service, so "no write frame" is measured on the wire: with any single layer off, no Write Tag (0x4D) reaches the
//! simulator; with all of them on, exactly the granted ones do. The device identity is pinned to the controller's real
//! one (product name and revision). Loopback only. Left out of a build without the
//! feature `writes`, which is on by default (D-420).
#![cfg(feature = "writes")]

use std::time::{Duration, Instant};

use opentag_testkit::{Atomic, CountingProxy, LogixBehaviour, LogixSim};
use serde_json::{json, Value};

mod common;
use common::Node;

const DEV: &str = "Plant/CLX";
const WRITE_TAG: u8 = 0x4D;

#[derive(Clone)]
struct Setup {
    node_writes: bool,
    kill_file: bool,
    device_writes: bool,
    no_grant: bool,
    admin_only: bool,
    pin_matches: bool,
}

impl Setup {
    fn all_on() -> Self {
        Setup {
            node_writes: true,
            kill_file: false,
            device_writes: true,
            no_grant: false,
            admin_only: false,
            pin_matches: true,
        }
    }
}

fn project(port: u16, s: &Setup) -> Value {
    let roles = if s.admin_only { json!(["admin"]) } else { json!(["operator", "admin"]) };
    let grant = |extra: Value| -> Value {
        let mut g = json!({"roles": roles, "interfaces": ["rest"], "confirm": "none"});
        for (k, v) in extra.as_object().unwrap() {
            g[k] = v.clone();
        }
        g
    };
    let mut sp = json!({"name": "SP", "address": "SP", "dtype": "int32"});
    if !s.no_grant {
        sp["write"] = grant(json!({"min": 0, "max": 1000, "max_step": 2000, "interlocks": ["Status == 1"]}));
    }
    let tags = vec![
        json!({"name": "Status", "address": "Status", "dtype": "int32"}),
        sp,
        json!({"name": "Flow", "address": "Flow", "dtype": "float32", "write": grant(json!({"min": -100, "max": 100, "max_step": 500}))}),
        json!({"name": "Run", "address": "Run", "dtype": "bool", "write": grant(json!({"confirm": "single"}))}),
        // configured as int32 although the controller holds an INT: refused after the tag list says so
        json!({"name": "Mode", "address": "Mode", "dtype": "int32", "write": grant(json!({"min": 0, "max": 10, "max_step": 20}))}),
        // a bit of an integer
        json!({"name": "SPBit", "address": "SP.3", "dtype": "bool", "write": grant(json!({}))}),
        // the full flow: a second person must approve; a maintenance window must be open
        json!({"name": "Two", "address": "Two", "dtype": "int32", "write": grant(json!({"min": 0, "max": 1000, "max_step": 2000, "confirm": "two_person"}))}),
        json!({"name": "Maint", "address": "Maint", "dtype": "int32", "write": grant(json!({"min": 0, "max": 1000, "max_step": 2000, "maintenance_only": true}))}),
    ];
    let pin = if s.pin_matches {
        json!({"product_name": "1756-L83E/B", "revision": "32.11"})
    } else {
        json!({"product_name": "1756-L83E/B", "revision": "99.9"})
    };
    json!({"version": 2, "revision": 1, "name": "logix-e2e", "title": "Logix writes", "channels": [{"name": "Plant", "devices": [
        {"id": DEV, "channel": "Plant", "name": "CLX", "driver": "ab_logix", "host": "127.0.0.1", "port": port,
         "scan_ms": 1000, "min_scan_ms": 100, "timeout_ms": 500, "retries": 0,
         "publish": {"sub_device_id": "CLX"}, "params": {},
         "writes": {"enabled": s.device_writes, "identity": pin},
         "tags": tags}]}]})
}

struct Rig {
    sim: LogixSim,
    proxy: CountingProxy,
    node: Node,
}

async fn rig(name: &str, s: Setup) -> Rig {
    let sim = LogixSim::start(&[
        ("Status", Atomic::Dint),
        ("SP", Atomic::Dint),
        ("Flow", Atomic::Real),
        ("Run", Atomic::Bool),
        ("Mode", Atomic::Int),
        ("Two", Atomic::Dint),
        ("Maint", Atomic::Dint),
    ])
    .await
    .unwrap();
    sim.set_dint("Status", 1);
    sim.set_dint("SP", 100);
    let proxy = CountingProxy::start_eip(sim.addr()).await.unwrap();
    let mut node = Node::prepare(name, project(proxy.addr().port(), &s), s.node_writes);
    if s.kill_file {
        std::fs::write(node.dir.join("cfg/writes.disabled"), "test").unwrap();
    }
    node.start();
    let t0 = Instant::now();
    while node.value(DEV, "SP") != json!(100) {
        assert!(t0.elapsed() < Duration::from_secs(30), "the controller was not read");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Rig { sim, proxy, node }
}

fn ask(r: &Rig, who: &str, tag: &str, value: Value) -> (u16, Value) {
    static KEY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let k = KEY.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    r.node.request(who, &format!("l{k}"), DEV, tag, value)
}

fn writes_seen(r: &Rig) -> Vec<u8> {
    r.proxy.non_read_frames()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_layer_alone_keeps_write_frames_off_the_wire() {
    let cases: Vec<(&str, Setup, &str, &str, Value, u16, &str)> = vec![
        ("node", Setup { node_writes: false, ..Setup::all_on() }, "olga", "SP", json!(500), 403, "write.node_disabled"),
        ("kill", Setup { kill_file: true, ..Setup::all_on() }, "olga", "SP", json!(500), 403, "write.killswitch"),
        (
            "device",
            Setup { device_writes: false, ..Setup::all_on() },
            "olga",
            "SP",
            json!(500),
            403,
            "write.device_disabled",
        ),
        ("grant", Setup { no_grant: true, ..Setup::all_on() }, "olga", "SP", json!(500), 403, "write.no_grant"),
        ("role", Setup { admin_only: true, ..Setup::all_on() }, "olga", "SP", json!(500), 403, "write.role"),
        ("identity", Setup { pin_matches: false, ..Setup::all_on() }, "olga", "SP", json!(500), 403, "write.identity"),
        ("viewer", Setup::all_on(), "vera", "SP", json!(500), 403, ""),
        ("type", Setup::all_on(), "olga", "SP", json!("500"), 422, "write.type"),
        ("range", Setup::all_on(), "olga", "SP", json!(1001), 422, "write.range"),
        ("bit of an integer", Setup::all_on(), "olga", "SPBit", json!(true), 422, "write.bit_in_word"),
        // the controller says Mode is an INT, the config says int32: refused by the driver, nothing sent
        ("controller type", Setup::all_on(), "olga", "Mode", json!(3), 502, "write.not_sent"),
    ];
    for (name, setup, who, tag, value, status, reason) in cases {
        let r = rig(&format!("lx-{}", name.replace(' ', "-")), setup).await;
        let (code, body) = ask(&r, who, tag, value);
        assert_eq!(code, status, "{name}: {body}");
        if !reason.is_empty() {
            assert_eq!(body["reason"], reason, "{name}: {body}");
        }
        assert!(r.proxy.reads() > 0, "{name}: the engine is polling through the proxy");
        assert!(writes_seen(&r).is_empty(), "{name}: write frames went out: {:?}", writes_seen(&r));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_interlock_that_is_false_keeps_the_frame_off_the_wire() {
    let r = rig("lx-interlock", Setup::all_on()).await;
    r.sim.set_dint("Status", 0);
    let t0 = Instant::now();
    while r.node.value(DEV, "Status") != json!(0) {
        assert!(t0.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (code, body) = ask(&r, "olga", "SP", json!(500));
    assert_eq!((code, body["reason"].clone()), (422, json!("write.interlock")), "{body}");
    assert!(writes_seen(&r).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_every_layer_on_exactly_the_granted_frames_appear() {
    let r = rig("lx-all-on", Setup::all_on()).await;
    assert!(writes_seen(&r).is_empty(), "polling alone sends no write");

    let (code, body) = ask(&r, "olga", "SP", json!(500));
    assert_eq!((code, body["state"].clone()), (200, json!("written")), "{body}");
    assert_eq!(body["result"]["wire_status"], "CIP Write Tag ok");
    assert_eq!(body["result"]["read_back"]["matches"], json!(true));
    assert_eq!(r.sim.dint("SP"), 500);
    assert_eq!(r.node.value(DEV, "SP"), json!(500));
    assert_eq!(writes_seen(&r), [WRITE_TAG]);

    let (code, body) = ask(&r, "olga", "Flow", json!(12.25));
    assert_eq!((code, body["state"].clone()), (200, json!("written")), "{body}");
    assert_eq!(r.sim.real("Flow"), 12.25);
    assert_eq!(writes_seen(&r), [WRITE_TAG, WRITE_TAG]);

    // a BOOL with the confirmation step: the preview sends nothing
    let (code, p) = ask(&r, "olga", "Run", json!(true));
    assert_eq!((code, p["state"].clone()), (200, json!("previewed")), "{p}");
    assert_eq!(writes_seen(&r).len(), 2, "a preview is not a write");
    let (id, token) = (p["request_id"].as_str().unwrap().to_string(), p["token"].as_str().unwrap().to_string());
    let (code, done) = r.node.http(
        "POST",
        &format!("/api/v1/writes/{id}/confirm"),
        "olga",
        Some(&json!({"token": token, "value": true})),
    );
    assert_eq!((code, done["state"].clone()), (200, json!("written")), "{done}");
    assert!(r.sim.bool("Run"));
    assert_eq!(writes_seen(&r).len(), 3);

    // what the grant lists but the driver cannot write stays off the wire
    assert_eq!(ask(&r, "olga", "SPBit", json!(true)).1["reason"], "write.bit_in_word");
    assert_eq!(ask(&r, "olga", "Mode", json!(3)).1["reason"], "write.not_sent");
    assert_eq!(writes_seen(&r).len(), 3, "three writes, three frames");

    assert!(r.node.audit_verify());
    let done: Vec<Value> = r.node.audit_lines().into_iter().filter(|l| l["action"] == "write.done").collect();
    assert_eq!(done.iter().filter(|l| l["detail"]["outcome"] == "written").count(), 3);
    let first = &done[0];
    assert_eq!(first["detail"]["device"]["observed_identity"]["product_name"], "1756-L83E/B");
    assert_eq!(first["detail"]["device"]["pinned_identity"]["revision"], "32.11");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rejection_and_a_lost_answer_are_one_frame_each_and_never_retried() {
    let r = rig("lx-outcomes", Setup::all_on()).await;
    r.sim.set_behaviour(LogixBehaviour::RejectWrites(0x0F));
    let (code, body) = ask(&r, "olga", "SP", json!(300));
    assert_eq!((code, body["reason"].clone()), (502, json!("write.device_rejected")), "{body}");
    assert_eq!(r.sim.dint("SP"), 100, "the controller kept its value");
    assert_eq!(writes_seen(&r), [WRITE_TAG]);

    // the controller took the value and the answer never came: the read-back settles it
    r.sim.set_behaviour(LogixBehaviour::SwallowWriteReplies);
    let (code, body) = ask(&r, "olga", "SP", json!(400));
    assert_eq!((code, body["state"].clone()), (200, json!("written")), "{body}");
    assert_eq!(body["result"]["wire_status"], "unknown, confirmed by the read-back");
    assert_eq!(writes_seen(&r), [WRITE_TAG, WRITE_TAG], "one frame per attempt, no retry");

    // the controller never took it: unknown, not failed
    r.sim.set_behaviour(LogixBehaviour::DiscardWrites);
    let (code, body) = ask(&r, "olga", "SP", json!(450));
    assert_eq!((code, body["state"].clone()), (200, json!("unknown")), "{body}");
    assert_eq!(writes_seen(&r), [WRITE_TAG, WRITE_TAG, WRITE_TAG]);
    assert_eq!(r.sim.dint("SP"), 400);
    r.sim.set_behaviour(LogixBehaviour::Normal);
    let t0 = Instant::now();
    while r.node.value(DEV, "SP") != json!(400) {
        assert!(t0.elapsed() < Duration::from_secs(30), "the poll did not recover");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(writes_seen(&r).len(), 3);
    let lines = r.node.audit_lines();
    let outcomes: Vec<&str> = lines
        .iter()
        .filter(|l| l["action"] == "write.done")
        .map(|l| l["detail"]["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes, ["failed", "written", "unknown"]);
    assert!(r.node.audit_verify());
}

/// Over every combination of six layers (the node, the kill switch, the device, the tag's grant, the role, the identity
/// pin): a Write Tag is on the wire **if and only if** all six are on, and then it is exactly one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn on_the_wire_a_frame_appears_if_and_only_if_every_layer_is_on() {
    for mask in 0u32..64 {
        let on = |i: u32| mask & (1 << i) != 0;
        let setup = Setup {
            node_writes: on(0),
            kill_file: !on(1),
            device_writes: on(2),
            no_grant: !on(3),
            admin_only: !on(4),
            pin_matches: on(5),
        };
        let r = rig(&format!("lx-combo-{mask}"), setup).await;
        let (code, body) = ask(&r, "olga", "SP", json!(500));
        let all_on = mask == 63;
        assert_eq!(code == 200, all_on, "mask {mask:06b}: {code} {body}");
        let want: &[u8] = if all_on { &[WRITE_TAG] } else { &[] };
        assert_eq!(writes_seen(&r), want, "mask {mask:06b}");
        assert_eq!(r.sim.dint("SP") == 500, all_on, "mask {mask:06b}");
    }
}

/// The same full path as for Modbus, on a Logix controller: two-person, a maintenance window, the kill switch that a restart
/// does not undo, and the audit chain. Each write is one Write Tag (0x4D) on the wire; everything refused is none.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_full_v2_path_two_person_maintenance_kill_switch_and_audit() {
    let mut r = rig("lx-full", Setup::all_on()).await;
    let (code, p) = ask(&r, "olga", "Two", json!(321));
    assert_eq!((code, p["state"].clone()), (202, json!("pending")), "{p}");
    let id = p["request_id"].as_str().unwrap().to_string();
    assert!(writes_seen(&r).is_empty(), "a pending request is not on the wire");
    let approve = |r: &Rig, who: &str| r.node.http("POST", &format!("/api/v1/writes/{id}/approve"), who, None);
    assert_eq!(approve(&r, "olga").1["reason"], "write.same_principal");
    assert_eq!(approve(&r, "vera").0, 403);
    assert!(writes_seen(&r).is_empty());
    let (code, done) = approve(&r, "omar");
    assert_eq!(
        (code, done["state"].clone(), done["approver"].clone()),
        (200, json!("written"), json!("omar")),
        "{done}"
    );
    assert_eq!(r.sim.dint("Two"), 321);
    assert_eq!(writes_seen(&r), [WRITE_TAG]);

    assert_eq!(ask(&r, "ada", "Maint", json!(5)).1["reason"], "write.maintenance_closed");
    let win = |r: &Rig, who: &str, hours: f64| {
        r.node.http(
            "POST",
            "/api/v1/writes/maintenance",
            who,
            Some(&json!({"device": DEV, "hours": hours, "reason": "e2e"})),
        )
    };
    assert_eq!(win(&r, "olga", 1.0).0, 403);
    assert_eq!(win(&r, "ada", 8.5).0, 422);
    assert_eq!(ask(&r, "ada", "Maint", json!(5)).1["reason"], "write.maintenance_closed");
    assert_eq!(writes_seen(&r), [WRITE_TAG]);
    assert_eq!(win(&r, "ada", 8.0).0, 200);
    let (code, done) = ask(&r, "olga", "Maint", json!(5));
    assert_eq!((code, done["state"].clone()), (200, json!("written")), "{done}");
    assert_eq!(r.sim.dint("Maint"), 5);
    assert_eq!(writes_seen(&r), [WRITE_TAG, WRITE_TAG]);
    let closed = r.node.http("POST", "/api/v1/writes/maintenance/close", "ada", Some(&json!({"device": DEV})));
    assert_eq!(closed.0, 200, "{}", closed.1);
    assert_eq!(ask(&r, "olga", "Maint", json!(6)).1["reason"], "write.maintenance_closed");

    assert_eq!(r.node.http("POST", "/api/v1/writes/off", "omar", Some(&json!({"reason": "e2e"}))).0, 200);
    assert_eq!(ask(&r, "olga", "SP", json!(500)).1["reason"], "write.killswitch");
    r.node.stop();
    r.node.start();
    assert_eq!(ask(&r, "olga", "SP", json!(500)).1["reason"], "write.killswitch");
    assert_eq!(ask(&r, "ada", "SP", json!(500)).1["reason"], "write.killswitch", "not even an admin");
    assert_eq!(writes_seen(&r), [WRITE_TAG, WRITE_TAG], "nothing went out after the kill switch");
    assert_eq!(r.sim.dint("SP"), 100);
    std::fs::remove_file(r.node.dir.join("cfg/writes.disabled")).unwrap();
    assert_eq!(ask(&r, "olga", "SP", json!(500)).0, 200);
    assert_eq!(writes_seen(&r), [WRITE_TAG, WRITE_TAG, WRITE_TAG]);

    assert!(r.node.audit_verify());
    let lines = r.node.audit_lines();
    let has = |a: &str| lines.iter().any(|l| l["action"] == a);
    for a in
        ["write.request", "write.sending", "write.done", "write.refused", "write.maintenance_open", "write.killswitch"]
    {
        assert!(has(a), "no {a} line");
    }
    assert!(lines
        .iter()
        .any(|l| l["action"] == "write.done" && l["who"] == "olga" && l["detail"]["approver"] == "omar"));
}
