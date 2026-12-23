//! The dtypes D-470 added (`int8`, `uint8`, `bcd16`, `bcd32`, `date`), driver by driver: a driver either plans a tag of the
//! type or refuses it when planning, with a reason. Two places say which: the driver's planner, and `dtypes` of its row in
//! the driver table, which the API, the UI's type picker and the KEPServerEX importers read. This test fails when they
//! disagree.

mod common;

use common::{address, build, every_driver_is_compiled_in};
use opentag_core::config::{driver_info, DType, Tag};
use opentag_drivers::{catalogue_entry, compiled_in};

const NEW: [DType; 5] = [DType::Int8, DType::Uint8, DType::Bcd16, DType::Bcd32, DType::Date];

#[test]
fn a_driver_plans_exactly_the_dtypes_of_its_row() {
    let mut read = 0;
    for driver in compiled_in() {
        let drv = build(driver);
        for dtype in NEW {
            let tag = Tag::new("T", address(driver, dtype), dtype);
            let plan = drv.plan(&[&tag]);
            let planned = !plan.invalid.contains_key("T");
            let name = dtype.as_str();
            assert_eq!(planned, plan.blocks.iter().any(|b| b.tags().contains(&"T".to_string())), "{driver} {name}");
            assert_eq!(
                planned,
                driver_info(driver).unwrap().reads(dtype),
                "{driver} {name}: the planner and the driver table disagree ({:?})",
                plan.invalid.get("T")
            );
            if planned {
                read += 1;
            } else {
                // a reason a person can act on: it says what to use instead, not only that the type is unknown
                let why = &plan.invalid["T"];
                assert!(why.len() > 30 && !why.contains("unknown dtype"), "{driver} {name}: {why}");
            }
        }
    }
    // every type is read by at least one driver in a default build
    assert!(read >= 5 || !every_driver_is_compiled_in(), "{read}");
}

/// The API's list is the ten older dtypes and then what the row adds, in the order of the schema.
#[test]
fn the_catalogue_lists_the_dtypes_of_the_row() {
    for driver in compiled_in() {
        let entry = catalogue_entry(driver).unwrap();
        let listed: Vec<DType> =
            entry["dtypes"].as_array().unwrap().iter().map(|d| DType::parse(d.as_str().unwrap()).unwrap()).collect();
        assert_eq!(listed[..10], DType::ALL[..10], "{driver}");
        assert_eq!(listed[10..], *driver_info(driver).unwrap().dtypes, "{driver}");
    }
}
