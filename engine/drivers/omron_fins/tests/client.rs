//! The sockets of the omron_fins driver against `FinsSim`, a small CJ2 that parses the frames itself: the FINS/TCP handshake,
//! reads over both transports, the fallback from 0104 to 0101, a reply that comes late, and the identity. Loopback only.

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::{Driver, DriverError};
use opentag_core::value::{Quality, Value};
use opentag_driver_omron_fins::FinsDriver;
use opentag_testkit::fins::NODE;
use opentag_testkit::FinsSim;
use serde_json::{json, Value as Json};

const DM: u8 = 0x82;
const CIO: u8 = 0xB0;
const EM0: u8 = 0xA0;

fn driver(plc: &FinsSim, params: Json) -> FinsDriver {
    let mut d = Device::new("S/PLC", "S", "PLC", "omron_fins", "127.0.0.1", i64::from(plc.addr().port()), vec![]);
    d.timeout_ms = 400;
    d.params = params.as_object().unwrap().clone();
    FinsDriver::new(&d).unwrap()
}

async fn connected(plc: &FinsSim, params: Json) -> FinsDriver {
    let mut drv = driver(plc, params);
    drv.connect().await.unwrap();
    drv
}

/// Every tag, read as the engine does: by the blocks of the plan.
async fn read(drv: &mut FinsDriver, tags: &[(&str, DType)]) -> Vec<(Quality, Option<Value>)> {
    let tags: Vec<Tag> = tags.iter().map(|(address, dtype)| Tag::new(address, address, *dtype)).collect();
    let plan = drv.plan(&tags.iter().collect::<Vec<_>>());
    assert!(plan.invalid.is_empty(), "{:?}", plan.invalid);
    let mut got = std::collections::HashMap::new();
    for block in &plan.blocks {
        got.extend(drv.read(block.as_ref()).await.unwrap());
    }
    tags.iter().map(|t| (got[&t.name].quality, got[&t.name].value.clone())).collect()
}

fn good(v: Value) -> (Quality, Option<Value>) {
    (Quality::Good, Some(v))
}

#[tokio::test]
async fn both_transports_read_every_kind_of_element() {
    for transport in ["udp", "tcp"] {
        let plc = FinsSim::start().await.unwrap();
        plc.set_word(DM, 100, 0xFFFE);
        plc.set_word(DM, 200, 0x0000); // 12.5 is 4148 0000, the low word first
        plc.set_word(DM, 201, 0x4148);
        plc.set_word(CIO, 10, 1 << 5);
        plc.set_word(EM0 + 1, 7, 77);
        plc.set_word(0x89, 0x8007, 0x1234); // counter 7, BCD
        plc.set_flag(0x09, 5, true);
        plc.set_index_register(2, 70_000);
        let mut drv = connected(&plc, json!({"transport": transport, "model": "CJ2"})).await;
        let got = read(
            &mut drv,
            &[
                ("D100", DType::Int16),
                ("D200", DType::Float32),
                ("CIO10.05", DType::Bool),
                ("CIO10.06", DType::Bool),
                ("E01:00007", DType::Uint16),
                ("C7", DType::Uint16),
                ("TS5", DType::Bool),
                ("IR2", DType::Uint32),
            ],
        )
        .await;
        let want = [
            Value::Int(-2),
            Value::Float(12.5),
            Value::Bool(true),
            Value::Bool(false),
            Value::Int(77),
            Value::Int(1234),
            Value::Bool(true),
            Value::Int(70_000),
        ];
        assert_eq!(got, want.map(good), "{transport}");
        assert!(plc.commands().contains(&0x0104), "single elements share one multiple read: {:04X?}", plc.commands());
        assert!(plc.commands().iter().all(|c| matches!(c, 0x0101 | 0x0104)), "{:04X?}", plc.commands());
        assert_eq!(plc.connections(), usize::from(transport == "tcp"));
    }
}

#[tokio::test]
async fn the_tcp_handshake_gives_both_nodes_and_says_why_it_was_refused() {
    let plc = FinsSim::start().await.unwrap();
    let mut first = connected(&plc, json!({"transport": "tcp"})).await;
    read(&mut first, &[("D0", DType::Uint16)]).await;
    let seen = plc.requests()[0];
    assert_eq!((seen.da1, seen.sa1), (NODE, 239), "the node of the unit, and the first one it allocates");
    // a second connection gets a node of its own
    let mut second = connected(&plc, json!({"transport": "tcp"})).await;
    read(&mut second, &[("D0", DType::Uint16)]).await;
    assert_eq!(plc.requests()[1].sa1, 240);
    // the node of the settings is asked for, and one that is taken is refused
    let mut third = driver(&plc, json!({"transport": "tcp", "src_node": 240}));
    let e = third.connect().await.unwrap_err();
    assert!(
        matches!(&e, DriverError::ConnectionLost(m) if m.contains("0x21") && m.contains("already connected")),
        "{e}"
    );
    let mut fourth = connected(&plc, json!({"transport": "tcp", "src_node": 33})).await;
    read(&mut fourth, &[("D0", DType::Uint16)]).await;
    assert_eq!(plc.requests()[2].sa1, 33);
}

#[tokio::test]
async fn a_cpu_without_the_multiple_read_is_read_range_by_range() {
    let plc = FinsSim::start().await.unwrap();
    plc.without_multi_read();
    plc.set_word(DM, 0, 1);
    plc.set_word(DM, 500, 2);
    // the driver remembers it by the id of the device, so this device has one of its own
    let mut d = Device::new("S/OLD", "S", "OLD", "omron_fins", "127.0.0.1", i64::from(plc.addr().port()), vec![]);
    d.timeout_ms = 400;
    let mut drv = FinsDriver::new(&d).unwrap();
    drv.connect().await.unwrap();
    let tags = [("D0", DType::Uint16), ("D500", DType::Uint16)];
    for round in 0..2 {
        assert_eq!(read(&mut drv, &tags).await, [good(Value::Int(1)), good(Value::Int(2))], "{round}");
    }
    assert_eq!(plc.commands(), [0x0104, 0x0101, 0x0101, 0x0101, 0x0101], "0104 is tried once");
}

#[tokio::test]
async fn one_wrong_address_does_not_take_the_others_with_it() {
    let plc = FinsSim::start().await.unwrap();
    plc.set_word(DM, 0, 1);
    let mut drv = connected(&plc, json!({})).await;
    // the CPU has three EM banks: the fourth is end code 1101
    let got = read(&mut drv, &[("D0", DType::Uint16), ("E03:00001", DType::Uint16)]).await;
    assert_eq!(got, [good(Value::Int(1)), (Quality::BadConfig, None)]);
}

#[tokio::test]
async fn a_late_reply_is_not_taken_for_the_next_one() {
    for transport in ["udp", "tcp"] {
        let plc = FinsSim::start().await.unwrap();
        plc.set_word(DM, 1, 11);
        plc.set_word(DM, 2, 22);
        let mut drv = connected(&plc, json!({"transport": transport, "multi_read": false})).await;
        plc.hold_next_reply();
        let tag = Tag::new("A", "D1", DType::Uint16);
        let block = drv.plan(&[&tag]).blocks[0].clone();
        let e = drv.read(block.as_ref()).await.unwrap_err();
        assert!(matches!(&e, DriverError::Comm(m) if m.contains("no reply within 400 ms")), "{transport}: {e}");
        assert!(drv.connected(), "the socket stays: replies are matched by their SID");
        assert_eq!(read(&mut drv, &[("D2", DType::Uint16)]).await, [good(Value::Int(22))], "{transport}");
    }
}

/// With a fixed local port a reply finds the driver after it has connected again. The SIDs go on, so it is still not taken.
#[tokio::test]
async fn a_late_reply_to_the_connection_before_is_not_taken_either() {
    let plc = FinsSim::start().await.unwrap();
    plc.set_word(DM, 1, 11);
    plc.set_word(DM, 2, 22);
    let free = std::net::UdpSocket::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
    let mut drv = connected(&plc, json!({"local_port": free, "multi_read": false})).await;
    plc.hold_next_reply();
    let tag = Tag::new("A", "D1", DType::Uint16);
    let block = drv.plan(&[&tag]).blocks[0].clone();
    drv.read(block.as_ref()).await.unwrap_err();
    drv.connect().await.unwrap();
    assert_eq!(read(&mut drv, &[("D2", DType::Uint16)]).await, [good(Value::Int(22))]);
    let sids: Vec<u8> = plc.requests().iter().map(|r| r.sid).collect();
    assert_eq!(sids, [1, 2]);
}

#[tokio::test]
async fn the_identity_is_what_the_cpu_says() {
    let plc = FinsSim::start().await.unwrap();
    let mut drv = driver(&plc, json!({"transport": "tcp"}));
    assert!(drv.identity().await.is_empty(), "not connected");
    drv.connect().await.unwrap();
    let id = drv.identity().await;
    assert_eq!((&id["model"], &id["version"]), (&json!("CJ2M-CPU33"), &json!("02.01")));
    assert_eq!((&id["node"], &id["source_node"]), (&json!(NODE), &json!(239)));
    assert_eq!(plc.commands(), [0x0501]);
}
