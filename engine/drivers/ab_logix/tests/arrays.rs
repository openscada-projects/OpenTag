//! Array tags (D-472) read from the ControlLogix simulator (`opentag-testkit`) over a counting proxy: one Read Tag
//! with the element count of the tag's shape, from the element in the address when it has one; a long array in
//! parts (Read Tag Fragmented); two dimensions as rows; and the refusals: more elements than the controller has, an
//! array tag on a single value, a bit, a string or a BOOL as elements. Nothing but reads goes on the wire.

use std::collections::HashMap;

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::Driver;
use opentag_core::value::{Quality, TagValue, Value};
use opentag_driver_ab_logix::AbLogixDriver;
use opentag_testkit::{Atomic, CountingProxy, LogixSim};

fn shaped(name: &str, address: &str, dtype: DType, dims: &[u32]) -> Tag {
    Tag { array: Some(dims.to_vec()), ..Tag::new(name, address, dtype) }
}

fn ints(v: &[i64]) -> Value {
    Value::List(v.iter().map(|i| Value::Int(*i)).collect())
}

fn le<const N: usize>(values: impl IntoIterator<Item = [u8; N]>) -> Vec<u8> {
    values.into_iter().flatten().collect()
}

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

async fn rig(sim: &LogixSim) -> (CountingProxy, AbLogixDriver) {
    let proxy = CountingProxy::start_eip(sim.addr()).await.unwrap();
    let mut dev = Device::new("S/PLC", "S", "PLC", "ab_logix", "127.0.0.1", i64::from(proxy.addr().port()), vec![]);
    dev.timeout_ms = 2000;
    let mut driver = AbLogixDriver::new(&dev).unwrap();
    driver.connect().await.unwrap();
    (proxy, driver)
}

#[tokio::test]
async fn an_array_tag_is_one_read_of_its_elements() {
    let sim = LogixSim::start_full(
        &[("Single", Atomic::Dint), ("Other", Atomic::Dint)],
        &[
            ("Levels", Atomic::Int, 6),
            ("Flows", Atomic::Real, 4),
            ("Codes", Atomic::Int, 3),
            ("Stamps", Atomic::Lint, 2),
            ("Short", Atomic::Real, 2),
        ],
    )
    .await
    .unwrap();
    sim.set_elements("Levels", &le([10i16, -20, 30, 40, 50, 60].map(i16::to_le_bytes)));
    sim.set_elements("Flows", &le([1.5f32, -2.25, 0.0, 8.0].map(f32::to_le_bytes)));
    sim.set_elements("Codes", &le([0x1234i16, 0x0042, 0x12F4].map(i16::to_le_bytes)));
    sim.set_elements("Stamps", &le([0i64, 1_794_824_100_123_456].map(i64::to_le_bytes)));
    sim.set_dint("Single", 7);
    let (proxy, mut driver) = rig(&sim).await;

    let tags = [
        shaped("LEVELS", "Levels", DType::Int16, &[6]),
        shaped("TAIL", "Levels[4]", DType::Int16, &[2]),
        shaped("GRID", "Levels", DType::Uint16, &[2, 3]),
        Tag::new("FIRST", "Levels", DType::Int16),
        Tag::new("THIRD", "Levels[2]", DType::Int16),
        shaped("FLOWS", "Flows", DType::Float32, &[4]),
        shaped("CODES", "Codes", DType::Bcd16, &[2]),
        shaped("BAD_CODES", "Codes", DType::Bcd16, &[3]),
        shaped("STAMPS", "Stamps", DType::Date, &[2]),
        shaped("TOO_MANY", "Short", DType::Float32, &[3]),
        shaped("PAST_END", "Levels[5]", DType::Int16, &[2]),
        shaped("NOT_ARRAY", "Other", DType::Int32, &[2]),
        shaped("ONE", "Single", DType::Int32, &[1]),
    ];
    let (before, before_frames) = (proxy.reads(), proxy.frames().len());
    let got = read_all(&mut driver, &tags).await;
    assert_eq!(got["LEVELS"].value, Some(ints(&[10, -20, 30, 40, 50, 60])));
    assert_eq!(got["TAIL"].value, Some(ints(&[50, 60])), "two elements from element 4");
    assert_eq!(
        got["GRID"].value,
        Some(Value::List(vec![ints(&[10, 65516, 30]), ints(&[40, 50, 60])])),
        "rows of columns, the last index fastest"
    );
    assert_eq!(got["FIRST"].value, Some(Value::Int(10)), "a single value on the same name is its first element");
    assert_eq!(got["THIRD"].value, Some(Value::Int(30)));
    assert_eq!(
        got["FLOWS"].value,
        Some(Value::List(vec![Value::Float(1.5), Value::Float(-2.25), Value::Float(0.0), Value::Float(8.0)]))
    );
    assert_eq!(got["CODES"].value, Some(ints(&[1234, 42])));
    assert_eq!((got["BAD_CODES"].quality, got["BAD_CODES"].value.clone()), (Quality::BadDecode, None));
    assert_eq!(
        got["STAMPS"].value,
        Some(Value::List(vec![
            Value::Str("1970-01-01T00:00:00.000Z".into()),
            Value::Str("2026-11-16T10:15:00.123Z".into())
        ]))
    );
    assert_eq!(got["ONE"].value, Some(ints(&[7])), "an array of one element is a list of one");
    // the controller refuses a count past the end; a single value is never asked for two elements
    for bad in ["TOO_MANY", "PAST_END", "NOT_ARRAY"] {
        assert_eq!((got[bad].quality, got[bad].value.clone()), (Quality::BadConfig, None), "{bad}");
    }
    // `Levels` is one name for LEVELS, GRID and FIRST, read once with the six elements the longest of them wants;
    // `Other` is known from the tag list not to be an array and is not asked at all
    let frames = proxy.frames();
    let sent = frames.len() - before_frames;
    assert_eq!(proxy.reads() - before, sent, "reads only");
    let reads = frames[before_frames..].iter().filter(|f| **f == 0x4C).count();
    assert_eq!(
        reads,
        9,
        "Codes Flows Levels Levels[2] Levels[4] Levels[5] Short Single Stamps: {:?}",
        &frames[before_frames..]
    );
    assert!(proxy.non_read_frames().is_empty(), "{:?}", proxy.non_read_frames());
    driver.close().await;
}

/// A two-dimensional array of the simulator (D-509): `Grid[3,4]`, element `[r,c]` holding `10 * (4 * r + c)`, so the
/// value says where it sits in memory. The simulator keeps the last index fastest. What this proves is that the
/// driver's rows and columns, its element-addressed reads and its sub-ranges agree with each other on that order; that a
/// CONTROLLER keeps it so is not proven by anything that runs here (see D-509 and `docs/drivers/field-validation.md`).
#[tokio::test]
async fn a_two_dimensional_array_is_rows_of_columns_and_is_addressed_by_element() {
    let sim = LogixSim::start_full(&[], &[]).await.unwrap();
    sim.add_grid("Grid", Atomic::Dint, &[3, 4]);
    let values: Vec<i32> = (0..12).map(|i| i * 10).collect();
    sim.set_elements("Grid", &le(values.iter().map(|v| v.to_le_bytes())));
    let (proxy, mut driver) = rig(&sim).await;
    let tags = [
        shaped("ALL", "Grid", DType::Int32, &[3, 4]),
        // one element by its two indexes: [1,2] is the seventh element, 60
        Tag::new("ONE", "Grid[1,2]", DType::Int32),
        Tag::new("LAST", "Grid[2,3]", DType::Int32),
        // from row 1: two rows of four, the rows of the grid from the second
        shaped("FROM_ROW_1", "Grid[1,0]", DType::Int32, &[2, 4]),
        // a start in the middle of a row: the count runs on into the next row, as the controller's memory does
        shaped("ACROSS", "Grid[1,2]", DType::Int32, &[3]),
        // one row as one row
        shaped("ROW_2", "Grid[2,0]", DType::Int32, &[1, 4]),
        // the controller has no [0,4], and a grid is not addressed with one index
        Tag::new("PAST_COLUMN", "Grid[0,4]", DType::Int32),
        Tag::new("ONE_INDEX", "Grid[5]", DType::Int32),
    ];
    let got = read_all(&mut driver, &tags).await;
    let rows = |r: &[&[i64]]| Value::List(r.iter().map(|row| ints(row)).collect());
    assert_eq!(got["ALL"].value, Some(rows(&[&[0, 10, 20, 30], &[40, 50, 60, 70], &[80, 90, 100, 110]])));
    assert_eq!(got["ONE"].value, Some(Value::Int(60)));
    assert_eq!(got["LAST"].value, Some(Value::Int(110)));
    assert_eq!(got["FROM_ROW_1"].value, Some(rows(&[&[40, 50, 60, 70], &[80, 90, 100, 110]])));
    assert_eq!(got["ACROSS"].value, Some(ints(&[60, 70, 80])));
    assert_eq!(got["ROW_2"].value, Some(rows(&[&[80, 90, 100, 110]])));
    for bad in ["PAST_COLUMN", "ONE_INDEX"] {
        assert_eq!((got[bad].quality, got[bad].value.clone()), (Quality::BadConfig, None), "{bad}");
    }
    // sixteen elements are more than the grid holds (a count past the end is the controller's refusal; on one name it
    // fails every tag of the name, so it is asked on its own)
    let big = read_all(&mut driver, &[shaped("TOO_BIG", "Grid", DType::Int32, &[4, 4])]).await;
    assert_eq!((big["TOO_BIG"].quality, big["TOO_BIG"].value.clone()), (Quality::BadConfig, None));
    assert!(proxy.non_read_frames().is_empty(), "{:?}", proxy.non_read_frames());
    driver.close().await;
}

#[tokio::test]
async fn a_long_array_is_read_in_parts() {
    // 1500 DINTs are 6000 bytes: more than a connection carries, and more than the simulator puts in one reply
    let sim = LogixSim::start_full(&[], &[("Trend", Atomic::Dint, 1500), ("Curve", Atomic::Int, 700)]).await.unwrap();
    let trend: Vec<i32> = (0..1500).map(|i| i * 3 - 1000).collect();
    let curve: Vec<i16> = (0..700).map(|i| i as i16 - 350).collect();
    sim.set_elements("Trend", &le(trend.iter().map(|v| v.to_le_bytes())));
    sim.set_elements("Curve", &le(curve.iter().map(|v| v.to_le_bytes())));
    let (proxy, mut driver) = rig(&sim).await;
    let tags = [
        shaped("TREND", "Trend", DType::Int32, &[1500]),
        // 1400 bytes fit the connection but not one reply of this controller: it answers in parts too
        shaped("CURVE", "Curve", DType::Int16, &[700]),
        shaped("TREND_TAIL", "Trend[1498]", DType::Int32, &[2]),
    ];
    let got = read_all(&mut driver, &tags).await;
    assert_eq!(got["TREND"].value, Some(ints(&trend.iter().map(|v| i64::from(*v)).collect::<Vec<_>>())));
    assert_eq!(got["CURVE"].value, Some(ints(&curve.iter().map(|v| i64::from(*v)).collect::<Vec<_>>())));
    assert_eq!(got["TREND_TAIL"].value, Some(ints(&[3494, 3497])), "an element index above 255");
    assert!(proxy.frames().contains(&0x52), "Read Tag Fragmented was used: {:?}", proxy.frames());
    assert!(proxy.non_read_frames().is_empty(), "{:?}", proxy.non_read_frames());
    driver.close().await;
}

#[test]
fn the_planner_refuses_what_is_not_an_array_of_numbers() {
    let tags = [
        shaped("BIT", "Word.3", DType::Bool, &[4]),
        shaped("BOOLS", "Flags", DType::Bool, &[32]),
        shaped("NAMES", "Names", DType::String, &[4]),
        shaped("CUBE", "Cube", DType::Int16, &[2, 2, 2]),
        shaped("ZERO", "Levels", DType::Int16, &[0]),
        shaped("WORDS", "Flags", DType::Uint32, &[2]),
        Tag::new("ELEMENT", "Levels[3]", DType::Int16),
    ];
    let dev = Device::new("S/PLC", "S", "PLC", "ab_logix", "127.0.0.1", 44818, vec![]);
    let driver = AbLogixDriver::new(&dev).unwrap();
    let refs: Vec<&Tag> = tags.iter().collect();
    let plan = driver.plan(&refs);
    let why = |t: &str| plan.invalid.get(t).cloned().unwrap_or_default();
    assert!(why("BIT").contains("a bit address (Word.3) is a single value"), "{}", why("BIT"));
    assert!(why("BOOLS").contains("read it as a uint32 array"), "{}", why("BOOLS"));
    assert!(why("NAMES").contains("an array of strings is not read"), "{}", why("NAMES"));
    assert!(why("CUBE").contains("one dimension [n] or two"), "{}", why("CUBE"));
    assert!(why("ZERO").contains("at least 1"), "{}", why("ZERO"));
    assert_eq!(plan.invalid.len(), 5, "{:?}", plan.invalid);
    let planned: Vec<&String> = plan.blocks.iter().flat_map(|b| b.tags()).collect();
    assert_eq!(planned, ["WORDS", "ELEMENT"], "a BOOL array is read as its words; an index is one element");
}
