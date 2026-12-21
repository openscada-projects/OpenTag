//! The driver against the pyads test server, an ADS server written by someone else (ADR-0020, D-383): identity, state,
//! reads by index group and offset, absolute addresses, a bad address, and what the peer saw. The peer logs the command
//! id of every request, and only 1 (ReadDeviceInfo), 2 (Read) and 4 (ReadState) may be in the log.
//!
//! What this peer does not do: pyads' symbol upload is a stub, so symbol tables and datatypes are not tested against it
//! (they are tested against the testkit simulator and the ads-rs decoder, `tests/oracle.rs`).
//!
//! Without Python and pyads the tests print that they are skipped and pass, unless `OPENTAG_REQUIRE_ADS_PEER` is set:
//! `.github/workflows/ads-peer.yml` installs pyads 3.6.0 and sets it. `OPENTAG_ADS_PYTHON` names the interpreter.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::Driver;
use opentag_core::value::{Quality, Value};
use opentag_driver_ads::AdsDriver;
use serde_json::json;

struct Peer {
    child: Child,
    port: u16,
    log: PathBuf,
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.log);
    }
}

impl Peer {
    fn commands(&self) -> Vec<u16> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim().parse().expect("a command id"))
            .collect()
    }
}

fn required() -> bool {
    std::env::var_os("OPENTAG_REQUIRE_ADS_PEER").is_some()
}

fn python() -> Option<String> {
    let mut candidates: Vec<String> = std::env::var("OPENTAG_ADS_PYTHON").into_iter().collect();
    candidates.extend(["python3".to_string(), "python".to_string()]);
    candidates.into_iter().find(|p| {
        Command::new(p)
            .args(["-c", "import pyads.testserver"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn start() -> Option<Peer> {
    let Some(python) = python() else {
        assert!(!required(), "OPENTAG_REQUIRE_ADS_PEER is set but Python with pyads is not available");
        eprintln!("skipped: no Python with pyads (pip install pyads==3.6.0)");
        return None;
    };
    let port = free_port();
    let log = std::env::temp_dir().join(format!("opentag-ads-peer-{}-{port}.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/peer_server.py");
    let child = Command::new(python)
        .arg(script)
        .arg(port.to_string())
        .arg(&log)
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start the peer");
    let peer = Peer { child, port, log };
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            std::thread::sleep(Duration::from_millis(100));
            return Some(peer);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the peer did not listen on port {port}");
}

/// The pyads server answers a Read only for the exact address of one of its variables, so reads are not merged here
/// (`max_gap` 0); merging is tested against the simulator.
fn device(port: u16, tags: Vec<Tag>) -> Device {
    let mut d = Device::new("PLC/Peer", "PLC", "Peer", "ads", "127.0.0.1", i64::from(port), tags);
    d.params = json!({"ams_net_id": "127.0.0.1.1.1", "max_gap": 0}).as_object().unwrap().clone();
    (d.scan_ms, d.min_scan_ms, d.timeout_ms) = (200, 100, 1500);
    d
}

async fn read(d: &mut AdsDriver, tags: &[Tag]) -> std::collections::HashMap<String, opentag_core::value::TagValue> {
    let refs: Vec<&Tag> = tags.iter().collect();
    let plan = d.plan(&refs);
    assert!(plan.invalid.is_empty(), "{:?}", plan.invalid);
    let mut out = std::collections::HashMap::new();
    for b in &plan.blocks {
        out.extend(d.read(b.as_ref()).await.expect("read"));
    }
    out
}

#[tokio::test]
async fn identity_and_state_come_from_the_peer() {
    let Some(peer) = start() else { return };
    let mut d = AdsDriver::new(&device(peer.port, vec![])).unwrap();
    d.connect().await.expect("connect to the peer");
    let id = d.identity().await;
    assert!(!id.is_empty(), "{id:?}");
    assert_eq!(id["ads_state"], "Run", "{id:?}");
    assert_eq!(id["ams_net_id"], "127.0.0.1.1.1");
    d.close().await;
    let seen = peer.commands();
    assert!(seen.contains(&1) && seen.contains(&4), "{seen:?}");
    assert!(seen.iter().all(|c| [1, 2, 4].contains(c)), "{seen:?}");
}

#[tokio::test]
async fn index_group_reads_match_what_the_peer_holds() {
    let Some(peer) = start() else { return };
    let tags = vec![
        Tag::new("A", "0x4020:16", DType::Uint16),
        Tag::new("B", "0x4020:32", DType::Float32),
        Tag::new("C", "M:40", DType::Int32),
        Tag::new("S", "0x4040:0#8", DType::String),
        Tag::new("Wide", "0x4020:16", DType::Uint64),
    ];
    let mut d = AdsDriver::new(&device(peer.port, tags.clone())).unwrap();
    d.connect().await.expect("connect");
    let v = read(&mut d, &tags).await;
    let val = |n: &str| {
        assert_eq!(v[n].quality, Quality::Good, "{n}: {:?}", v[n]);
        v[n].value.clone().unwrap()
    };
    assert_eq!(val("A"), Value::Int(1234));
    assert_eq!(val("B"), Value::Float(1.5));
    assert_eq!(val("C"), Value::Int(-70000));
    assert_eq!(val("S"), Value::Str("Hello".into()));
    d.close().await;
    let seen = peer.commands();
    assert!(seen.contains(&2), "{seen:?}");
    assert!(seen.iter().all(|c| [1, 2, 4].contains(c)), "only reads reached the peer: {seen:?}");
}

/// The pyads server does not answer a Read it cannot place (it raises in its handler), so the driver sees a silent
/// peer: the read times out and the connection is closed, as it must be (a late answer could not be told from the next).
#[tokio::test]
async fn a_peer_that_stays_silent_costs_the_connection_not_the_process() {
    let Some(peer) = start() else { return };
    let tags = vec![Tag::new("Ghost", "0x4020:5000", DType::Uint16)];
    let mut d = AdsDriver::new(&device(peer.port, tags.clone())).unwrap();
    d.connect().await.expect("connect");
    let refs: Vec<&Tag> = tags.iter().collect();
    let plan = d.plan(&refs);
    let err = d.read(plan.blocks[0].as_ref()).await.expect_err("no answer");
    assert!(matches!(err, opentag_core::driver::DriverError::ConnectionLost(_)), "{err:?}");
    d.close().await;
    assert!(peer.commands().iter().all(|c| [1, 2, 4].contains(c)));
}

/// Notifications against the peer (D-499). The pyads server accepts AddDeviceNotification and DeleteDeviceNotification
/// (it registers a handle and answers), so what this checks, independently of the driver's own encoder and parser, is
/// that a subscribing driver's Add and Delete are understood by someone else's server, that the handle it gets back is
/// used for the Delete, and that nothing but 1, 2, 4, 6 and 7 is ever sent. The server delivers a notification only to a
/// callback of its own process and never writes a DeviceNotification frame to the socket, so the stream is NOT tested
/// here: `tests/oracle.rs` checks it against ads-rs, which is the only independent decoder.
#[tokio::test]
async fn the_peer_accepts_the_add_and_delete_of_a_subscribing_driver() {
    use opentag_core::driver::{SubscribeGroup, SubscribeRequest};
    use opentag_core::push::PushQueue;
    let Some(peer) = start() else { return };
    let tags = vec![
        Tag::new("A", "0x4020:16", DType::Uint16),
        Tag::new("B", "0x4020:32", DType::Float32),
        Tag::new("C", "M:40", DType::Int32),
    ];
    let mut dev = device(peer.port, tags.clone());
    dev.params.insert("update_mode".into(), json!("subscribe"));
    let mut d = AdsDriver::new(&dev).unwrap();
    d.connect().await.expect("connect");
    let refs: Vec<&Tag> = tags.iter().collect();
    let plan = d.plan(&refs);
    assert!(plan.invalid.is_empty(), "{:?}", plan.invalid);
    assert!(plan.blocks.iter().all(|b| b.subscribed()));
    let q = PushQueue::new(64);
    let request = SubscribeRequest { groups: vec![SubscribeGroup { rate_ms: 60_000, blocks: plan.blocks.clone() }] };
    let answer = d.subscribe(&request, q.open()).await.expect("subscribe");
    assert!(answer.refused.is_empty(), "the peer accepted every notification: {:?}", answer.refused);
    // the first values come from the Read the subscription makes
    let got: std::collections::HashMap<String, Option<Value>> =
        q.take().into_iter().map(|u| (u.tag, u.value.value)).collect();
    assert_eq!(got["A"], Some(Value::Int(1234)));
    assert_eq!(got["B"], Some(Value::Float(1.5)));
    assert_eq!(got["C"], Some(Value::Int(-70000)));
    assert_eq!(d.identity().await["notifications"], 3);
    d.close().await;
    let seen = peer.commands();
    let count = |c: u16| seen.iter().filter(|&&x| x == c).count();
    assert_eq!(count(6), 3, "one AddDeviceNotification per place: {seen:?}");
    assert_eq!(count(7), 3, "and one DeleteDeviceNotification each on a clean stop: {seen:?}");
    assert!(
        seen.iter().all(|c| [1, 2, 4, 6, 7].contains(c)),
        "only reads and notification requests reached the peer: {seen:?}"
    );
}

/// The date and time types (D-509): the peer holds a DT, a TOD and a TIME that pyads' own encoders wrote (`PLCTYPE_DT`,
/// `PLCTYPE_TOD`, `PLCTYPE_TIME`). The driver reads the counts as the numbers pyads put there, and the four bytes of
/// the DT are the instant `date_of` says. pyads has no epoch of its own (a DT is a DWORD to it), so what this settles is
/// the width, the sign and the byte order of the three types; the epoch is in `tests/dates.rs`.
#[tokio::test]
async fn date_and_time_values_written_by_pyads_are_read_as_pyads_wrote_them() {
    let Some(peer) = start() else { return };
    let tags = vec![
        Tag::new("DT", "0x4020:48", DType::Uint32),
        Tag::new("TOD", "0x4020:64", DType::Int32),
        Tag::new("TIME", "0x4020:80", DType::Uint32),
    ];
    let mut d = AdsDriver::new(&device(peer.port, tags.clone())).unwrap();
    d.connect().await.expect("connect");
    let v = read(&mut d, &tags).await;
    let val = |n: &str| {
        assert_eq!(v[n].quality, Quality::Good, "{n}: {:?}", v[n]);
        v[n].value.clone().unwrap()
    };
    assert_eq!(val("DT"), Value::Int(1_794_824_100));
    assert_eq!(val("TOD"), Value::Int(86_399_999), "the last millisecond of a day");
    assert_eq!(val("TIME"), Value::Int(90_000), "milliseconds");
    let Value::Int(secs) = val("DT") else { unreachable!() };
    let utc = opentag_core::device_time::DeviceZone::Utc;
    assert_eq!(
        opentag_driver_ads::value::date_of(&u32::try_from(secs).unwrap().to_le_bytes(), &utc),
        Ok(Value::Str("2026-11-16T10:15:00.000Z".into()))
    );
    d.close().await;
    assert!(peer.commands().iter().all(|c| [1, 2, 4].contains(c)), "{:?}", peer.commands());
}
