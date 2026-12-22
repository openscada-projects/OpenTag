//! The planner, without a socket.

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::{Driver, Plan};
use opentag_driver_bacnet_ip::{BacnetBlock, BacnetDriver, Request};
use serde_json::{json, Value as Json};

fn driver(id: &str, params: Json) -> BacnetDriver {
    let mut d = Device::new(id, "SITE", "BMS", "bacnet_ip", "192.0.2.10", 47808, vec![]);
    d.params = params.as_object().unwrap().clone();
    BacnetDriver::new(&d).unwrap()
}

fn plan(d: &BacnetDriver, tags: &[(&str, &str, DType)]) -> Plan {
    let tags: Vec<Tag> = tags.iter().map(|(n, a, t)| Tag::new(n, a, *t)).collect();
    d.plan_tags(&tags)
}

fn describe(p: &Plan) -> Vec<String> {
    p.blocks.iter().map(|b| b.describe()).collect()
}

#[test]
fn objects_share_a_request_and_present_values_bring_their_flags() {
    let d = driver("p/share", json!({}));
    let p = plan(
        &d,
        &[
            ("b", "AI:2", DType::Float32),
            ("a", "AI:1", DType::Float32),
            ("a2", "AnalogInput.1.PresentValue", DType::Int16),
            ("units", "AI:1.Units", DType::String),
            ("bv", "BV:4.StatusFlags", DType::Uint16),
            ("name", "DEV:10.ObjectName", DType::String),
        ],
    );
    assert!(p.invalid.is_empty());
    // AI:1: present value, units, flags; AI:2: present value, flags; BV:4: flags; the device's name
    assert_eq!(describe(&p), ["RPM AI:1..2, BV:4, DEV:10 (4 objects, 7 properties)"]);
    assert_eq!(p.blocks[0].tags(), ["a", "a2", "b", "bv", "name", "units"]);
    assert_eq!((p.blocks.len(), p.wire_requests()), (1, 1));
}

#[test]
fn requests_are_split_by_size_and_by_count() {
    let tags: Vec<(String, String)> = (1..=100).map(|i| (format!("t{i:03}"), format!("AV:{i}"))).collect();
    let tags: Vec<(&str, &str, DType)> = tags.iter().map(|(n, a)| (n.as_str(), a.as_str(), DType::Float32)).collect();
    // 20 properties = 10 objects with their flags
    let p = plan(&driver("p/count", json!({})), &tags);
    assert_eq!(p.blocks.len(), 10);
    assert_eq!(describe(&p)[0], "RPM AV:1..10 (10 objects, 20 properties)");
    // by size: a reply of 128 bytes holds a header and objects of 7 + 9 + 8 bytes
    let p = plan(&driver("p/size", json!({"max_apdu": 128, "max_per_request": 200})), &tags);
    assert_eq!(describe(&p)[0], "RPM AV:1..5 (5 objects, 10 properties)");
    assert_eq!(p.blocks.len(), 20);
    let all: usize = p.blocks.iter().map(|b| b.tags().len()).sum();
    assert_eq!(all, 100);
    // one property at a time costs one request each
    let p = plan(&driver("p/one", json!({"read_method": "single"})), &tags);
    assert_eq!(p.wire_requests(), 200);
    // the smallest APDU still carries one property per request, and a present value never goes without flags
    let p = plan(&driver("p/tiny", json!({"max_apdu": 50, "max_per_request": 1})), &tags[..3]);
    assert_eq!(p.blocks.len(), 3);
    for b in &p.blocks {
        let Request::Read(objects) = &b.as_any().downcast_ref::<BacnetBlock>().unwrap().request else { panic!() };
        assert_eq!((objects.len(), objects[0].items.len(), objects[0].extra.len()), (1, 1, 1));
    }
}

#[test]
fn cov_objects_are_blocks_of_their_own() {
    let d = driver("p/cov", json!({"read_reliability": true}));
    let p = plan(
        &d,
        &[
            ("a", "AI:1 COV", DType::Float32),
            ("a.flags", "AI:1.StatusFlags COV", DType::Uint16),
            ("a.units", "AI:1.Units", DType::String),
            ("b", "BI:3", DType::Bool),
        ],
    );
    assert_eq!(describe(&p), ["RPM AI:1, BI:3 (2 objects, 4 properties)", "COV AI:1"]);
    assert_eq!(p.blocks[1].tags(), ["a", "a.flags"]);
}

#[test]
fn bad_addresses_and_disabled_tags_are_left_out() {
    let d = driver("p/invalid", json!({}));
    let mut tags = vec![
        Tag::new("ok", "AI:1", DType::Float32),
        Tag::new("write", "AV:1 PRIORITY 8", DType::Float32),
        Tag::new("junk", "40001", DType::Float32),
        Tag::new("type", "AI:1", DType::Bool),
        Tag::new("off", "AI:2", DType::Float32),
    ];
    tags[4].enabled = false;
    let p = d.plan_tags(&tags);
    assert_eq!(p.invalid.keys().collect::<Vec<_>>(), ["junk", "type", "write"]);
    assert!(p.invalid["write"].contains("only reads"), "{}", p.invalid["write"]);
    assert_eq!(p.blocks.len(), 1);
    assert_eq!(p.blocks[0].tags(), ["ok"]);
    assert!(d.plan_tags(&[]).blocks.is_empty());
}

#[test]
fn bad_params_are_refused_when_the_device_is_built() {
    let mut d = Device::new("p/bad", "SITE", "BMS", "bacnet_ip", "192.0.2.10", 47808, vec![]);
    d.params = json!({"max_apdu": 2000}).as_object().unwrap().clone();
    let e = BacnetDriver::new(&d).err().unwrap();
    assert!(e.contains("max_apdu=2000"), "{e}");
    // planning needs no socket and no running engine
    assert!(driver("p/ok", json!({"discover": true, "device_instance": 7})).plan(&[]).blocks.is_empty());
}

/// D-470: 8-bit integers are planned like any integer; BCD and date have no BACnet form.
#[test]
fn the_dtypes_of_d470_are_planned_or_refused_with_a_reason() {
    let d = driver("p/d470", json!({}));
    let p = plan(
        &d,
        &[
            ("i8", "AI:1", DType::Int8),
            ("u8", "MSV:2", DType::Uint8),
            ("flags", "BV:4.StatusFlags", DType::Uint8),
            ("b", "AI:1", DType::Bcd16),
            ("l", "AI:1", DType::Bcd32),
            ("d", "AI:1", DType::Date),
        ],
    );
    assert_eq!(p.invalid.keys().map(String::as_str).collect::<Vec<_>>(), ["b", "d", "l"]);
    assert!(p.invalid["b"].contains("not BCD") && p.invalid["l"].contains("not BCD"), "{:?}", p.invalid);
    assert!(p.invalid["d"].contains("dtype string"), "{:?}", p.invalid);
}
