//! The dtypes of D-470 read from the ControlLogix simulator (`opentag-testkit`) over a counting proxy: a SINT and a
//! USINT as `int8` / `uint8`, an INT and a DINT as packed BCD, a LINT as a date, an invalid BCD digit as `bad_decode`,
//! and nothing but reads on the wire.

use std::collections::HashMap;

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::Driver;
use opentag_core::value::{Quality, TagValue, Value};
use opentag_driver_ab_logix::AbLogixDriver;
use opentag_testkit::{Atomic, CountingProxy, LogixSim};

async fn read_all(driver: &mut AbLogixDriver, tags: &[Tag]) -> HashMap<String, TagValue> {
    let refs: Vec<&Tag> = tags.iter().collect();
    let plan = driver.plan(&refs);
    assert!(plan.invalid.is_empty(), "{:?}", plan.invalid);
    let mut got = HashMap::new();
    for b in &plan.blocks {
        got.extend(driver.read(b.as_ref()).await.unwrap());
    }
    got
}

#[tokio::test]
async fn small_integers_bcd_and_dates_are_read_from_the_controller() {
    let sim = LogixSim::start(&[
        ("Small", Atomic::Sint),
        ("Byte", Atomic::Usint),
        ("Count", Atomic::Int),
        ("Total", Atomic::Dint),
        ("Broken", Atomic::Int),
        ("Stamp", Atomic::Lint),
    ])
    .await
    .unwrap();
    sim.set_byte("Small", 0x9C); // -100
    sim.set_byte("Byte", 200);
    sim.set_int("Count", 0x4321);
    sim.set_dint("Total", 0x1234_5678);
    sim.set_int("Broken", 0x12F4);
    sim.set_lint("Stamp", 1_794_824_100_123_456);
    let proxy = CountingProxy::start_eip(sim.addr()).await.unwrap();
    let mut dev = Device::new("S/PLC", "S", "PLC", "ab_logix", "127.0.0.1", i64::from(proxy.addr().port()), vec![]);
    dev.timeout_ms = 500;
    let mut driver = AbLogixDriver::new(&dev).unwrap();
    driver.connect().await.unwrap();
    let tags = [
        Tag::new("SMALL", "Small", DType::Int8),
        Tag::new("SMALL_U", "Small", DType::Uint8),
        Tag::new("BYTE", "Byte", DType::Uint8),
        Tag::new("COUNT", "Count", DType::Bcd16),
        Tag::new("TOTAL", "Total", DType::Bcd32),
        Tag::new("BROKEN", "Broken", DType::Bcd16),
        Tag::new("TOO_WIDE", "Total", DType::Uint8),
        Tag::new("STAMP", "Stamp", DType::Date),
    ];
    let got = read_all(&mut driver, &tags).await;
    assert_eq!(got["SMALL"].value, Some(Value::Int(-100)));
    assert_eq!(got["SMALL_U"].value, Some(Value::Int(156)), "the SINT's eight bits as unsigned");
    assert_eq!(got["BYTE"].value, Some(Value::Int(200)));
    assert_eq!(got["COUNT"].value, Some(Value::Int(4321)));
    assert_eq!(got["TOTAL"].value, Some(Value::Int(12_345_678)));
    assert_eq!(got["STAMP"].value, Some(Value::Str("2026-11-16T10:15:00.123Z".into())));
    for bad in ["BROKEN", "TOO_WIDE"] {
        assert_eq!((got[bad].quality, got[bad].value.clone()), (Quality::BadDecode, None), "{bad}");
    }
    assert!(proxy.non_read_frames().is_empty(), "{:?}", proxy.non_read_frames());
    driver.close().await;
}

#[test]
fn bcd_and_date_on_a_bit_address_are_refused_by_the_planner() {
    let tags = [
        Tag::new("A", "Word.3", DType::Bcd16),
        Tag::new("B", "Word.3", DType::Date),
        Tag::new("C", "Word.3", DType::Bool),
        Tag::new("D", "Word", DType::Bcd32),
    ];
    let dev = Device::new("S/PLC", "S", "PLC", "ab_logix", "127.0.0.1", 44818, tags.to_vec());
    let driver = AbLogixDriver::new(&dev).unwrap();
    let refs: Vec<&Tag> = dev.tags.iter().collect();
    let plan = driver.plan(&refs);
    assert_eq!(plan.invalid["A"], "dtype bcd16 is not supported on a bit address (Word.3)");
    assert_eq!(plan.invalid["B"], "dtype date is not supported on a bit address (Word.3)");
    assert_eq!(plan.invalid.len(), 2);
}
