//! RFC 0003 phase R4: the OPC UA server of a pair. Both nodes serve; a client that follows the **ServiceLevel** (200 on the
//! active node, 100 on a standby) finds the right one at any time. Two real `opentag-engine run` processes, one OPC UA
//! client (the async-opcua client stack) reading `Server/ServiceLevel` and a tag from each endpoint.

#![cfg(unix)]

use opcua::types::{AttributeId, NodeId, ReadValueId, StatusCode, TimestampsToReturn, Variant};
use serde_json::{json, Value};

mod common;
use common::pair::{free_link_port, start, Member};
use common::{free_port, opcua::connect, until, Node};

fn project() -> Value {
    json!({"version": 2, "revision": 1, "name": "pair-opcua-e2e",
    "channels": [{"name": "Sim", "devices": [{"id": "Sim/S1", "channel": "Sim", "name": "S1", "driver": "simulator",
        "host": "sim", "port": 0, "scan_ms": 100, "min_scan_ms": 100,
        "tags": [{"name": "N", "address": "COUNTER", "dtype": "int32"}]}]}]})
}

fn node(name: &str, primary: bool, listen: u16, peer: u16, opcua: u16) -> Node {
    let n = Member { project: project(), primary, listen, peer, ..Default::default() }.prepare(name);
    n.add_yaml(&format!(
        "opcua_server:\n  enabled: true\n  endpoint: opc.tcp://127.0.0.1:{opcua}/opentag\n  anonymous: true\n  update_ms: 50\n"
    ));
    n
}

/// `(ServiceLevel, status of the tag Sim.S1.N)` as one OPC UA session on `port` reads them; `None` when it cannot connect.
async fn read(port: u16) -> Option<(u8, StatusCode)> {
    let (session, handle) = connect(port).await?;
    let rv = |id: NodeId| ReadValueId { node_id: id, attribute_id: AttributeId::Value as u32, ..Default::default() };
    let r = session
        .read(&[rv(NodeId::new(0, 2267u32)), rv(NodeId::new(2, "Sim.S1.N"))], TimestampsToReturn::Neither, 0.0)
        .await
        .ok()?;
    let level = match r[0].value {
        Some(Variant::Byte(b)) => b,
        _ => return None,
    };
    let tag = r[1].status.unwrap_or(StatusCode::Good);
    let _ = session.disconnect().await;
    handle.abort();
    Some((level, tag))
}

#[test]
fn both_nodes_serve_and_the_service_level_says_which_one_is_active() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (pa, pb, oa, ob) = (free_link_port(), free_link_port(), free_port(), free_port());
    let mut a = node("ua-a", true, pa, pb, oa);
    let mut b = node("ua-b", false, pb, pa, ob);
    start(&mut a, &mut b);

    // the active node says 200 and has live values; the standby is reachable, says 100 and has none
    until("the service levels", 20, || {
        rt.block_on(async { (read(oa).await.map(|r| r.0), read(ob).await.map(|r| r.0)) }) == (Some(200), Some(100))
    });
    let (la, ta) = rt.block_on(read(oa)).unwrap();
    let (lb, tb) = rt.block_on(read(ob)).unwrap();
    assert_eq!((la, lb), (200, 100));
    assert_eq!(ta, StatusCode::Good, "the active node's tag is good");
    assert_ne!(tb, StatusCode::Good, "the standby has no live value ({tb})");

    // the active node dies: the standby's ServiceLevel rises and its values turn good: a client that follows the
    // ServiceLevel moves over without having to start anything
    a.stop();
    until("b to be the 200 server with a good tag", 30, || {
        rt.block_on(read(ob)).is_some_and(|(l, t)| l == 200 && t == StatusCode::Good)
    });
    assert!(rt.block_on(read(oa)).is_none(), "the dead node serves nothing");

    // the old active returns: it serves at once, at the standby's level, and no restart of b was needed
    a.start();
    until("a to serve as the standby", 30, || rt.block_on(read(oa)).is_some_and(|(l, _)| l == 100));
    assert_eq!(rt.block_on(read(ob)).unwrap().0, 200);
}
