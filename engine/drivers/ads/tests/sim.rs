//! The driver against the testkit's ADS device: identity, reads by symbol, by index group and offset and by absolute
//! address, how neighbours are merged, qualities, the symbol table's life (upload once, again after a change), router
//! errors, a lost connection, browse. Only reads may reach the device: every test ends by checking its counters.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::{BrowseRequest, Driver, DriverError};
use opentag_core::value::{Quality, TagValue, Value};
use opentag_driver_ads::AdsDriver;
use opentag_testkit::ads::*;
use opentag_testkit::{AdsOptions, AdsSim, SimField, SimSymbol, SimType};
use serde_json::json;

/// Every device has an id of its own.
fn device(port: u16, params: serde_json::Value, tags: Vec<Tag>) -> Device {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("P{n}");
    let mut d = Device::new(&format!("PLC/{name}"), "PLC", &name, "ads", "127.0.0.1", i64::from(port), tags);
    let mut p = params.as_object().unwrap().clone();
    p.entry("ams_net_id").or_insert(json!("127.0.0.1.1.1"));
    d.params = p;
    (d.scan_ms, d.min_scan_ms, d.timeout_ms) = (200, 100, 400);
    d
}

fn tag(name: &str, address: &str, dtype: DType) -> Tag {
    Tag::new(name, address, dtype)
}

const G: u32 = GROUP_DATA;

/// MAIN with a counter, a real, a pump structure, an array; a global string and a flag.
async fn plc() -> AdsSim {
    let sim = AdsSim::start(AdsOptions::default()).await.unwrap();
    sim.add_symbol(SimSymbol::new("MAIN.nCounter", "UDINT", G, 0, 4, ADST_UINT32).comment("scan counter"));
    sim.add_symbol(SimSymbol::new("MAIN.rTemp", "REAL", G, 4, 4, ADST_REAL32));
    sim.add_symbol(SimSymbol::new("MAIN.iNeg", "INT", G, 8, 2, ADST_INT16));
    sim.add_symbol(SimSymbol::new("MAIN.stPump", "ST_Pump", G, 16, 12, ADST_BIGTYPE));
    sim.add_symbol(SimSymbol::new("MAIN.aLevels", "ARRAY [1..3] OF INT", G, 32, 6, ADST_BIGTYPE));
    sim.add_symbol(SimSymbol::new("GVL.sName", "STRING(20)", G, 48, 21, ADST_STRING));
    sim.add_symbol(SimSymbol::new("GVL.bRunning", "BOOL", G, 72, 1, ADST_BIT));
    sim.add_symbol(SimSymbol::new("GVL.lBig", "ULINT", G, 80, 8, ADST_UINT64));
    sim.add_type(SimType::structure(
        "ST_Pump",
        12,
        vec![
            SimField::new("rSpeed", "REAL", 0, 4, ADST_REAL32),
            SimField::new("bOn", "BOOL", 4, 1, ADST_BIT),
            SimField::new("nStarts", "UINT", 6, 2, ADST_UINT16),
        ],
    ));
    sim.add_type(SimType::array("ARRAY [1..3] OF INT", "INT", 6, &[(1, 3)]));
    sim.set_u32(G, 0, 123_456);
    sim.set_f32(G, 4, 21.5);
    sim.set_memory(G, 8, &(-7i16).to_le_bytes());
    sim.set_f32(G, 16, 1450.0);
    sim.set_memory(G, 20, &[1]);
    sim.set_u16(G, 22, 12);
    for (i, v) in [310u16, 295, 280].iter().enumerate() {
        sim.set_u16(G, 32 + 2 * i as u32, *v);
    }
    sim.set_string(G, 48, "Line 1", 21);
    sim.set_memory(G, 72, &[1]);
    sim.set_memory(G, 80, &u64::MAX.to_le_bytes());
    // memory areas for index group reads
    sim.set_memory(GROUP_MEMORY, 0, &[0; 64]);
    sim.set_u16(GROUP_MEMORY, 10, 0x1234);
    sim.set_f32(GROUP_MEMORY, 12, 2.5);
    sim.set_memory(GROUP_MEMORY, 16, &[0b0000_1010]);
    sim.set_string(GROUP_MEMORY, 20, "hello", 12);
    sim
}

async fn read_all(d: &mut AdsDriver, tags: &[Tag]) -> Result<HashMap<String, TagValue>, DriverError> {
    let refs: Vec<&Tag> = tags.iter().collect();
    let plan = d.plan(&refs);
    assert!(plan.invalid.is_empty(), "{:?}", plan.invalid);
    let mut out = HashMap::new();
    for b in &plan.blocks {
        out.extend(d.read(b.as_ref()).await?);
    }
    Ok(out)
}

fn good(v: &HashMap<String, TagValue>, name: &str) -> Value {
    let t = &v[name];
    assert_eq!(t.quality, Quality::Good, "{name}: {t:?}");
    t.value.clone().unwrap()
}

async fn connected(sim: &AdsSim, params: serde_json::Value, tags: Vec<Tag>) -> AdsDriver {
    let mut d = AdsDriver::new(&device(sim.port(), params, tags)).unwrap();
    d.connect().await.unwrap();
    d
}

fn only_reads(sim: &AdsSim) {
    let c = sim.counters();
    assert_eq!(c.not_reads(), 0, "only reads reach the device: {c:?}");
    assert_eq!(c.misrouted, 0, "{c:?}");
    assert!(sim.requests().iter().all(|r| [1, 2, 4].contains(&r.command)), "{:?}", sim.requests());
}

#[tokio::test]
async fn identity_names_the_device_and_its_state() {
    let sim = plc().await;
    let mut d = connected(&sim, json!({}), vec![]).await;
    let id = d.identity().await;
    assert_eq!(id["vendor"], "Beckhoff");
    assert_eq!(id["model"], "Plc30 App");
    assert_eq!(id["firmware"], "3.1.4024");
    assert_eq!(id["ads_state"], "Run");
    assert_eq!(id["ams_net_id"], "127.0.0.1.1.1");
    assert_eq!(id["ams_port"], 851);
    sim.set_ads_state(6);
    assert_eq!(d.identity().await["ads_state"], "Stop");
    d.close().await;
    assert!(d.identity().await.is_empty(), "not connected: nothing");
    only_reads(&sim);
}

#[tokio::test]
async fn symbols_are_resolved_and_read() {
    let sim = plc().await;
    let tags = vec![
        tag("Counter", "MAIN.nCounter", DType::Uint32),
        tag("Temp", "main.rtemp", DType::Float32),
        tag("Neg", "MAIN.iNeg", DType::Int16),
        tag("NegWide", "MAIN.iNeg", DType::Int64),
        tag("Speed", "MAIN.stPump.rSpeed", DType::Float64),
        tag("On", "MAIN.stPump.bOn", DType::Bool),
        tag("Starts", "MAIN.stPump.nStarts", DType::Uint16),
        tag("Level2", "MAIN.aLevels[2]", DType::Int32),
        tag("Name", "GVL.sName", DType::String),
        tag("Running", "GVL.bRunning", DType::Bool),
        tag("Big", "GVL.lBig", DType::Uint64),
        tag("Bit1", "MAIN.nCounter.6", DType::Bool),
    ];
    let mut d = connected(&sim, json!({}), tags.clone()).await;
    sim.clear_log();
    let v = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(good(&v, "Counter"), Value::Int(123_456));
    assert_eq!(good(&v, "Temp"), Value::Float(21.5));
    assert_eq!(good(&v, "Neg"), Value::Int(-7));
    assert_eq!(good(&v, "NegWide"), Value::Int(-7));
    assert_eq!(good(&v, "Speed"), Value::Float(1450.0));
    assert_eq!(good(&v, "On"), Value::Bool(true));
    assert_eq!(good(&v, "Starts"), Value::Int(12));
    assert_eq!(good(&v, "Level2"), Value::Int(295));
    assert_eq!(good(&v, "Name"), Value::Str("Line 1".into()));
    assert_eq!(good(&v, "Running"), Value::Bool(true));
    assert_eq!(good(&v, "Big"), Value::UInt(u64::MAX));
    assert_eq!(good(&v, "Bit1"), Value::Bool((123_456 >> 6) & 1 == 1));
    // the table is uploaded once, the data types too (members and an index need them), then reads only
    let uploads = |g: u32| sim.requests().iter().filter(|r| r.command == 2 && r.group == g).count();
    assert_eq!((uploads(GROUP_SYMBOL_UPLOAD), uploads(GROUP_DATATYPE_UPLOAD)), (1, 1));
    sim.clear_log();
    let again = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(good(&again, "Counter"), Value::Int(123_456));
    assert_eq!((uploads(GROUP_SYMBOL_UPLOAD), uploads(GROUP_DATATYPE_UPLOAD)), (0, 0), "the table is kept");
    only_reads(&sim);
}

/// An array tag (D-472) reads the whole array variable in one Read and is a list of its shape; a tag whose shape is
/// not the variable's own, or that is not on an array, is a configuration problem of that tag alone.
#[tokio::test]
async fn an_array_tag_reads_the_whole_array_variable() {
    let sim = plc().await;
    sim.add_symbol(SimSymbol::new("MAIN.aGrid", "ARRAY [0..1,1..3] OF REAL", G, 100, 24, ADST_BIGTYPE));
    sim.add_type(SimType::array("ARRAY [0..1,1..3] OF REAL", "REAL", 24, &[(0, 2), (1, 3)]));
    sim.add_symbol(SimSymbol::new("MAIN.aFlags", "ARRAY [0..3] OF BOOL", G, 130, 4, ADST_BIGTYPE));
    sim.add_type(SimType::array("ARRAY [0..3] OF BOOL", "BOOL", 4, &[(0, 4)]));
    sim.add_symbol(SimSymbol::new("MAIN.aPumps", "ARRAY [0..1] OF ST_Pump", G, 140, 24, ADST_BIGTYPE));
    sim.add_type(SimType::array("ARRAY [0..1] OF ST_Pump", "ST_Pump", 24, &[(0, 2)]));
    for (i, v) in [1.5f32, 2.5, 3.5, -1.0, 0.0, 8.25].iter().enumerate() {
        sim.set_f32(G, 100 + 4 * i as u32, *v);
    }
    sim.set_memory(G, 130, &[1, 0, 0, 1]);
    fn shaped(name: &str, address: &str, dtype: DType, dims: &[u32]) -> Tag {
        Tag { array: Some(dims.to_vec()), ..Tag::new(name, address, dtype) }
    }
    let tags = vec![
        shaped("Levels", "MAIN.aLevels", DType::Int16, &[3]),
        shaped("LevelsWide", "main.alevels", DType::Float64, &[3]),
        shaped("Grid", "MAIN.aGrid", DType::Float32, &[2, 3]),
        shaped("Flags", "MAIN.aFlags", DType::Bool, &[4]),
        tag("Level2", "MAIN.aLevels[2]", DType::Int16),
        shaped("Short", "MAIN.aLevels", DType::Int16, &[2]),
        shaped("Flat", "MAIN.aGrid", DType::Float32, &[6]),
        shaped("Scalar", "MAIN.iNeg", DType::Int16, &[2]),
        shaped("Pumps", "MAIN.aPumps", DType::Float32, &[2]),
        shaped("TooSmall", "MAIN.aLevels", DType::Int8, &[3]),
        tag("Whole", "MAIN.aLevels", DType::Int16),
    ];
    let mut d = connected(&sim, json!({}), tags.clone()).await;
    let v = read_all(&mut d, &tags).await.unwrap();
    let list = |v: Vec<Value>| Value::List(v);
    assert_eq!(good(&v, "Levels"), list(vec![Value::Int(310), Value::Int(295), Value::Int(280)]));
    assert_eq!(good(&v, "LevelsWide"), list(vec![Value::Float(310.0), Value::Float(295.0), Value::Float(280.0)]));
    assert_eq!(
        good(&v, "Grid"),
        list(vec![
            list(vec![Value::Float(1.5), Value::Float(2.5), Value::Float(3.5)]),
            list(vec![Value::Float(-1.0), Value::Float(0.0), Value::Float(8.25)]),
        ]),
        "rows of columns, the last index fastest"
    );
    assert_eq!(
        good(&v, "Flags"),
        list(vec![Value::Bool(true), Value::Bool(false), Value::Bool(false), Value::Bool(true)])
    );
    assert_eq!(good(&v, "Level2"), Value::Int(295), "one element is still a single value");
    // the tag declares the variable's own shape; anything else is that tag's configuration problem
    for bad in ["Short", "Flat", "Scalar", "Pumps", "Whole"] {
        assert_eq!((v[bad].quality, v[bad].value.clone()), (Quality::BadConfig, None), "{bad}");
    }
    assert_eq!((v["TooSmall"].quality, v["TooSmall"].value.clone()), (Quality::BadDecode, None), "310 is no int8");
    // the tags on aLevels and its element share one Read of its six bytes; the grid and the flags, neighbours in
    // memory, share another: an array is merged with what lies next to it like any other variable
    sim.clear_log();
    read_all(&mut d, &tags).await.unwrap();
    let reads: Vec<(u32, u32)> =
        sim.requests().iter().filter(|r| r.command == 2 && r.group == G).map(|r| (r.offset, r.length)).collect();
    assert_eq!(reads, [(32, 6), (100, 34)]);
    only_reads(&sim);

    // what cannot be an array is said when planning
    let refused = [
        shaped("ByGroup", "0x4020:0", DType::Uint16, &[4]),
        shaped("ByByte", "%MW10", DType::Uint16, &[4]),
        shaped("Bit", "MAIN.nCounter.3", DType::Bool, &[4]),
        shaped("Dates", "MAIN.aStamps", DType::Date, &[2]),
        shaped("Cube", "MAIN.aLevels", DType::Int16, &[1, 1, 3]),
    ];
    let refs: Vec<&Tag> = refused.iter().collect();
    let plan = d.plan(&refs);
    for (name, why) in [
        ("ByGroup", "by its symbol name"),
        ("ByByte", "by its symbol name"),
        ("Bit", "a bit is a single value"),
        ("Dates", "an array of dates is not read"),
        ("Cube", "one dimension [n] or two"),
    ] {
        assert!(plan.invalid.get(name).is_some_and(|m| m.contains(why)), "{name}: {:?}", plan.invalid.get(name));
    }
    assert!(plan.blocks.is_empty());
}

#[tokio::test]
async fn neighbours_share_a_read() {
    let sim = plc().await;
    // nCounter 0..4, rTemp 4..8, iNeg 8..10: one Read; the structure member and the string are further away
    let tags = vec![
        tag("A", "MAIN.nCounter", DType::Uint32),
        tag("B", "MAIN.rTemp", DType::Float32),
        tag("C", "MAIN.iNeg", DType::Int16),
        tag("S", "GVL.sName", DType::String),
    ];
    let mut d = connected(&sim, json!({"max_gap": 0}), tags.clone()).await;
    read_all(&mut d, &tags).await.unwrap();
    sim.clear_log();
    let v = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(good(&v, "C"), Value::Int(-7));
    let reads: Vec<(u32, u32)> = sim.memory_reads().iter().map(|r| (r.offset, r.length)).collect();
    assert_eq!(reads, [(0, 10), (48, 21)], "{reads:?}");
    // with a wide gap everything is one Read
    let mut wide = connected(&sim, json!({"max_gap": 100}), tags.clone()).await;
    read_all(&mut wide, &tags).await.unwrap();
    sim.clear_log();
    read_all(&mut wide, &tags).await.unwrap();
    assert_eq!(sim.memory_reads().len(), 1);
    only_reads(&sim);
}

#[tokio::test]
async fn index_groups_and_absolute_addresses_read_without_any_table() {
    let sim = plc().await;
    let tags = vec![
        tag("W", "0x4020:10", DType::Uint16),
        tag("F", "0x4020:12", DType::Float32),
        tag("Bit", "0x4020:16.3", DType::Bool),
        tag("Bit1", "0x4020:16.1", DType::Bool),
        tag("Bit2", "0x4020:16.2", DType::Bool),
        tag("Str", "0x4020:20#12", DType::String),
        tag("AbsW", "%MW10", DType::Uint16),
        tag("AbsX", "%MX16.3", DType::Bool),
    ];
    let mut d = connected(&sim, json!({}), tags.clone()).await;
    sim.clear_log();
    let v = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(good(&v, "W"), Value::Int(0x1234));
    assert_eq!(good(&v, "F"), Value::Float(2.5));
    assert_eq!(good(&v, "Bit"), Value::Bool(true));
    assert_eq!(good(&v, "Bit1"), Value::Bool(true));
    assert_eq!(good(&v, "Bit2"), Value::Bool(false));
    assert_eq!(good(&v, "Str"), Value::Str("hello".into()));
    assert_eq!(good(&v, "AbsW"), Value::Int(0x1234));
    assert_eq!(good(&v, "AbsX"), Value::Bool(true));
    assert!(sim.requests().iter().all(|r| r.group == GROUP_MEMORY), "no symbol table was read: {:?}", sim.requests());
    only_reads(&sim);
}

#[tokio::test]
async fn what_the_device_refuses_is_the_tags_quality() {
    let sim = plc().await;
    let tags = vec![
        tag("Good", "MAIN.nCounter", DType::Uint32),
        tag("Missing", "MAIN.nNope", DType::Uint32),
        tag("Struct", "MAIN.stPump", DType::Uint32),
        tag("Array", "MAIN.aLevels", DType::Int16),
        tag("OutOfRange", "MAIN.aLevels[9]", DType::Int16),
        tag("NoMember", "MAIN.stPump.nope", DType::Int16),
        tag("TooBig", "GVL.lBig", DType::Int32),
        tag("Fraction", "MAIN.rTemp", DType::Int32),
        tag("Text", "GVL.sName", DType::Int32),
    ];
    let mut d = connected(&sim, json!({}), tags.clone()).await;
    let v = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(good(&v, "Good"), Value::Int(123_456));
    for (name, q) in [
        ("Missing", Quality::BadConfig),
        ("Struct", Quality::BadConfig),
        ("Array", Quality::BadConfig),
        ("OutOfRange", Quality::BadConfig),
        ("NoMember", Quality::BadConfig),
        ("TooBig", Quality::BadDecode),
        ("Fraction", Quality::BadDecode),
        ("Text", Quality::BadDecode),
    ] {
        assert_eq!(v[name].quality, q, "{name}");
        assert!(v[name].value.is_none());
    }
    only_reads(&sim);
}

#[tokio::test]
async fn a_refused_read_does_not_take_its_neighbours() {
    let sim = plc().await;
    let tags = vec![
        tag("A", "0x4020:10", DType::Uint16),
        tag("B", "0x4020:12", DType::Float32),
        tag("Ghost", "0x4020:1000", DType::Uint16),
        tag("NoGroup", "0x9999:0", DType::Uint16),
    ];
    let mut d = connected(&sim, json!({"max_gap": 1024, "max_read_bytes": 65536}), tags.clone()).await;
    let v = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(good(&v, "A"), Value::Int(0x1234));
    assert_eq!(good(&v, "B"), Value::Float(2.5));
    assert_eq!(v["Ghost"].quality, Quality::BadConfig, "invalid index offset 0x703");
    assert_eq!(v["NoGroup"].quality, Quality::BadConfig, "invalid index group 0x702");
    // an error that is not about the address is a communication problem
    sim.fail_at(GROUP_MEMORY, 10, 0x708);
    let v = read_all(&mut d, &tags[..1]).await.unwrap();
    assert_eq!(v["A"].quality, Quality::BadComm, "device busy");
    only_reads(&sim);
}

#[tokio::test]
async fn a_lost_request_closes_the_connection_and_a_new_one_works() {
    let sim = plc().await;
    let tags = vec![tag("A", "0x4020:10", DType::Uint16)];
    let mut d = connected(&sim, json!({}), tags.clone()).await;
    assert!(read_all(&mut d, &tags).await.is_ok());
    sim.drop_next(1);
    let t0 = std::time::Instant::now();
    let e = read_all(&mut d, &tags).await.unwrap_err();
    assert!(matches!(e, DriverError::ConnectionLost(_)), "{e:?}");
    assert!(e.to_string().contains("no answer within 400 ms"), "{e}");
    assert!(t0.elapsed() < Duration::from_secs(5));
    assert!(!d.connected());
    d.connect().await.unwrap();
    let v = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(good(&v, "A"), Value::Int(0x1234));
    // a device that closes the connection
    sim.disconnect_clients();
    let e = read_all(&mut d, &tags).await.unwrap_err();
    assert!(matches!(e, DriverError::ConnectionLost(_)), "{e:?}");
    d.connect().await.unwrap();
    assert!(read_all(&mut d, &tags).await.is_ok());
    only_reads(&sim);
}

#[tokio::test]
async fn router_errors_are_explained_at_connect() {
    let sim = plc().await;
    // a NetId the device does not have: the route is missing
    let mut d = AdsDriver::new(&device(
        sim.port(),
        json!({"ams_net_id": "5.5.5.5.1.1", "source_net_id": "10.9.9.9.1.1"}),
        vec![],
    ))
    .unwrap();
    let e = d.connect().await.unwrap_err();
    assert!(matches!(e, DriverError::ConnectionLost(_)));
    assert!(e.to_string().contains("target machine not found") && e.to_string().contains("10.9.9.9.1.1"), "{e}");
    // the right machine and a port that has no service
    let mut d = AdsDriver::new(&device(sim.port(), json!({"ams_port": 801}), vec![])).unwrap();
    let e = d.connect().await.unwrap_err();
    assert!(e.to_string().contains("target port not found"), "{e}");
    // a host that is not an IP address and no NetId
    let mut bad = device(sim.port(), json!({}), vec![]);
    bad.params.remove("ams_net_id");
    bad.host = "localhost".into();
    let e = AdsDriver::new(&bad).unwrap().connect().await.unwrap_err();
    assert!(e.to_string().contains("params.ams_net_id"), "{e}");
    // nothing listens
    let mut d = AdsDriver::new(&device(1, json!({}), vec![])).unwrap();
    assert!(matches!(d.connect().await, Err(DriverError::ConnectionLost(_))));
    // without a router error the derived NetId of 127.0.0.1 is 127.0.0.1.1.1, which the device has
    let mut ok = device(sim.port(), json!({}), vec![]);
    ok.params.remove("ams_net_id");
    AdsDriver::new(&ok).unwrap().connect().await.unwrap();
    // the two refusals above are the only requests that were not delivered; none of them was a write
    assert_eq!(sim.counters().misrouted, 2);
    assert_eq!(sim.counters().not_reads(), 0);
}

#[tokio::test]
async fn the_symbol_table_follows_the_program() {
    let sim = plc().await;
    let tags = vec![tag("Counter", "MAIN.nCounter", DType::Uint32), tag("New", "MAIN.nNew", DType::Uint32)];
    let mut d = connected(&sim, json!({"symbol_check_s": 1}), tags.clone()).await;
    let v = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(v["New"].quality, Quality::BadConfig, "not in the program yet");
    // an online change: a new variable and a new symbol version
    sim.add_symbol(SimSymbol::new("MAIN.nNew", "UDINT", G, 100, 4, ADST_UINT32));
    sim.set_u32(G, 100, 77);
    sim.bump_symbol_version();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let v = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(good(&v, "New"), Value::Int(77), "the version changed, the table was read again");
    // a read that finds the place gone says so and the table is read again on the next cycle
    sim.clear_symbols();
    sim.add_symbol(SimSymbol::new("MAIN.nCounter", "UDINT", G, 0, 4, ADST_UINT32));
    sim.fail_at(G, 100, 0x703);
    let v = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(v["New"].quality, Quality::BadConfig);
    sim.clear_failures();
    let v = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(good(&v, "Counter"), Value::Int(123_456));
    assert_eq!(v["New"].quality, Quality::BadConfig, "gone for good");
    only_reads(&sim);
}

#[tokio::test]
async fn a_device_without_symbols_still_reads_by_index_group() {
    let sim = plc().await;
    sim.refuse_symbol_upload(true);
    let tags = vec![tag("Sym", "MAIN.nCounter", DType::Uint32), tag("Raw", "0x4020:10", DType::Uint16)];
    let mut d = connected(&sim, json!({}), tags.clone()).await;
    let v = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(v["Sym"].quality, Quality::BadConfig);
    assert_eq!(good(&v, "Raw"), Value::Int(0x1234));
    let e = d.browse(&BrowseRequest::default()).await.unwrap_err();
    assert!(matches!(e, DriverError::NotImplemented(_)) && e.to_string().contains("index group"), "{e:?}");
    only_reads(&sim);
}

/// D-470: SINT and USINT as int8 and uint8, DT and LDT as dates in the device's clock; BCD has no ADS form.
#[tokio::test]
async fn bytes_and_dates_are_read_and_bcd_is_refused_when_planning() {
    let sim = plc().await;
    sim.add_symbol(SimSymbol::new("GVL.nShort", "SINT", G, 100, 1, 16));
    sim.add_symbol(SimSymbol::new("GVL.nByte", "USINT", G, 101, 1, ADST_UINT8));
    // a DT is a compound type to some runtimes and a UDINT to others: both read
    sim.add_symbol(SimSymbol::new("GVL.dtStart", "DATE_AND_TIME", G, 104, 4, ADST_BIGTYPE));
    sim.add_symbol(SimSymbol::new("GVL.dtStop", "DT", G, 108, 4, ADST_UINT32));
    sim.add_symbol(SimSymbol::new("GVL.ldtLast", "LDT", G, 112, 8, ADST_UINT64));
    sim.set_memory(G, 100, &[0x80, 0xC8]);
    sim.set_u32(G, 104, 1_794_824_100);
    sim.set_u32(G, 108, 1_794_824_100);
    sim.set_memory(G, 112, &(1_794_824_100u64 * 1_000_000_000 + 250_000_000).to_le_bytes());
    let tags = vec![
        tag("Short", "GVL.nShort", DType::Int8),
        tag("Byte", "GVL.nByte", DType::Uint8),
        tag("Wide", "MAIN.nCounter", DType::Uint8),
        tag("Start", "GVL.dtStart", DType::Date),
        tag("Stop", "GVL.dtStop", DType::Date),
        tag("Last", "GVL.ldtLast", DType::Date),
        tag("NotADate", "MAIN.nCounter", DType::Date),
        tag("M8", "%MB16", DType::Uint8),
    ];
    let mut d = connected(&sim, json!({"device_timezone": "+01:00"}), tags.clone()).await;
    sim.clear_log();
    let v = read_all(&mut d, &tags).await.unwrap();
    assert_eq!(good(&v, "Short"), Value::Int(-128));
    assert_eq!(good(&v, "Byte"), Value::Int(200));
    assert_eq!(v["Wide"].quality, Quality::BadDecode, "123456 does not fit 8 bits");
    assert_eq!(good(&v, "Start"), Value::Str("2026-11-16T09:15:00.000Z".into()), "10:15 on the PLC's clock");
    assert_eq!(good(&v, "Stop"), Value::Str("2026-11-16T09:15:00.000Z".into()));
    assert_eq!(good(&v, "Last"), Value::Str("2026-11-16T09:15:00.250Z".into()));
    assert_eq!(v["NotADate"].quality, Quality::BadConfig, "a UDINT is not a DT");
    assert_eq!(good(&v, "M8"), Value::Int(0b0000_1010));
    only_reads(&sim);

    let refused = [
        tag("b", "MAIN.nCounter", DType::Bcd16),
        tag("l", "%MD0", DType::Bcd32),
        tag("d", "%MD0", DType::Date),
        tag("ok", "MAIN.nCounter", DType::Uint32),
    ];
    let refs: Vec<&Tag> = refused.iter().collect();
    let plan = d.plan(&refs);
    assert!(plan.invalid["b"].contains("not BCD") && plan.invalid["l"].contains("not BCD"), "{:?}", plan.invalid);
    assert!(plan.invalid["d"].contains("by its symbol name"), "{:?}", plan.invalid);
    assert_eq!(plan.invalid.len(), 3);
}

#[tokio::test]
async fn invalid_addresses_are_found_when_planning() {
    let sim = plc().await;
    let d = AdsDriver::new(&device(sim.port(), json!({}), vec![])).unwrap();
    let tags = [
        tag("w", "write:MAIN.nCounter", DType::Uint32),
        tag("e", "", DType::Uint32),
        tag("m", "%MW8", DType::Uint32),
        tag("ok", "MAIN.nCounter", DType::Uint32),
    ];
    let refs: Vec<&Tag> = tags.iter().collect();
    let plan = d.plan(&refs);
    assert!(plan.invalid["w"].contains("only reads"), "{:?}", plan.invalid);
    assert!(plan.invalid.contains_key("e") && plan.invalid["m"].contains("2 byte"));
    assert_eq!(plan.blocks.len(), 1);
    assert_eq!(sim.counters().device_info, 0, "planning does no I/O");
}

#[tokio::test]
async fn browse_lists_programs_structures_and_arrays() {
    let sim = plc().await;
    let mut d = connected(&sim, json!({}), vec![]).await;
    let root = d.browse(&BrowseRequest::default()).await.unwrap();
    let names: Vec<&str> = root.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["GVL", "MAIN"]);
    let all = d.browse(&BrowseRequest { parent: None, depth: 8, limit: 1000 }).await.unwrap();
    let by = |id: &str| {
        all.nodes
            .iter()
            .find(|n| n.id == id)
            .unwrap_or_else(|| panic!("{id} in {:?}", all.nodes.iter().map(|n| &n.id).collect::<Vec<_>>()))
    };
    let counter = by("MAIN.nCounter");
    assert_eq!(
        (counter.name.as_str(), counter.address.as_deref(), counter.dtype.as_deref(), counter.description.as_deref()),
        ("nCounter", Some("MAIN.nCounter"), Some("uint32"), Some("UDINT: scan counter"))
    );
    assert_eq!(by("MAIN.stPump.rSpeed").dtype.as_deref(), Some("float32"));
    assert_eq!(by("MAIN.stPump.bOn").dtype.as_deref(), Some("bool"));
    assert_eq!(by("MAIN.aLevels[3]").dtype.as_deref(), Some("int16"));
    assert_eq!(by("MAIN.aLevels[3]").name, "[3]");
    assert_eq!(by("GVL.sName").dtype.as_deref(), Some("string"));
    assert_eq!(by("MAIN.stPump").note.as_deref(), Some("structure ST_Pump"));
    assert!(!all.truncated);
    // a folder of its own, one level
    let pump = d.browse(&BrowseRequest { parent: Some("MAIN.stPump".into()), depth: 1, limit: 100 }).await.unwrap();
    assert_eq!(pump.nodes.len(), 3);
    assert_eq!(pump.nodes[0].parent.as_deref(), Some("MAIN.stPump"));
    // the limit
    let few = d.browse(&BrowseRequest { parent: None, depth: 8, limit: 5 }).await.unwrap();
    assert!(few.truncated && few.nodes.len() == 5);
    // what browse writes reads back
    let tags: Vec<Tag> = all
        .nodes
        .iter()
        .filter(|n| n.selectable())
        .map(|n| {
            Tag::new(
                &n.id.replace(['.', '['], "_").replace(']', ""),
                n.address.as_deref().unwrap(),
                DType::parse(n.dtype.as_deref().unwrap()).unwrap(),
            )
        })
        .collect();
    assert!(tags.len() >= 10);
    let v = read_all(&mut d, &tags).await.unwrap();
    assert!(v.values().all(|t| t.quality == Quality::Good), "{v:?}");
    // an id the PLC does not have
    assert!(d.browse(&BrowseRequest { parent: Some("MAIN.nope".into()), depth: 1, limit: 10 }).await.is_err());
    only_reads(&sim);
}

#[tokio::test]
async fn a_router_error_on_a_read_is_a_comm_error() {
    let sim = plc().await;
    let tags = vec![tag("A", "0x4020:10", DType::Uint16)];
    let mut d = connected(&sim, json!({}), tags.clone()).await;
    sim.set_ams_error(Some(6));
    let e = read_all(&mut d, &tags).await.unwrap_err();
    assert!(matches!(e, DriverError::Comm(_)) && e.to_string().contains("target port not found"), "{e:?}");
    assert!(d.connected(), "the connection is fine, the target is not there");
    sim.set_ams_error(None);
    assert!(read_all(&mut d, &tags).await.is_ok());
}
