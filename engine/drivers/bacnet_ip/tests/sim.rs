//! The driver against the testkit's BACnet/IP device on loopback.

use std::collections::HashMap;
use std::time::Duration;

use opentag_bacnet::names::{self, property};
use opentag_bacnet::service::segmentation;
use opentag_bacnet::{BacValue, ObjectId};
use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::{BrowseRequest, Driver, DriverError, Plan};
use opentag_core::value::{Quality, TagValue, Value};
use opentag_driver_bacnet_ip::BacnetDriver;
use opentag_testkit::bacnet::Prop;
use opentag_testkit::{BacnetOptions, BacnetSim};
use serde_json::{json, Value as Json};

const DEGREES: u32 = 62;
const PERCENT: u32 = 98;

fn ai(i: u32) -> ObjectId {
    ObjectId::new(names::ANALOG_INPUT, i)
}

async fn sim_with(options: BacnetOptions) -> BacnetSim {
    let sim = BacnetSim::start(options).await.unwrap();
    sim.analog(names::ANALOG_INPUT, 1, "ZoneTemp", 21.5, DEGREES);
    sim.analog(names::ANALOG_INPUT, 2, "OutsideTemp", 4.0, DEGREES);
    sim.analog(names::ANALOG_OUTPUT, 1, "Valve", 40.0, PERCENT);
    sim.analog(names::ANALOG_VALUE, 3, "Setpoint", 19.0, DEGREES);
    sim.binary(names::BINARY_INPUT, 1, "FanRun", true);
    sim.binary(names::BINARY_OUTPUT, 1, "FanCmd", false);
    sim.binary(names::BINARY_VALUE, 2, "Enable", true);
    sim.multistate(names::MULTI_STATE_INPUT, 1, "Mode", 2, &["Off", "Auto", "Manual"]);
    sim.multistate(names::MULTI_STATE_OUTPUT, 1, "ModeCmd", 1, &["Off", "Auto"]);
    sim.multistate(names::MULTI_STATE_VALUE, 4, "Season", 3, &["Spring", "Summer", "Autumn", "Winter"]);
    sim
}

async fn sim() -> BacnetSim {
    sim_with(BacnetOptions::default()).await
}

fn device(id: &str, sim: &BacnetSim, params: Json) -> Device {
    let mut d = Device::new(id, "SITE", "BMS", "bacnet_ip", "127.0.0.1", i64::from(sim.port()), vec![]);
    d.timeout_ms = 400;
    d.params = params.as_object().unwrap().clone();
    d
}

fn tags(list: &[(&str, &str, DType)]) -> Vec<Tag> {
    list.iter().map(|(n, a, d)| Tag::new(n, a, *d)).collect()
}

fn plan(driver: &BacnetDriver, tags: &[Tag]) -> Plan {
    let plan = driver.plan_tags(tags);
    assert!(plan.invalid.is_empty(), "{:?}", plan.invalid);
    plan
}

async fn connected(device: &Device) -> BacnetDriver {
    let mut driver = BacnetDriver::new(device).unwrap();
    driver.connect().await.unwrap();
    driver
}

async fn cycle(driver: &mut BacnetDriver, plan: &Plan) -> Result<HashMap<String, TagValue>, DriverError> {
    let mut out = HashMap::new();
    for block in &plan.blocks {
        out.extend(driver.read(block.as_ref()).await?);
    }
    Ok(out)
}

async fn read(driver: &mut BacnetDriver, plan: &Plan) -> HashMap<String, TagValue> {
    cycle(driver, plan).await.unwrap()
}

fn good(values: &HashMap<String, TagValue>, name: &str) -> Value {
    let v = &values[name];
    assert_eq!(v.quality, Quality::Good, "{name}: {v:?}");
    v.value.clone().unwrap()
}

fn quality(values: &HashMap<String, TagValue>, name: &str) -> Quality {
    values[name].quality
}

fn float(f: f64) -> Value {
    Value::Float(f)
}

fn every_type() -> Vec<Tag> {
    tags(&[
        ("AI", "AI:1", DType::Float32),
        ("AI.units", "AI:1.Units", DType::String),
        ("AI.name", "AI:1.ObjectName", DType::String),
        ("AI.flags", "AnalogInput.1.StatusFlags", DType::Uint16),
        ("AO", "AnalogOutput.1.PresentValue", DType::Float32),
        ("AV", "AV:3.PV", DType::Float64),
        ("BI", "BI:1", DType::Bool),
        ("BO", "BO:1", DType::Bool),
        ("BV", "BV:2", DType::Uint16),
        ("MI", "MI:1", DType::Uint32),
        ("MO", "MO:1", DType::Int16),
        ("MV", "MSV:4", DType::Uint32),
        ("MV.states", "MV:4.StateText", DType::String),
        ("MV.winter", "MultiStateValue.4.StateText [4]", DType::String),
    ])
}

#[tokio::test]
async fn every_object_type_is_read_in_one_request() {
    let sim = sim().await;
    let mut d = connected(&device("t/types", &sim, json!({"device_instance": 1234, "max_per_request": 50}))).await;
    let info = d.info().unwrap();
    assert_eq!((info.instance, info.max_apdu, info.segmentation, info.vendor), (1234, 1476, 0, Some(999)));
    let p = plan(&d, &every_type());
    assert_eq!(p.blocks.len(), 1, "{:?}", p.blocks);
    let v = read(&mut d, &p).await;
    assert_eq!(good(&v, "AI"), float(21.5));
    assert_eq!(good(&v, "AI.units"), Value::Str("degrees-celsius".into()));
    assert_eq!(good(&v, "AI.name"), Value::Str("ZoneTemp".into()));
    assert_eq!(good(&v, "AI.flags"), Value::Int(0));
    assert_eq!(good(&v, "AO"), float(40.0));
    assert_eq!(good(&v, "AV"), float(19.0));
    assert_eq!(good(&v, "BI"), Value::Bool(true));
    assert_eq!(good(&v, "BO"), Value::Bool(false));
    assert_eq!(good(&v, "BV"), Value::Int(1));
    assert_eq!(good(&v, "MI"), Value::Int(2));
    assert_eq!(good(&v, "MO"), Value::Int(1));
    assert_eq!(good(&v, "MV"), Value::Int(3));
    assert_eq!(
        good(&v, "MV.states"),
        Value::List(["Spring", "Summer", "Autumn", "Winter"].map(|s| Value::Str(s.into())).to_vec())
    );
    assert_eq!(good(&v, "MV.winter"), Value::Str("Winter".into()));
    assert!(v["AI"].source_ts.is_some());
    let c = sim.counters();
    assert_eq!((c.who_is, c.read_property_multiple, c.read_property, c.other_services), (1, 1, 0, 0), "{c:?}");
}

#[tokio::test]
async fn status_flags_and_reliability_give_the_quality() {
    let sim = sim().await;
    sim.analog(names::ANALOG_INPUT, 5, "Five", 1.0, DEGREES);
    sim.analog(names::ANALOG_INPUT, 6, "Six", 1.0, DEGREES);
    let bad_sensor = [false, true, false, false];
    sim.status(ai(1), bad_sensor);
    sim.reliability(ai(1), 1); // no-sensor
    sim.status(ai(2), bad_sensor);
    sim.reliability(ai(2), 12); // communication-failure
    sim.status(ai(5), bad_sensor);
    sim.reliability(ai(5), 10); // configuration-error
    sim.status(ai(6), bad_sensor); // fault, and no reason given
    sim.status(ObjectId::new(names::ANALOG_VALUE, 3), [false, false, false, true]);
    sim.status(ObjectId::new(names::BINARY_VALUE, 2), [true, false, true, false]);
    let mut d = connected(&device("t/quality", &sim, json!({}))).await;
    let p = plan(
        &d,
        &tags(&[
            ("sensor", "AI:1", DType::Float32),
            ("comm", "AI:2", DType::Float32),
            ("config", "AI:5", DType::Float32),
            ("fault", "AI:6", DType::Float32),
            ("oos", "AV:3", DType::Float32),
            ("alarm", "BV:2", DType::Bool),
            ("fine", "BI:1", DType::Bool),
            ("sensor.oos", "AI:1.OutOfService", DType::Bool),
            ("sensor.reliability", "AI:1.Reliability", DType::String),
        ]),
    );
    assert_eq!(p.blocks[0].wire_requests(), 1);
    let v = read(&mut d, &p).await;
    assert_eq!(quality(&v, "sensor"), Quality::BadDecode);
    assert_eq!(quality(&v, "comm"), Quality::BadComm);
    assert_eq!(quality(&v, "config"), Quality::BadConfig);
    assert_eq!(quality(&v, "fault"), Quality::BadDecode);
    assert_eq!(quality(&v, "oos"), Quality::Stale);
    assert_eq!(good(&v, "alarm"), Value::Bool(true));
    assert_eq!(good(&v, "fine"), Value::Bool(true));
    // only the present value is judged: the rest of a faulted object reads good
    assert_eq!(good(&v, "sensor.oos"), Value::Bool(false));
    assert_eq!(good(&v, "sensor.reliability"), Value::Str("no-sensor".into()));
    // one request for the values, one for the reliability of the faulted objects; then budgeted for both
    assert_eq!(sim.counters().read_property_multiple, 2);
    assert_eq!(p.blocks[0].wire_requests(), 2);
}

#[tokio::test]
async fn an_unknown_object_or_property_fails_alone() {
    for whole in [false, true] {
        let sim = sim().await;
        sim.faults(|f| f.whole_error_for_unknown_object = whole);
        let mut d = connected(&device("t/unknown", &sim, json!({}))).await;
        let p = plan(
            &d,
            &tags(&[
                ("here", "AI:1", DType::Float32),
                ("gone", "AI:99", DType::Float32),
                ("no_units", "BI:1.Units", DType::String),
                ("past", "MV:4.StateText[9]", DType::String),
                ("not_array", "AI:1.ObjectName[1]", DType::String),
            ]),
        );
        let v = read(&mut d, &p).await;
        assert_eq!(good(&v, "here"), float(21.5), "whole={whole}");
        for name in ["gone", "no_units", "past", "not_array"] {
            assert_eq!(quality(&v, name), Quality::BadConfig, "{name} whole={whole}");
        }
    }
}

#[tokio::test]
async fn a_device_without_read_property_multiple_is_read_one_property_at_a_time() {
    let sim = sim().await;
    sim.faults(|f| f.no_read_property_multiple = true);
    let mut d = connected(&device("t/single", &sim, json!({}))).await;
    let p = plan(&d, &tags(&[("a", "AI:1", DType::Float32), ("b", "BI:1", DType::Bool)]));
    assert_eq!(p.blocks[0].wire_requests(), 1);
    let v = read(&mut d, &p).await;
    assert_eq!(good(&v, "a"), float(21.5));
    assert_eq!(good(&v, "b"), Value::Bool(true));
    let first = sim.counters();
    assert_eq!((first.read_property_multiple, first.read_property), (1, 4), "{first:?}");
    assert_eq!(p.blocks[0].wire_requests(), 4);
    read(&mut d, &p).await;
    assert_eq!(sim.counters().read_property_multiple, 1, "it is not tried again");

    // configured so, it is never tried
    let mut d = connected(&device("t/single2", &sim, json!({"read_method": "single"}))).await;
    let p = plan(&d, &tags(&[("a", "AI:1", DType::Float32)]));
    assert_eq!(p.blocks[0].wire_requests(), 2);
    assert_eq!(good(&read(&mut d, &p).await, "a"), float(21.5));
    assert_eq!(sim.counters().read_property_multiple, 1);
}

#[tokio::test]
async fn requests_fit_the_device_and_big_replies_come_in_segments() {
    let sim = sim_with(BacnetOptions { max_apdu: 128, ..BacnetOptions::default() }).await;
    let long = "a rather long description that does not fit one small APDU ".repeat(6);
    sim.set(ai(1), property::DESCRIPTION, Prop::One(BacValue::Text(long.clone())));
    for i in 100..140 {
        sim.analog(names::ANALOG_VALUE, i, &format!("Extra{i}"), i as f32, PERCENT);
    }
    let mut d = connected(&device("t/segments", &sim, json!({}))).await;
    assert_eq!(d.info().unwrap().max_apdu, 128);
    let mut list = vec![("text".to_string(), "AI:1.Description".to_string(), DType::String)];
    list.extend((100..140).map(|i| (format!("v{i}"), format!("AV:{i}"), DType::Float32)));
    let list: Vec<Tag> = list.iter().map(|(n, a, t)| Tag::new(n, a, *t)).collect();
    let p = plan(&d, &list);
    assert!(p.blocks[0].wire_requests() > 1, "planned for 1476, split for 128");
    let v = read(&mut d, &p).await;
    assert_eq!(good(&v, "text"), Value::Str(long.clone()));
    for i in 100..140 {
        assert_eq!(good(&v, &format!("v{i}")), float(f64::from(i)));
    }
    let c = sim.counters();
    assert!(c.largest_request <= 128, "{c:?}");
    assert!(c.segments_sent >= 4 && c.segment_acks >= 2, "{c:?}");
    assert_eq!(c.negative_acks, 0);
    // a lost segment is asked for again
    sim.faults(|f| f.lose_segment = Some(2));
    assert_eq!(good(&read(&mut d, &p).await, "text"), Value::Str(long));
    assert!(sim.counters().negative_acks >= 1, "{:?}", sim.counters());
}

#[tokio::test]
async fn a_reply_that_cannot_be_segmented_halves_the_request() {
    let sim =
        sim_with(BacnetOptions { max_apdu: 206, segmentation: segmentation::NONE, ..BacnetOptions::default() }).await;
    // longer than the planner's guess for a text
    for (i, o) in [ai(1), ai(2)].into_iter().enumerate() {
        sim.set(o, property::DESCRIPTION, Prop::One(BacValue::Text(format!("{i}").repeat(110))));
    }
    sim.set(ai(1), property::OBJECT_NAME, Prop::One(BacValue::Text("n".repeat(300))));
    let mut d = connected(&device("t/halves", &sim, json!({}))).await;
    let p = plan(
        &d,
        &tags(&[
            ("d1", "AI:1.Description", DType::String),
            ("d2", "AI:2.Description", DType::String),
            ("never", "AI:1.ObjectName", DType::String),
            ("v", "AI:1", DType::Float32),
        ]),
    );
    let v = read(&mut d, &p).await;
    assert_eq!(good(&v, "d1"), Value::Str("0".repeat(110)));
    assert_eq!(good(&v, "d2"), Value::Str("1".repeat(110)));
    assert_eq!(good(&v, "v"), float(21.5));
    assert_eq!(quality(&v, "never"), Quality::BadDecode, "it fits no reply");
}

#[tokio::test]
async fn no_reply_is_a_communication_error_and_late_replies_are_ignored() {
    let sim = sim().await;
    let mut d = connected(&device("t/mute", &sim, json!({}))).await;
    let p = plan(&d, &tags(&[("a", "AI:1", DType::Float32)]));
    sim.faults(|f| f.mute = true);
    let e = cycle(&mut d, &p).await.unwrap_err();
    assert!(matches!(&e, DriverError::Comm(m) if m.contains("no reply within 400 ms")), "{e:?}");
    sim.faults(|f| {
        f.mute = false;
        f.delay = Some(Duration::from_millis(600));
    });
    assert!(matches!(cycle(&mut d, &p).await, Err(DriverError::Comm(_))));
    sim.faults(|f| f.delay = None);
    sim.present_value(ai(1), BacValue::Real(30.0));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(good(&read(&mut d, &p).await, "a"), float(30.0), "not the late reply of the request before");
}

#[tokio::test]
async fn connecting_checks_who_answers() {
    let sim = sim().await;
    let mut d = BacnetDriver::new(&device("t/wrong", &sim, json!({"device_instance": 99}))).unwrap();
    let e = d.connect().await.unwrap_err();
    assert!(
        matches!(&e, DriverError::ConnectionLost(m) if m.contains("instance 1234, not 99") || m.contains("failed")),
        "{e:?}"
    );
    assert!(!d.connected());
    // a device that does not answer a unicast Who-Is is asked for its device object
    sim.faults(|f| f.silent_who_is = true);
    for params in [json!({}), json!({"device_instance": 1234})] {
        let d = connected(&device("t/silent", &sim, params)).await;
        let i = d.info().unwrap();
        assert_eq!((i.instance, i.max_apdu, i.segmentation, i.vendor), (1234, 1476, 0, None));
    }
    sim.faults(|f| f.mute = true);
    let mut d = BacnetDriver::new(&device("t/dead", &sim, json!({}))).unwrap();
    let e = d.connect().await.unwrap_err();
    assert!(matches!(&e, DriverError::ConnectionLost(m) if m.contains("no I-Am")), "{e:?}");
}

#[tokio::test]
async fn a_foreign_device_discovers_through_a_bbmd_and_stays_registered() {
    let sim = sim().await;
    let bbmd = format!("127.0.0.1:{}", sim.port());
    let params = json!({"discover": true, "device_instance": 1234, "bbmd": bbmd, "bbmd_ttl": 10});
    let mut dev = device("t/bbmd", &sim, params.clone());
    dev.host = "192.0.2.255".into(); // not used with a BBMD
    let mut d = connected(&dev).await;
    let p = plan(&d, &tags(&[("a", "AI:1", DType::Float32)]));
    assert_eq!(good(&read(&mut d, &p).await, "a"), float(21.5));
    assert_eq!(sim.counters().registrations, 1);
    tokio::time::sleep(Duration::from_millis(5600)).await;
    assert_eq!(sim.counters().registrations, 2, "renewed at half the time-to-live");
    d.close().await;

    sim.faults(|f| f.refuse_registration = true);
    let mut d = BacnetDriver::new(&dev).unwrap();
    let e = d.connect().await.unwrap_err();
    assert!(
        matches!(&e, DriverError::ConnectionLost(m) if m.contains("refused the foreign device registration")),
        "{e:?}"
    );
}

#[tokio::test]
async fn a_device_behind_a_router_is_addressed_by_network_and_mac() {
    let sim = sim_with(BacnetOptions { routed: Some((5, vec![0x0B])), ..BacnetOptions::default() }).await;
    for params in [
        json!({"network": 5, "mac": "0B"}),
        json!({"network": 5, "device_instance": 1234}),
        json!({"network": 5, "mac": "0B", "device_instance": 1234}),
    ] {
        let mut d = connected(&device("t/routed", &sim, params.clone())).await;
        let p = plan(&d, &tags(&[("a", "AI:1", DType::Float32), ("c", "BI:1 COV", DType::Bool)]));
        let v = read(&mut d, &p).await;
        assert_eq!(good(&v, "a"), float(21.5), "{params}");
        assert_eq!(good(&v, "c"), Value::Bool(true), "{params}");
        d.close().await;
    }
    let mut d = BacnetDriver::new(&device("t/routed2", &sim, json!({"network": 6, "device_instance": 1234}))).unwrap();
    let e = d.connect().await.unwrap_err();
    assert!(matches!(&e, DriverError::ConnectionLost(m) if m.contains("network 6")), "{e:?}");
}

fn cov_tags() -> Vec<Tag> {
    tags(&[("t", "AI:1 COV", DType::Float32), ("on", "BinaryValue.2.PresentValue COV", DType::Bool)])
}

#[tokio::test]
async fn cov_values_arrive_without_reads() {
    let sim = sim().await;
    let mut d = connected(&device("t/cov", &sim, json!({}))).await;
    let p = plan(&d, &cov_tags());
    assert_eq!(p.blocks.len(), 2, "an object each");
    let v = read(&mut d, &p).await;
    assert_eq!((good(&v, "t"), good(&v, "on")), (float(21.5), Value::Bool(true)));
    let first = sim.counters();
    assert_eq!((first.subscribe, first.read_property, first.read_property_multiple), (2, 0, 0), "{first:?}");
    // two changes between two scans: the newest counts
    sim.present_value(ai(1), BacValue::Real(22.0));
    sim.present_value(ai(1), BacValue::Real(23.0));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let v = read(&mut d, &p).await;
    assert_eq!(good(&v, "t"), float(23.0));
    let arrived = v["t"].source_ts.unwrap();
    let again = read(&mut d, &p).await;
    assert_eq!(again["t"].source_ts.unwrap(), arrived, "the notification's arrival time");
    assert_eq!(sim.counters().subscribe, 2);
    // a notification carries the flags; reliability is read once for it
    sim.reliability(ai(1), 2); // over-range
    sim.status(ai(1), [false, true, false, false]);
    tokio::time::sleep(Duration::from_millis(100)).await;
    for _ in 0..3 {
        assert_eq!(quality(&read(&mut d, &p).await, "t"), Quality::BadDecode);
    }
    assert_eq!(sim.counters().read_property, 1, "{:?}", sim.counters());
    assert_eq!(sim.subscriptions(), 2);
    d.close().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!((sim.counters().cancel, sim.subscriptions()), (2, 0));
    assert_eq!(sim.counters().other_services, 0);
}

#[tokio::test]
async fn cov_falls_back_to_polling_when_refused() {
    let sim = sim().await;
    sim.faults(|f| f.refuse_cov = true);
    let mut d = connected(&device("t/refused", &sim, json!({}))).await;
    let p = plan(&d, &cov_tags());
    for n in 1..=3 {
        let v = read(&mut d, &p).await;
        assert_eq!((good(&v, "t"), good(&v, "on")), (float(21.5), Value::Bool(true)));
        let c = sim.counters();
        assert_eq!((c.subscribe, c.read_property_multiple), (2, 2 * n), "{c:?}");
    }
    // an object that does not exist: bad_config, like a polled one
    sim.faults(|f| f.refuse_cov = false);
    let p = plan(&d, &tags(&[("gone", "AI:77 COV", DType::Float32)]));
    assert_eq!(quality(&read(&mut d, &p).await, "gone"), Quality::BadConfig);
}

#[tokio::test]
async fn cov_is_renewed_and_a_silent_subscription_is_checked() {
    let sim = sim().await;
    let fan = ObjectId::new(names::BINARY_INPUT, 1);
    let mut d = connected(&device("t/renew", &sim, json!({"cov_lifetime": 10, "cov_poll": 2}))).await;
    let p = plan(&d, &tags(&[("on", "BI:1 COV", DType::Bool)]));
    assert_eq!(good(&read(&mut d, &p).await, "on"), Value::Bool(true));
    // the device restarts and forgets: nothing is notified any more
    sim.restart();
    sim.present_value(fan, BacValue::Enumerated(0));
    assert_eq!(good(&read(&mut d, &p).await, "on"), Value::Bool(true), "not yet noticed");
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert_eq!(good(&read(&mut d, &p).await, "on"), Value::Bool(false), "read to make sure");
    assert_eq!(good(&read(&mut d, &p).await, "on"), Value::Bool(false));
    assert_eq!((sim.counters().subscribe, sim.subscriptions()), (2, 1), "subscribed again");
    // renewed at half the lifetime
    tokio::time::sleep(Duration::from_millis(5100)).await;
    read(&mut d, &p).await;
    assert_eq!(sim.counters().subscribe, 3);
    // a mute device: the renewal or the check times out
    sim.faults(|f| f.mute = true);
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert!(matches!(cycle(&mut d, &p).await, Err(DriverError::Comm(_))));
}

#[tokio::test]
async fn a_small_analog_change_is_read_without_subscribing_again() {
    let sim = sim().await;
    let mut d = connected(&device("t/increment", &sim, json!({"cov_poll": 2}))).await;
    let p = plan(&d, &tags(&[("t", "AI:1 COV", DType::Float32)]));
    assert_eq!(good(&read(&mut d, &p).await, "t"), float(21.5));
    // as a change below the object's COV_Increment: the value moves, nothing is notified
    sim.faults(|f| f.never_notify = true);
    sim.present_value(ai(1), BacValue::Real(21.75));
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert_eq!(good(&read(&mut d, &p).await, "t"), float(21.75), "read to make sure");
    assert_eq!(good(&read(&mut d, &p).await, "t"), float(21.75));
    assert_eq!(sim.counters().subscribe, 1, "the subscription is not taken to be lost");
}

#[tokio::test]
async fn cov_without_notifications_is_read() {
    let sim = sim().await;
    sim.faults(|f| f.never_notify = true);
    let mut d = connected(&device("t/quiet", &sim, json!({"cov_poll": 0}))).await;
    let p = plan(&d, &tags(&[("t", "AI:1 COV", DType::Float32)]));
    assert_eq!(good(&read(&mut d, &p).await, "t"), float(21.5));
    assert_eq!(sim.counters().read_property_multiple, 1);
}

fn free_port() -> u16 {
    std::net::UdpSocket::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port()
}

#[tokio::test]
async fn devices_that_name_one_local_port_share_it() {
    let one = sim().await;
    let two = sim_with(BacnetOptions { instance: 2, ..BacnetOptions::default() }).await;
    two.present_value(ai(1), BacValue::Real(7.0));
    let port = free_port();
    let mut a = connected(&device("t/share-a", &one, json!({"local_port": port}))).await;
    let mut b = connected(&device("t/share-b", &two, json!({"local_port": port}))).await;
    let pa = plan(&a, &tags(&[("x", "AI:1", DType::Float32), ("c", "AI:2 COV", DType::Float32)]));
    let pb = plan(&b, &tags(&[("x", "AI:1", DType::Float32), ("c", "AI:2 COV", DType::Float32)]));
    for _ in 0..2 {
        assert_eq!(good(&read(&mut a, &pa).await, "x"), float(21.5));
        assert_eq!(good(&read(&mut b, &pb).await, "x"), float(7.0));
    }
    two.present_value(ai(2), BacValue::Real(8.0));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(good(&read(&mut a, &pa).await, "c"), float(4.0));
    assert_eq!(good(&read(&mut b, &pb).await, "c"), float(8.0));
    // closed and opened again on the same port
    a.close().await;
    b.close().await;
    a.connect().await.unwrap();
    assert_eq!(good(&read(&mut a, &pa).await, "x"), float(21.5));
}

#[tokio::test]
async fn browse_lists_the_object_list_with_names_and_units() {
    for options in [
        BacnetOptions::default(),
        BacnetOptions { max_apdu: 50, ..BacnetOptions::default() },
        BacnetOptions { max_apdu: 128, segmentation: segmentation::NONE, ..BacnetOptions::default() },
    ] {
        let sim = sim_with(options.clone()).await;
        sim.add(ObjectId::new(17, 1), [(property::OBJECT_NAME, Prop::One(BacValue::Text("Week".into())))]);
        let mut d = connected(&device("t/browse", &sim, json!({}))).await;
        let root = d.browse(&BrowseRequest::default()).await.unwrap();
        let folders: Vec<&str> = root.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(
            folders,
            [
                "AnalogInput",
                "AnalogOutput",
                "AnalogValue",
                "BinaryInput",
                "BinaryOutput",
                "BinaryValue",
                "MultiStateInput",
                "MultiStateOutput",
                "MultiStateValue"
            ],
            "{options:?}"
        );
        assert!(root.nodes.iter().all(|n| n.has_children && !n.selectable()));
        assert_eq!(root.nodes[0].note.as_deref(), Some("2 objects"));
        assert!(root.notes[0].contains("1 Schedule"), "{:?}", root.notes);
        let inputs =
            d.browse(&BrowseRequest { parent: Some("AnalogInput".into()), ..BrowseRequest::default() }).await.unwrap();
        let rows: Vec<(&str, &str, &str, &str)> = inputs
            .nodes
            .iter()
            .map(|n| {
                (
                    n.name.as_str(),
                    n.address.as_deref().unwrap(),
                    n.dtype.as_deref().unwrap(),
                    n.description.as_deref().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("ZoneTemp", "AI:1", "float32", "ZoneTemp description [°C]"),
                ("OutsideTemp", "AI:2", "float32", "OutsideTemp description [°C]")
            ]
        );
        let all = d.browse(&BrowseRequest { depth: 8, ..BrowseRequest::default() }).await.unwrap();
        let found: Vec<Tag> = all
            .nodes
            .iter()
            .filter(|n| n.selectable())
            .map(|n| Tag::new(&n.name, n.address.as_deref().unwrap(), serde_json::from_value(json!(n.dtype)).unwrap()))
            .collect();
        assert_eq!(found.len(), 10);
        assert!(!all.truncated);
        // every generated address plans and reads good
        let p = plan(&d, &found);
        let values = read(&mut d, &p).await;
        assert!(values.values().all(|v| v.quality == Quality::Good), "{values:?}");
        let few = d.browse(&BrowseRequest { depth: 2, limit: 12, ..BrowseRequest::default() }).await.unwrap();
        assert_eq!((few.nodes.len(), few.truncated), (12, true));
        assert!(d.browse(&BrowseRequest { parent: Some("Nothing".into()), ..BrowseRequest::default() }).await.is_err());
        assert_eq!(sim.counters().other_services, 0);
    }
}

fn array_tag(name: &str, address: &str, dtype: DType, dims: &[u32]) -> Tag {
    Tag { array: Some(dims.to_vec()), ..Tag::new(name, address, dtype) }
}

/// Array tags (D-506): a BACnet array or list read whole with ReadProperty-in-RPM, element by element, exactly the
/// declared length.
#[tokio::test]
async fn an_array_tag_reads_a_whole_bacnet_array_with_its_declared_length() {
    let sim = sim().await;
    let ao1 = ObjectId::new(names::ANALOG_OUTPUT, 1);
    let mut slots = vec![BacValue::Null; 16];
    slots[7] = BacValue::Real(40.0);
    sim.set(ao1, property::PRIORITY_ARRAY, Prop::Array(slots));
    let mut d = connected(&device("t/arrays", &sim, json!({}))).await;
    let t = vec![
        array_tag("states", "MV:4.StateText", DType::String, &[4]),
        array_tag("short", "MV:4.StateText", DType::String, &[3]),
        array_tag("long", "MV:4.StateText", DType::String, &[5]),
        array_tag("slots", "AO:1.PriorityArray", DType::String, &[16]),
        array_tag("numbers", "AO:1.PriorityArray", DType::Float32, &[16]),
        // the same property without the field is what it was: a list of whatever length the device holds
        Tag::new("plain", "MV:4.StateText", DType::String),
        Tag::new("present", "AO:1", DType::Float32),
    ];
    let p = plan(&d, &t);
    assert_eq!(p.blocks.len(), 1, "one ReadPropertyMultiple for every tag: {:?}", p.blocks);
    let v = read(&mut d, &p).await;
    let text = |l: &[&str]| Value::List(l.iter().map(|s| Value::Str((*s).into())).collect());
    assert_eq!(good(&v, "states"), text(&["Spring", "Summer", "Autumn", "Winter"]));
    assert_eq!(good(&v, "plain"), text(&["Spring", "Summer", "Autumn", "Winter"]));
    // a length that is not the device's is bad_decode, whichever way it is wrong
    assert_eq!(quality(&v, "short"), Quality::BadDecode);
    assert_eq!(quality(&v, "long"), Quality::BadDecode);
    // sixteen priorities: Null is the text null, and a numeric dtype refuses the Null instead of inventing a number
    let Value::List(slots) = good(&v, "slots") else { panic!("a list") };
    assert_eq!(slots.len(), 16);
    assert_eq!((&slots[0], &slots[7]), (&Value::Str("null".into()), &Value::Str("40".into())));
    assert_eq!(quality(&v, "numbers"), Quality::BadDecode);
    assert_eq!(good(&v, "present"), float(40.0));
    // once every slot holds a number, the numeric array reads
    sim.set(ao1, property::PRIORITY_ARRAY, Prop::Array((0..16).map(|i| BacValue::Real(i as f32)).collect()));
    let v = read(&mut d, &p).await;
    assert_eq!(good(&v, "numbers"), Value::List((0..16).map(|i| float(f64::from(i))).collect()));
}

#[tokio::test]
async fn what_a_bacnet_property_cannot_hold_as_an_array_is_refused_with_the_reason() {
    let sim = sim().await;
    let d = BacnetDriver::new(&device("t/array_refusals", &sim, json!({}))).unwrap();
    let t = vec![
        array_tag("present", "AI:1", DType::Float32, &[4]),
        array_tag("indexed", "MV:4.StateText[1]", DType::String, &[4]),
        array_tag("covered", "AI:1 COV", DType::Float32, &[4]),
        array_tag("grid", "MV:4.StateText", DType::String, &[2, 2]),
        array_tag("objects", "DEV:1234.ObjectList", DType::Uint32, &[3]),
        array_tag("fine", "DEV:1234.ObjectList", DType::String, &[3]),
        array_tag("bcd", "AO:1.PriorityArray", DType::Bcd16, &[16]),
    ];
    let p = d.plan_tags(&t);
    let why = |n: &str| p.invalid.get(n).cloned().unwrap_or_default();
    assert!(why("present").contains("not a BACnet array"), "{:?}", p.invalid);
    assert!(why("indexed").contains("leave out the index"), "{:?}", p.invalid);
    assert!(why("covered").contains("is polled"), "{:?}", p.invalid);
    assert!(why("grid").contains("one-dimensional"), "{:?}", p.invalid);
    assert!(why("objects").contains("dtype string"), "{:?}", p.invalid);
    assert!(why("bcd").contains("not BCD"), "{:?}", p.invalid);
    assert_eq!(p.invalid.len(), 6, "{:?}", p.invalid);
    assert_eq!(p.blocks.iter().flat_map(|b| b.tags().to_vec()).collect::<Vec<_>>(), ["fine"]);
}

#[tokio::test]
async fn identity_comes_from_the_device_object() {
    let sim = sim().await;
    let mut d = connected(&device("t/identity", &sim, json!({}))).await;
    let i = d.identity().await;
    assert_eq!(i["vendor"], "opentag testkit");
    assert_eq!(i["model"], "bacnet-sim");
    assert_eq!(i["firmware"], "1.0");
    assert_eq!(i["object_name"], "SimDevice");
    assert_eq!(i["device_instance"], 1234);
    assert_eq!(i["segmentation"], "both");
}
