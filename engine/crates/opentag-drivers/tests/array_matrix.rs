//! Array tags (D-471), driver by driver: a driver either reads a tag that declares `array: [n]` or the project is
//! refused at load with the reason. Two places say which: the driver's planner, and `arrays` of its row in the driver table
//! (what `check`, the API, the UI's tag dialog and the OPC UA server ask). This test fails when they disagree.

mod common;

use common::{array_address, build, device, every_driver_is_compiled_in};
use opentag_core::config::arrays::tag_dims;
use opentag_core::config::drivers::{driver_info, Arrays};
use opentag_core::config::{DType, Tag};
use opentag_drivers::compiled_in;

/// The drivers of this build whose tags are arrays in the way `arrays` says.
fn drivers_with(arrays: Arrays) -> impl Iterator<Item = &'static str> {
    compiled_in().into_iter().filter(move |d| driver_info(d).unwrap().arrays == arrays)
}

#[test]
fn a_driver_reads_an_array_tag_or_its_project_does_not_load() {
    let mut reading = 0;
    for driver in compiled_in() {
        let shaped = Tag { array: Some(vec![3]), ..Tag::new("T", array_address(driver), DType::Int16) };
        let loaded = device(driver, vec![shaped.clone()]).validate();
        if let Arrays::SingleValues(advice) = driver_info(driver).unwrap().arrays {
            // the project does not load, so the planner never sees the tag
            let why = loaded.unwrap_err();
            assert!(
                why.contains("tag 'T': array [3]") && why.contains("reads single values only") && why.contains(advice),
                "{driver}: {why}"
            );
            continue;
        }
        reading += 1;
        loaded.unwrap_or_else(|e| panic!("{driver}: {e}"));
        let plan = build(driver).plan(&[&shaped]);
        assert!(plan.invalid.is_empty(), "{driver}: {:?}", plan.invalid);
        assert!(plan.blocks.iter().any(|b| b.tags().contains(&"T".to_string())), "{driver}");
        assert_eq!(tag_dims(driver, &shaped), Ok(Some(vec![3])), "{driver}");
    }
    assert!(reading >= 5 || !every_driver_is_compiled_in(), "{reading}");
}

/// For the drivers whose address ends in `[n]`, the field and the suffix are the same request on the wire, and a
/// project that says both differently does not load.
#[test]
fn the_array_field_is_the_address_suffix_for_the_drivers_that_have_one() {
    for driver in drivers_with(Arrays::Suffix) {
        let drv = build(driver);
        let address = array_address(driver);
        for dims in [&[4][..], &[2, 3][..]] {
            let suffix: String = dims.iter().map(|d| format!("[{d}]")).collect();
            let by_field = Tag { array: Some(dims.to_vec()), ..Tag::new("T", address, DType::Int16) };
            let by_suffix = Tag::new("T", &format!("{address}{suffix}"), DType::Int16);
            let single = Tag::new("T", address, DType::Int16);
            let describe = |t: &Tag| {
                let plan = drv.plan(&[t]);
                assert!(plan.invalid.is_empty(), "{driver} {dims:?}: {:?}", plan.invalid);
                plan.blocks.iter().map(|b| b.describe()).collect::<Vec<_>>()
            };
            assert_eq!(describe(&by_field), describe(&by_suffix), "{driver} {dims:?}");
            assert_ne!(describe(&by_field), describe(&single), "{driver} {dims:?}: the field must change the read");
            assert_eq!(tag_dims(driver, &by_field), tag_dims(driver, &by_suffix), "{driver}");
        }
        let both = Tag { array: Some(vec![5]), ..Tag::new("T", &format!("{address}[4]"), DType::Int16) };
        let why = device(driver, vec![both]).validate().unwrap_err();
        assert!(why.contains("disagree"), "{driver}: {why}");
    }
}

/// A driver whose address has no array suffix takes the shape from the field alone: a bracket in its address is
/// its own business (a Logix element, an OPC UA node id) and never a shape.
#[test]
fn a_bracket_in_the_address_of_a_field_driver_is_not_a_shape() {
    for driver in drivers_with(Arrays::Field) {
        let t = Tag::new("T", "Recipe[3]", DType::Int16);
        assert_eq!(tag_dims(driver, &t), Ok(None), "{driver}");
    }
}
