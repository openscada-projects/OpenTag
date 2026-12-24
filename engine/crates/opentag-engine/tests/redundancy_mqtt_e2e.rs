//! RFC 0003 phase R2 with the **broker as the witness** (the default): a pair of real `opentag-engine run` processes and a
//! real Mosquitto, polling one Modbus slave (each node has its own unit id). The lease is a retained message on
//! `<prefix>/_pair/<pair>/lease`; a broker has no compare-and-set, so this is the best-effort witness of RFC 0003 §5.
//!
//! Ignored in the ordinary run because it needs the `mosquitto` program (`OPENTAG_TEST_MOSQUITTO` names it; else the
//! PATH): `cargo test -p opentag-engine --test redundancy_mqtt_e2e -- --ignored`.

#![cfg(unix)]

use std::time::{Duration, Instant};

use opentag_testkit::ModbusSlave;
use serde_json::json;

mod common;
use common::mosquitto::Mosquitto;
use common::pair::{dual_polling, epoch, free_link_port, modbus_project, polls, role, start, status, Member};
use common::{free_port, until, Node};

/// A node of the pair whose own MQTT, a real broker, is the witness.
fn node(name: &str, unit: u8, modbus: u16, broker: u16, listen: u16, peer: u16) -> Node {
    let n = Member {
        project: modbus_project(modbus, unit, "N"),
        primary: unit == 1,
        listen,
        peer,
        witness: "{kind: mqtt}",
        heartbeat_ms: 300,
        takeover_ms: 1800,
        project_sync: false,
        ..Default::default()
    }
    .prepare(name);
    n.change_yaml("port: 1, client_id: e2e", &format!("port: {broker}, client_id: e2e-{name}"));
    n
}

/// The longest time without a request of `unit` between its first and last request.
fn longest_silence(slave: &ModbusSlave, unit: u8) -> Duration {
    let p = polls(slave, unit);
    p.windows(2).map(|w| w[1].duration_since(w[0])).max().unwrap_or_default()
}

struct Rig {
    _rt: tokio::runtime::Runtime,
    slave: ModbusSlave,
    broker: Mosquitto,
    a: Node,
    b: Node,
}

fn rig(name: &str) -> Rig {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let slave = rt.block_on(ModbusSlave::start()).unwrap();
    let modbus = slave.addr().port();
    let dir = std::env::temp_dir().join(format!("opentag-mosquitto-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let exe = Mosquitto::find().expect("the mosquitto program (OPENTAG_TEST_MOSQUITTO, or on the PATH)");
    let broker = Mosquitto::start(&exe, free_port(), &dir, "persistence false\nlog_type all\n");
    let (pa, pb) = (free_link_port(), free_link_port());
    let mut a = node(&format!("{name}-a"), 1, modbus, broker.port, pa, pb);
    let mut b = node(&format!("{name}-b"), 2, modbus, broker.port, pb, pa);
    start(&mut a, &mut b);
    Rig { _rt: rt, slave, broker, a, b }
}

#[test]
#[ignore = "needs the mosquitto program (OPENTAG_TEST_MOSQUITTO, or on the PATH)"]
fn the_broker_as_witness_gives_one_active_replaces_a_killed_one_and_hands_over_on_request() {
    let mut r = rig("mq1");
    std::thread::sleep(Duration::from_secs(2));
    assert!(!polls(&r.slave, 1).is_empty() && polls(&r.slave, 2).is_empty());
    let st = status(&r.b);
    assert_eq!((st["witness"].clone(), st["witness_ok"].clone()), (json!("mqtt"), json!(true)), "{st}");
    assert_eq!(st["lease_holder"], r.a.health()["instance"]);
    let e0 = epoch(&r.a);

    // a planned switchover
    let (code, body) = r.a.try_http("POST", "/api/v1/redundancy/switchover", Some("ada"), &[], None).unwrap();
    assert_eq!(code, 200, "{body}");
    until("b to be active", 30, || role(&r.b) == "active"); // 15 s timed out on a GitHub runner, where this test had never passed
    until("b to poll", 10, || !polls(&r.slave, 2).is_empty());
    assert!(polls(&r.slave, 1).into_iter().max().unwrap() < polls(&r.slave, 2).into_iter().min().unwrap());
    assert_eq!(epoch(&r.b), e0 + 1);

    // the active (now b) is killed: a takes over, and the broker never lets both poll
    r.b.stop();
    let took = until("a to take over", 20, || role(&r.a) == "active");
    assert!(took < Duration::from_secs(15), "{took:?}");
    until("a to poll again", 10, || {
        polls(&r.slave, 1).into_iter().any(|t| t > polls(&r.slave, 2).into_iter().max().unwrap())
    });
    r.b.start();
    until("b to stand by", 20, || role(&r.b) == "standby");
    std::thread::sleep(Duration::from_secs(3));
    assert!(dual_polling(&r.slave, 3).is_none(), "never two pollers");
    assert_eq!(epoch(&r.a), epoch(&r.b));
}

#[test]
#[ignore = "needs the mosquitto program (OPENTAG_TEST_MOSQUITTO, or on the PATH)"]
fn a_broker_that_restarts_does_not_stop_the_active_node_and_a_dead_active_is_not_replaced_while_it_is_down() {
    let mut r = rig("mq2");
    std::thread::sleep(Duration::from_secs(2));
    let e0 = epoch(&r.a);
    // the broker goes away and comes back (its memory, and the lease message with it, is lost): the active node polls on
    let t0 = Instant::now();
    r.broker.kill();
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!((role(&r.a), role(&r.b)), ("active".into(), "standby".into()));
    r.broker.up();
    until("the nodes to see the broker again", 20, || status(&r.a)["witness_ok"] == json!(true));
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!((role(&r.a), role(&r.b)), ("active".into(), "standby".into()), "the broker's restart changed no role");
    assert_eq!(epoch(&r.a), e0, "no takeover");
    assert!(
        longest_silence(&r.slave, 1) < Duration::from_secs(3),
        "a kept polling: {:?}",
        longest_silence(&r.slave, 1)
    );
    assert_eq!(polls(&r.slave, 2).len(), 0, "b never polled ({:?} since the outage)", t0.elapsed());

    // with the broker down the active node dies: the standby cannot prove it and does not take over
    r.broker.kill();
    r.a.stop();
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(role(&r.b), "standby");
    assert_eq!(polls(&r.slave, 2).len(), 0);
    r.broker.up();
    until("b to take over once the broker is back", 30, || role(&r.b) == "active");
    assert!(epoch(&r.b) > e0);
    assert!(dual_polling(&r.slave, 3).is_none());
}
