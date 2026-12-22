//! The Fields tab of the web UI offers the unit conversions from a list of its own (`FIELD_UNITS` in `engine/ui/app.js`): it is
//! the engine's table, group by group, or the tab offers what a stream then refuses.

use opentag_streams::units::unit_groups;

#[test]
fn the_units_of_the_fields_tab_are_the_engines() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/app.js");
    let js = std::fs::read_to_string(&path).unwrap();
    let list = js.split("var FIELD_UNITS = ").nth(1).and_then(|r| r.split(';').next()).expect("FIELD_UNITS in app.js");
    let groups: Vec<Vec<String>> = serde_json::from_str(list).expect("a list of lists of names");
    assert_eq!(groups, unit_groups());
}
