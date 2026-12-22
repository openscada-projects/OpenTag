//! The `bacnet_ip` driver against rusty-bacnet's B/IP server on loopback: another implementation of both the
//! protocol and the object model (ADR-0016 §5, D-301).

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::Duration;

use bacnet_objects::analog::{AnalogInputObject, AnalogOutputObject, AnalogValueObject};
use bacnet_objects::binary::{BinaryInputObject, BinaryValueObject};
use bacnet_objects::device_identity::{build_database_with_extra, DeviceIdentity};
use bacnet_objects::multistate::{MultiStateInputObject, MultiStateValueObject};
use bacnet_objects::present_value_access::PresentValueAccess;
use bacnet_objects::traits::BACnetObject;
use bacnet_server::server::BACnetServer;
use bacnet_server::LocalCommandSource;
use bacnet_transport::bbmd::ForeignDevicePolicy;
use bacnet_transport::bip::{BbmdOptions, BipMode, BipTransport};
use bacnet_types::enums::{EngineeringUnits, ObjectType, PropertyIdentifier, Segmentation, ServiceSupported};
use bacnet_types::primitives::{ObjectIdentifier, PropertyValue};
use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::{BrowseRequest, Driver, Plan, SubscribeGroup, SubscribeRequest};
use opentag_core::push::{PushQueue, PushUpdate};
use opentag_core::value::{Quality, TagValue, Value};
use opentag_driver_bacnet_ip::BacnetDriver;
use serde_json::{json, Value as Json};

const INSTANCE: u32 = 3001;
/// Extra analog values, so the object list does not fit a small APDU.
const EXTRA: u32 = 80;

fn objects() -> Vec<Box<dyn BACnetObject>> {
    let mut ai = AnalogInputObject::new(1, "ZoneTemp", EngineeringUnits::DEGREES_CELSIUS).unwrap();
    ai.set_present_value(21.5);
    ai.set_description("Zone temperature");
    let ao = AnalogOutputObject::new(1, "Valve", EngineeringUnits::PERCENT).unwrap();
    let av =
        AnalogValueObject::with_access(3, "Setpoint", EngineeringUnits::DEGREES_CELSIUS, PresentValueAccess::Writable)
            .unwrap();
    let mut bi = BinaryInputObject::new(1, "FanRun").unwrap();
    bi.set_present_value(1);
    let bv = BinaryValueObject::new(2, "Enable").unwrap();
    let mut mi = MultiStateInputObject::new(1, "Mode", 3).unwrap();
    mi.set_present_value(2);
    let mv = MultiStateValueObject::new(4, "Season", 4).unwrap();
    let mut out: Vec<Box<dyn BACnetObject>> =
        vec![Box::new(ai), Box::new(ao), Box::new(av), Box::new(bi), Box::new(bv), Box::new(mi), Box::new(mv)];
    for i in 0..EXTRA {
        let mut v =
            AnalogValueObject::new(100 + i, format!("Extra analog value {i:03}"), EngineeringUnits::NO_UNITS).unwrap();
        v.set_relinquish_default(i as f32).unwrap();
        out.push(Box::new(v));
    }
    out
}

async fn server(max_apdu: u16, mode: BipMode) -> (BACnetServer<BipTransport>, u16) {
    let identity = DeviceIdentity::new(INSTANCE, 260)
        .unwrap()
        .with_max_apdu(max_apdu)
        .unwrap()
        .with_segmentation(Segmentation::BOTH)
        .with_name("RustyDevice")
        .with_services(&[
            ServiceSupported::READ_PROPERTY,
            ServiceSupported::READ_PROPERTY_MULTIPLE,
            ServiceSupported::SUBSCRIBE_COV,
            ServiceSupported::WHO_IS,
        ]);
    let database = build_database_with_extra(&identity, objects()).unwrap();
    let server = BACnetServer::bip_builder()
        .interface(Ipv4Addr::LOCALHOST)
        .port(0)
        .broadcast_address(Ipv4Addr::LOCALHOST)
        .mode(mode)
        .device(identity)
        .database(database)
        .build()
        .await
        .expect("rusty-bacnet server");
    let mac = server.local_mac().to_vec();
    let port = u16::from_be_bytes([mac[4], mac[5]]);
    (server, port)
}

fn device(id: &str, port: u16, params: Json) -> Device {
    let mut d = Device::new(id, "PEER", "RUSTY", "bacnet_ip", "127.0.0.1", i64::from(port), vec![]);
    d.timeout_ms = 2000;
    d.params = params.as_object().unwrap().clone();
    d
}

async fn connected(d: &Device) -> BacnetDriver {
    let mut driver = BacnetDriver::new(d).unwrap();
    driver.connect().await.expect("connect");
    driver
}

fn plan(driver: &BacnetDriver, tags: &[(&str, &str, DType)]) -> Plan {
    let tags: Vec<Tag> = tags.iter().map(|(n, a, d)| Tag::new(n, a, *d)).collect();
    let p = driver.plan_tags(&tags);
    assert!(p.invalid.is_empty(), "{:?}", p.invalid);
    p
}

async fn read(driver: &mut BacnetDriver, plan: &Plan) -> HashMap<String, TagValue> {
    let mut out = HashMap::new();
    for block in &plan.blocks {
        out.extend(driver.read(block.as_ref()).await.expect("read"));
    }
    out
}

/// What the sink delivers, added to `seen`, until `want` says it is enough (4 s at most).
async fn gather(queue: &PushQueue, mut seen: Vec<PushUpdate>, want: &dyn Fn(&[PushUpdate]) -> bool) -> Vec<PushUpdate> {
    for _ in 0..80 {
        seen.extend(queue.take());
        if want(&seen) {
            return seen;
        }
        let _ = tokio::time::timeout(Duration::from_millis(50), queue.changed()).await;
    }
    panic!("no notification in 4 s: {seen:?}");
}

fn good(values: &HashMap<String, TagValue>, name: &str) -> Value {
    let v = &values[name];
    assert_eq!(v.quality, Quality::Good, "{name}: {v:?}");
    v.value.clone().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_driver_reads_rusty_bacnet_objects() {
    let (mut server, port) = server(1476, BipMode::Normal).await;
    let mut d = connected(&device("peer/read", port, json!({"device_instance": INSTANCE}))).await;
    assert_eq!(d.info().unwrap().instance, INSTANCE);
    let p = plan(
        &d,
        &[
            ("temp", "AI:1", DType::Float32),
            ("temp.units", "AI:1.Units", DType::String),
            ("temp.name", "AI:1.ObjectName", DType::String),
            ("temp.desc", "AI:1.Description", DType::String),
            ("valve", "AO:1", DType::Float32),
            ("setpoint", "AV:3", DType::Float32),
            ("fan", "BI:1", DType::Bool),
            ("enable", "BV:2", DType::Bool),
            ("mode", "MI:1", DType::Uint32),
            ("season", "MV:4", DType::Uint32),
            ("states", "MV:4.NumberOfStates", DType::Uint16),
            ("e7", "AV:107", DType::Float32),
            ("gone", "AI:55", DType::Float32),
        ],
    );
    let v = read(&mut d, &p).await;
    assert_eq!(good(&v, "temp"), Value::Float(21.5));
    assert_eq!(good(&v, "temp.units"), Value::Str("degrees-celsius".into()));
    assert_eq!(good(&v, "temp.name"), Value::Str("ZoneTemp".into()));
    assert_eq!(good(&v, "temp.desc"), Value::Str("Zone temperature".into()));
    assert_eq!(good(&v, "valve"), Value::Float(0.0));
    assert_eq!(good(&v, "fan"), Value::Bool(true));
    assert_eq!(good(&v, "enable"), Value::Bool(false));
    assert_eq!(good(&v, "mode"), Value::Int(2));
    assert_eq!(good(&v, "season"), Value::Int(1));
    assert_eq!(good(&v, "states"), Value::Int(4));
    assert_eq!(good(&v, "e7"), Value::Float(7.0));
    assert_eq!(v["gone"].quality, Quality::BadConfig);
    let id = d.identity().await;
    assert_eq!(id["object_name"], "RustyDevice");
    assert_eq!(id["vendor_id"], 260);
    d.close().await;
    server.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_object_list_arrives_in_segments_and_browses() {
    let (mut server, port) = server(206, BipMode::Normal).await;
    let mut d = connected(&device("peer/browse", port, json!({}))).await;
    assert_eq!(d.info().unwrap().max_apdu, 206);
    let list = d.object_list().await.expect("object list");
    assert!(list.len() >= (7 + EXTRA) as usize, "{}", list.len());
    let all = d.browse(&BrowseRequest { depth: 2, ..BrowseRequest::default() }).await.unwrap();
    let temp = all.nodes.iter().find(|n| n.address.as_deref() == Some("AI:1")).expect("AI:1");
    assert_eq!((temp.name.as_str(), temp.dtype.as_deref()), ("ZoneTemp", Some("float32")));
    assert_eq!(temp.description.as_deref(), Some("Zone temperature [°C]"));
    assert_eq!(all.nodes.iter().filter(|n| n.selectable()).count(), (7 + EXTRA) as usize);
    d.close().await;
    server.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn cov_notifications_from_rusty_bacnet_arrive() {
    let (mut server, port) = server(1476, BipMode::Normal).await;
    let mut d = connected(&device("peer/cov", port, json!({"cov_poll": 0}))).await;
    let p = plan(&d, &[("setpoint", "AV:3 COV", DType::Float32)]);
    let before = good(&read(&mut d, &p).await, "setpoint");
    assert_eq!(before, Value::Float(0.0));
    let oid = ObjectIdentifier::new(ObjectType::ANALOG_VALUE, 3).unwrap();
    server
        .write_local(
            &oid,
            PropertyIdentifier::PRESENT_VALUE,
            None,
            PropertyValue::Real(17.5),
            None,
            LocalCommandSource::ServerDevice,
        )
        .await
        .expect("local write");
    // with cov_poll 0 nothing is read again: the new value can only come from a notification
    let mut now = before;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        now = good(&read(&mut d, &p).await, "setpoint");
        if now == Value::Float(17.5) {
            break;
        }
    }
    assert_eq!(now, Value::Float(17.5));
    // out of service reaches the quality through the same notification path
    server
        .write_local(
            &oid,
            PropertyIdentifier::OUT_OF_SERVICE,
            None,
            PropertyValue::Boolean(true),
            None,
            LocalCommandSource::ServerDevice,
        )
        .await
        .expect("local write");
    let mut quality = Quality::Good;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        quality = read(&mut d, &p).await["setpoint"].quality;
        if quality != Quality::Good {
            break;
        }
    }
    assert_eq!(quality, Quality::Stale);
    d.close().await;
    server.stop().await.unwrap();
}

/// The push path (D-493) against another stack: SubscribeCOV, then every notification reaches the sink when it
/// arrives, with no read in between, and the driver's service call renews the subscription on the wire.
#[tokio::test(flavor = "multi_thread")]
async fn cov_notifications_from_rusty_bacnet_reach_the_push_sink_as_they_arrive() {
    let (mut server, port) = server(1476, BipMode::Normal).await;
    let mut d = connected(&device("peer/push", port, json!({"cov_poll": 0, "cov_lifetime": 10}))).await;
    let p = plan(&d, &[("setpoint", "AV:3 COV", DType::Float32), ("fan", "BI:1 COV", DType::Bool)]);
    let request = SubscribeRequest { groups: vec![SubscribeGroup { rate_ms: 60_000, blocks: p.blocks.clone() }] };
    let queue = PushQueue::new(64);
    let answer = d.subscribe(&request, queue.open()).await.expect("subscribe");
    assert!(answer.refused.is_empty(), "{:?}", answer.refused);
    assert!(answer.keepalive.is_some() && answer.service_in.is_some(), "{answer:?}");

    let mut seen: Vec<PushUpdate> = Vec::new();
    let value_of = |got: &[PushUpdate], tag: &str| {
        got.iter().rev().find(|u| u.tag == tag).map(|u| (u.value.quality, u.value.value.clone()))
    };
    // the notification a subscription is answered with
    seen = gather(&queue, seen, &|g| value_of(g, "setpoint").is_some() && value_of(g, "fan").is_some()).await;
    assert_eq!(value_of(&seen, "setpoint"), Some((Quality::Good, Some(Value::Float(0.0)))));
    assert_eq!(value_of(&seen, "fan"), Some((Quality::Good, Some(Value::Bool(true)))));

    let oid = ObjectIdentifier::new(ObjectType::ANALOG_VALUE, 3).unwrap();
    let write = |property: PropertyIdentifier, value: PropertyValue| {
        server.write_local(&oid, property, None, value, None, LocalCommandSource::ServerDevice)
    };
    write(PropertyIdentifier::PRESENT_VALUE, PropertyValue::Real(17.5)).await.expect("local write");
    seen = gather(&queue, seen, &|g| value_of(g, "setpoint") == Some((Quality::Good, Some(Value::Float(17.5))))).await;
    // out of service reaches the quality through the same notification path
    write(PropertyIdentifier::OUT_OF_SERVICE, PropertyValue::Boolean(true)).await.expect("local write");
    seen = gather(&queue, seen, &|g| value_of(g, "setpoint").is_some_and(|(q, _)| q == Quality::Stale)).await;
    assert!(seen.len() >= 4, "{seen:?}");
    // the wire work: a service call renews what is due and says when it next needs the wire
    let next = d.service().await.expect("service");
    assert!(next.is_some_and(|n| n <= Duration::from_secs(10)), "{next:?}");
    d.close().await;
    server.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_foreign_device_registers_with_rusty_bacnets_bbmd_and_discovers_through_it() {
    let mode = BipMode::Bbmd(BbmdOptions {
        foreign_device_policy: Some(ForeignDevicePolicy::default()),
        ..BbmdOptions::default()
    });
    let (mut server, port) = server(1476, mode).await;
    let bbmd = format!("127.0.0.1:{port}");
    let mut dev =
        device("peer/bbmd", port, json!({"bbmd": bbmd, "discover": true, "device_instance": INSTANCE, "bbmd_ttl": 60}));
    dev.host = "192.0.2.255".into();
    let mut d = connected(&dev).await;
    let p = plan(&d, &[("temp", "AI:1", DType::Float32)]);
    assert_eq!(good(&read(&mut d, &p).await, "temp"), Value::Float(21.5));
    d.close().await;
    server.stop().await.unwrap();
}
