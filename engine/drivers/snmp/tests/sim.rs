//! The driver against the testkit's SNMP agent (v1 and v2c): reads and their qualities, `noSuchName` and `tooBig`
//! handling, lost datagrams, the credentials from the environment, GETNEXT, walks, browse, identity.
//! SNMPv3 is covered by `snmpd_peer.rs`, against net-snmp.

use std::collections::HashMap;
use std::sync::Arc;

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::{BrowseNode, BrowseRequest, Driver, DriverError};
use opentag_core::value::{Quality, TagValue, Value};
use opentag_driver_snmp::{EnvFn, SnmpDriver};
use opentag_testkit::{SimValue, SnmpOptions, SnmpSim};
use serde_json::json;

/// Every device has an id of its own: what an agent has told a driver (`tooBig`) is kept per device id.
fn device(port: u16, params: serde_json::Value, tags: Vec<Tag>) -> Device {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = format!("R{n}");
    let mut d = Device::new(&format!("NET/{name}"), "NET", &name, "snmp", "127.0.0.1", i64::from(port), tags);
    d.params = params.as_object().unwrap().clone();
    (d.scan_ms, d.min_scan_ms, d.timeout_ms) = (200, 100, 400);
    d
}

fn env(pairs: &[(&str, &str)]) -> EnvFn {
    let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    Arc::new(move |name| map.get(name).cloned())
}

fn tag(name: &str, address: &str, dtype: DType) -> Tag {
    Tag::new(name, address, dtype)
}

async fn sim() -> SnmpSim {
    let sim = SnmpSim::start(SnmpOptions::default()).await.unwrap().with_system("Simulated agent 1.0", "r1");
    sim.set("1.3.6.1.4.1.54321.1.0", SimValue::Integer(42));
    sim.set("1.3.6.1.4.1.54321.2.0", SimValue::Gauge32(4_000_000_000));
    sim.set("1.3.6.1.4.1.54321.3.0", SimValue::Counter32(123_456));
    sim.set("1.3.6.1.4.1.54321.4.0", SimValue::text("21.5"));
    sim.set("1.3.6.1.4.1.54321.5.0", SimValue::Counter64(u64::MAX - 1));
    sim.set("1.3.6.1.4.1.54321.6.0", SimValue::Ip([192, 0, 2, 7]));
    sim.set("1.3.6.1.4.1.54321.7.0", SimValue::Integer(-7));
    for i in 1..=3 {
        sim.set(&format!("1.3.6.1.2.1.2.2.1.2.{i}"), SimValue::text(&format!("eth{}", i - 1)));
        sim.set(&format!("1.3.6.1.2.1.2.2.1.10.{i}"), SimValue::Counter32(1000 * i));
    }
    sim
}

async fn connected(sim: &SnmpSim, params: serde_json::Value, tags: Vec<Tag>) -> SnmpDriver {
    let mut d = SnmpDriver::with_env(&device(sim.port(), params, tags), env(&[("SNMP_COMMUNITY", "public")])).unwrap();
    d.connect().await.expect("connect");
    d
}

/// Plan the device's tags and read every block, as the worker does (one attempt each).
async fn read_all(d: &mut SnmpDriver, tags: &[Tag]) -> Result<HashMap<String, TagValue>, DriverError> {
    let refs: Vec<&Tag> = tags.iter().collect();
    let plan = d.plan(&refs);
    assert!(plan.invalid.is_empty(), "{:?}", plan.invalid);
    let mut out = HashMap::new();
    for b in &plan.blocks {
        out.extend(d.read(b.as_ref()).await?);
    }
    Ok(out)
}

fn value(m: &HashMap<String, TagValue>, name: &str) -> Option<Value> {
    m[name].value.clone()
}

fn tags_of_every_type() -> Vec<Tag> {
    vec![
        tag("Int", "1.3.6.1.4.1.54321.1.0", DType::Int32),
        tag("Gauge", ".1.3.6.1.4.1.54321.2.0", DType::Uint32),
        tag("Counter", "1.3.6.1.4.1.54321.3.0", DType::Uint32),
        tag("Float", "1.3.6.1.4.1.54321.4.0", DType::Float32),
        tag("Big", "1.3.6.1.4.1.54321.5.0", DType::Uint64),
        tag("Ip", "1.3.6.1.4.1.54321.6.0", DType::String),
        tag("Neg", "1.3.6.1.4.1.54321.7.0", DType::Int16),
        tag("Descr", "sysDescr.0", DType::String),
        tag("Up", "sysUpTime.0", DType::Uint32),
        tag("Same", "1.3.6.1.4.1.54321.1.0", DType::Float64),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn v2c_reads_every_type_and_each_tag_gets_its_own_quality() {
    let sim = sim().await;
    let mut tags = tags_of_every_type();
    tags.push(tag("Missing", "1.3.6.1.4.1.54321.99.0", DType::Int32));
    tags.push(tag("MissingInstance", "1.3.6.1.4.1.54321.1.5", DType::Int32));
    tags.push(tag("TooSmall", "1.3.6.1.4.1.54321.7.0", DType::Uint16));
    tags.push(tag("Word", "1.3.6.1.4.1.54321.4.0", DType::Int32));
    let mut d = connected(&sim, json!({"community_env": "SNMP_COMMUNITY"}), tags.clone()).await;
    let m = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(value(&m, "Int"), Some(Value::Int(42)));
    assert_eq!(value(&m, "Gauge"), Some(Value::Int(4_000_000_000)));
    assert_eq!(value(&m, "Counter"), Some(Value::Int(123_456)));
    assert_eq!(value(&m, "Float"), Some(Value::Float(21.5)));
    assert_eq!(value(&m, "Big"), Some(Value::UInt(u64::MAX - 1)));
    assert_eq!(value(&m, "Ip"), Some(Value::Str("192.0.2.7".into())));
    assert_eq!(value(&m, "Neg"), Some(Value::Int(-7)));
    assert_eq!(value(&m, "Descr"), Some(Value::Str("Simulated agent 1.0".into())));
    assert_eq!(value(&m, "Up"), Some(Value::Int(123_456)));
    assert_eq!(value(&m, "Same"), Some(Value::Float(42.0)));
    assert_eq!(m["Missing"].quality, Quality::BadConfig);
    assert_eq!(m["MissingInstance"].quality, Quality::BadConfig);
    assert_eq!(m["TooSmall"].quality, Quality::BadDecode);
    assert_eq!(m["Word"].quality, Quality::BadDecode, "text that is not a whole number");
    for good in ["Int", "Gauge", "Counter", "Float", "Big", "Ip", "Neg", "Descr", "Up", "Same"] {
        assert_eq!(m[good].quality, Quality::Good, "{good}");
        assert!(m[good].source_ts.is_some());
    }
    // the probe of connect, then 12 distinct OIDs in two requests of at most 10 (Same shares its OID with Int)
    assert_eq!(sim.counters().get, 1 + 2);
    assert_eq!(sim.counters().set, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn v1_pins_no_such_name_on_the_object_it_names_and_reads_the_rest() {
    let sim = sim().await;
    let mut tags = tags_of_every_type();
    tags.push(tag("Missing", "1.3.6.1.4.1.54321.99.0", DType::Int32));
    let mut d = connected(&sim, json!({"version": "1", "max_per_request": 20}), tags.clone()).await;
    let m = read_all(&mut d, &tags).await.unwrap();
    // an SNMPv1 agent has no Counter64: it answers noSuchName for that object too
    assert_eq!(m["Big"].quality, Quality::BadConfig);
    assert_eq!(m["Missing"].quality, Quality::BadConfig);
    assert_eq!(value(&m, "Int"), Some(Value::Int(42)));
    assert_eq!(value(&m, "Descr"), Some(Value::Str("Simulated agent 1.0".into())));
    assert_eq!(m.values().filter(|v| v.quality == Quality::Good).count(), 9);
    // the request failed twice (Missing, then Big) and was asked again each time without the object it named; plus the
    // connect probe
    assert_eq!(sim.counters().get, 1 + 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_too_big_answer_halves_the_request_for_good() {
    // a reply of more than 150 bytes does not fit this agent
    let sim =
        SnmpSim::start(SnmpOptions { max_message: 150, ..Default::default() }).await.unwrap().with_system("x", "y");
    let tags: Vec<Tag> =
        (1..=12).map(|i| tag(&format!("T{i}"), &format!("1.3.6.1.4.1.54321.{i}.0"), DType::Int32)).collect();
    for i in 1..=12 {
        sim.set(&format!("1.3.6.1.4.1.54321.{i}.0"), SimValue::Integer(i64::from(i)));
    }
    let mut d = connected(&sim, json!({"max_per_request": 12}), tags.clone()).await;
    let refs: Vec<&Tag> = tags.iter().collect();
    let plan = d.plan(&refs);
    assert_eq!(plan.blocks.len(), 1);
    assert_eq!(plan.blocks[0].wire_requests(), 1);
    let m = read_all(&mut d, &tags).await.unwrap();
    assert!(m.values().all(|v| v.quality == Quality::Good), "{m:?}");
    assert_eq!(value(&m, "T12"), Some(Value::Int(12)));
    let first = sim.counters().get;
    assert!(first > 3, "the first read had to split: {first} GETs with the probe");
    assert!(plan.blocks[0].wire_requests() > 1, "the plan now counts the smaller requests");
    // the next read starts with the size that fit: no more tooBig round trips than the number of requests
    read_all(&mut d, &tags).await.unwrap();
    let second = sim.counters().get - first;
    assert_eq!(second as usize, plan.blocks[0].wire_requests(), "no wasted request on the second read");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_datagram_is_a_comm_error_and_the_next_read_recovers() {
    let sim = sim().await;
    let tags = vec![tag("Int", "1.3.6.1.4.1.54321.1.0", DType::Int32)];
    let mut d = connected(&sim, json!({}), tags.clone()).await;
    sim.drop_next(1);
    let e = read_all(&mut d, &tags).await.unwrap_err();
    assert!(matches!(e, DriverError::Comm(_)) && e.to_string().contains("no answer within 400 ms"), "{e:?}");
    assert!(d.connected(), "UDP: the connection is not lost with a datagram");
    // a late answer must not be taken for the next one
    sim.delay_answers(600);
    assert!(read_all(&mut d, &tags).await.is_err());
    sim.delay_answers(0);
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    let m = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(value(&m, "Int"), Some(Value::Int(42)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_community_is_a_failed_connect_that_says_why() {
    let sim = sim().await;
    let mut d = SnmpDriver::with_env(
        &device(sim.port(), json!({"community_env": "SNMP_COMMUNITY"}), vec![]),
        env(&[("SNMP_COMMUNITY", "private")]),
    )
    .unwrap();
    let e = d.connect().await.unwrap_err();
    assert!(matches!(e, DriverError::ConnectionLost(_)), "{e:?}");
    let text = e.to_string();
    assert!(text.contains("no answer within 400 ms") && text.contains("wrong community"), "{text}");
    assert!(!text.contains("private"), "the community must not be in a message: {text}");
    assert!(!d.connected());
    assert_eq!(sim.counters().wrong_community, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_secret_comes_from_the_environment_and_a_missing_variable_is_named() {
    let sim = sim().await;
    // the community is the agent's own, read from the variable
    let sim2 = SnmpSim::start(SnmpOptions { community: "s3cr3t-community".into(), ..Default::default() })
        .await
        .unwrap()
        .with_system("x", "y");
    let mut d = SnmpDriver::with_env(
        &device(sim2.port(), json!({"community_env": "NET_COMM"}), vec![]),
        env(&[("NET_COMM", "s3cr3t-community")]),
    )
    .unwrap();
    d.connect().await.expect("the community from the variable");
    // no variable, no connect, and the message names the variable and nothing else
    let mut d =
        SnmpDriver::with_env(&device(sim.port(), json!({"community_env": "NET_COMM"}), vec![]), env(&[])).unwrap();
    let e = d.connect().await.unwrap_err().to_string();
    assert!(e.contains("environment variable NET_COMM") && e.contains("is not set"), "{e}");
    assert_eq!(sim.counters().get + sim.counters().wrong_community, 0, "nothing was sent without a community");
    // a device with no community_env asks with `public`
    let mut d = SnmpDriver::with_env(&device(sim.port(), json!({}), vec![]), env(&[])).unwrap();
    d.connect().await.expect("public");
}

#[tokio::test(flavor = "multi_thread")]
async fn getnext_tags_read_the_object_after_the_oid() {
    let sim = sim().await;
    let tags = vec![
        tag("FirstIf", "next:ifDescr", DType::String),
        tag("FirstOctets", "next:1.3.6.1.2.1.2.2.1.10", DType::Uint32),
        tag("After", "next:1.3.6.1.2.1.2.2.1.10.3", DType::Uint32),
        tag("Text", "next:ifDescr", DType::Uint32),
        tag("PastEnd", "next:1.3.6.1.4.1.54322", DType::Uint32),
    ];
    let mut d = connected(&sim, json!({}), tags.clone()).await;
    let m = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(value(&m, "FirstIf"), Some(Value::Str("eth0".into())));
    assert_eq!(value(&m, "FirstOctets"), Some(Value::Int(1000)));
    assert_eq!(value(&m, "After"), Some(Value::Int(42)), "the next object after the last row is in another subtree");
    assert_eq!(m["Text"].quality, Quality::BadDecode, "a text that is not a number");
    assert_eq!(m["PastEnd"].quality, Quality::BadConfig, "endOfMibView");
    assert_eq!(sim.counters().get_next, 4);
    // SNMPv1 has the same
    let mut d = connected(&sim, json!({"version": 1}), tags.clone()).await;
    let m = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(value(&m, "FirstIf"), Some(Value::Str("eth0".into())));
    assert_eq!(m["PastEnd"].quality, Quality::BadConfig, "noSuchName");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_walk_with_getbulk_and_with_getnext_finds_the_same_objects() {
    let sim = sim().await;
    for i in 1..=250 {
        sim.set(&format!("1.3.6.1.4.1.54321.50.{i}"), SimValue::Integer(i64::from(i)));
    }
    let root = [1, 3, 6, 1, 4, 1, 54321, 50];
    let mut bulk = connected(&sim, json!({"bulk_repetitions": 25}), vec![]).await;
    let (a, truncated) = bulk.walk(&root, 10_000).await.unwrap();
    assert!(!truncated);
    assert_eq!(a.len(), 250);
    assert_eq!(sim.counters().get_bulk, 11, "250 objects, 25 a request, one more to see the end");
    assert_eq!(sim.counters().get_next, 0);
    let mut next = connected(&sim, json!({"use_bulk": false}), vec![]).await;
    let (b, _) = next.walk(&root, 10_000).await.unwrap();
    assert_eq!(a, b);
    assert_eq!(sim.counters().get_next, 251);
    let mut v1 = connected(&sim, json!({"version": 1}), vec![]).await;
    let (c, _) = v1.walk(&root, 10_000).await.unwrap();
    assert_eq!(a, c, "SNMPv1 walks with GETNEXT");
    // the cap
    let (part, truncated) = bulk.walk(&root, 100).await.unwrap();
    assert!((part.len(), truncated) == (100, true));
    assert_eq!(sim.counters().get_bulk, 11 + 5, "100 objects take four requests and the fifth shows there is more");
    // an empty subtree
    let (none, truncated) = bulk.walk(&[1, 3, 6, 1, 4, 1, 54322], 100).await.unwrap();
    assert!(none.is_empty() && !truncated);
}

fn names(nodes: &[BrowseNode], parent: Option<&str>) -> Vec<String> {
    nodes.iter().filter(|n| n.parent.as_deref() == parent).map(|n| n.name.clone()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn browse_lists_folders_and_tags_without_reading_what_is_below_a_folder() {
    let sim = sim().await;
    // a big table the browse of mib-2 must not walk
    for i in 1..=2000 {
        sim.set(&format!("1.3.6.1.2.1.4.21.1.1.{i}"), SimValue::Ip([10, 0, (i / 256) as u8, (i % 256) as u8]));
    }
    let mut d = connected(&sim, json!({}), vec![]).await;
    let root = d.browse(&BrowseRequest::default()).await.unwrap();
    assert!(!root.truncated, "{:?}", root.notes);
    assert_eq!(names(&root.nodes, None), ["system", "interfaces", "ip"]);
    assert!(root.nodes.iter().all(|n| n.has_children && n.address.is_none()));
    let requests = sim.counters().get_bulk;
    assert!(requests <= 8, "{requests} requests for the top of mib-2");
    assert!(sim.counters().objects < 100, "the 2000-row table was not read: {}", sim.counters().objects);

    let system = d.browse(&BrowseRequest { parent: Some("1.3.6.1.2.1.1".into()), depth: 1, limit: 100 }).await.unwrap();
    assert_eq!(
        names(&system.nodes, Some("1.3.6.1.2.1.1")),
        ["sysDescr", "sysObjectID", "sysUpTime", "sysContact", "sysName", "sysLocation"]
    );
    let descr = &system.nodes[0];
    assert_eq!((descr.address.as_deref(), descr.dtype.as_deref()), (Some("1.3.6.1.2.1.1.1.0"), Some("string")));
    assert_eq!(descr.description.as_deref(), Some("OCTET STRING: Simulated agent 1.0"));
    let up = &system.nodes[2];
    assert_eq!(
        (up.dtype.as_deref(), up.description.as_deref()),
        (Some("uint32"), Some("TimeTicks (hundredths of a second)"))
    );
    assert_eq!(system.nodes[1].dtype.as_deref(), Some("string"), "an OBJECT IDENTIFIER reads as text");

    // a table column: one tag per row, named by the row
    let col =
        d.browse(&BrowseRequest { parent: Some("1.3.6.1.2.1.2.2.1.2".into()), depth: 1, limit: 100 }).await.unwrap();
    assert_eq!(names(&col.nodes, Some("1.3.6.1.2.1.2.2.1.2")), ["ifDescr_1", "ifDescr_2", "ifDescr_3"]);
    assert_eq!(col.nodes[1].address.as_deref(), Some("1.3.6.1.2.1.2.2.1.2.2"));

    // several levels at once, and the limit
    let all = d.browse(&BrowseRequest { parent: Some("1.3.6.1.2.1.2".into()), depth: 4, limit: 5000 }).await.unwrap();
    assert!(all.nodes.iter().any(|n| n.id == "1.3.6.1.2.1.2.2.1.10.3" && n.dtype.as_deref() == Some("uint32")));
    let few = d.browse(&BrowseRequest { parent: Some("1.3.6.1.2.1.2".into()), depth: 4, limit: 4 }).await.unwrap();
    assert!(few.truncated && few.nodes.len() == 4);

    // the generated tags are readable: browse, then read what it proposed
    let proposed: Vec<Tag> = col
        .nodes
        .iter()
        .map(|n| tag(&n.name, n.address.as_deref().unwrap(), DType::parse(n.dtype.as_deref().unwrap()).unwrap()))
        .collect();
    let m = read_all(&mut d, &proposed).await.unwrap();
    assert_eq!(value(&m, "ifDescr_3"), Some(Value::Str("eth2".into())));
    assert_eq!(sim.counters().set, 0);

    // the cap on what one listing reads
    let mut small = connected(&sim, json!({"max_walk": 100}), vec![]).await;
    let ip = small
        .browse(&BrowseRequest { parent: Some("1.3.6.1.2.1.4.21.1.1".into()), depth: 1, limit: 5000 })
        .await
        .unwrap();
    assert!(ip.truncated && ip.notes.iter().any(|n| n.contains("max_walk")), "{:?}", ip.notes);
    // a start that is not an OID
    let e = d.browse(&BrowseRequest { parent: Some("system".into()), depth: 1, limit: 10 }).await.unwrap_err();
    assert!(e.to_string().contains("not a folder"), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn identity_is_the_system_group() {
    let sim = sim().await;
    let mut d = connected(&sim, json!({}), vec![]).await;
    let id = d.identity().await;
    assert_eq!(id["model"], "Simulated agent 1.0");
    assert_eq!(id["name"], "r1");
    assert_eq!(id["object_id"], "1.3.6.1.4.1.8072.3.2.10");
    assert_eq!(id["uptime_s"], 1234.56);
    assert_eq!(id["location"], "Rack 4");
    assert_eq!(id["snmp_version"], "2c");
    // not connected: empty, no failure
    d.close().await;
    assert!(d.identity().await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_gets_leave_the_driver() {
    let sim = sim().await;
    let tags = tags_of_every_type();
    let mut d = connected(&sim, json!({}), tags.clone()).await;
    read_all(&mut d, &tags).await.unwrap();
    d.walk(&[1, 3, 6, 1, 2, 1, 1], 100).await.unwrap();
    d.browse(&BrowseRequest::default()).await.unwrap();
    d.identity().await;
    let c = sim.counters();
    assert_eq!((c.set, c.other, c.malformed), (0, 0, 0), "{c:?}");
    assert!(c.get > 0 && c.get_bulk > 0);
}

/// D-470: a number reads as an 8-bit dtype when it fits; BCD and date have no SNMP form and are refused when planning.
#[tokio::test]
async fn eight_bit_dtypes_fit_or_are_a_decode_error_and_bcd_and_date_are_refused() {
    let sim = sim().await;
    let tags = vec![
        tag("Small", "1.3.6.1.4.1.54321.1.0", DType::Uint8),
        tag("Signed", "1.3.6.1.4.1.54321.1.0", DType::Int8),
        tag("TooBig", "1.3.6.1.4.1.54321.5.0", DType::Uint8),
    ];
    let mut d = SnmpDriver::new(&device(sim.port(), json!({}), tags.clone())).unwrap();
    d.connect().await.unwrap();
    let v = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(v["Small"].value, Some(Value::Int(42)));
    assert_eq!(v["Signed"].value, Some(Value::Int(42)));
    assert_eq!(v["TooBig"].quality, Quality::BadDecode);
    let refused = [
        tag("b", "1.3.6.1.4.1.54321.1.0", DType::Bcd16),
        tag("l", "1.3.6.1.4.1.54321.1.0", DType::Bcd32),
        tag("d", "1.3.6.1.4.1.54321.1.0", DType::Date),
    ];
    let refs: Vec<&Tag> = refused.iter().collect();
    let plan = d.plan(&refs);
    assert!(plan.blocks.is_empty());
    assert!(plan.invalid["b"].contains("not BCD") && plan.invalid["l"].contains("not BCD"), "{:?}", plan.invalid);
    assert!(plan.invalid["d"].contains("dtype string"), "{:?}", plan.invalid);
}
