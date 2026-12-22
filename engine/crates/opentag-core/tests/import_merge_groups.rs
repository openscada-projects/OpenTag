//! The three-way merge of an import and the tag group objects of a device (`config::import_merge`, TAG-15, D-483):
//! they are merged by `path` with the rules of the tags.

use opentag_core::config::import_merge::{merge_import, merge_import_with, MergeOptions, Merged, Prefer, Side};
use opentag_core::config::Channel;
use serde_json::{json, Value};

fn tag(name: &str, address: &str) -> Value {
    json!({"name": name, "address": address, "dtype": "int16"})
}

fn base() -> Vec<Value> {
    vec![json!({"name": "A", "devices": [
        {"id": "A/P1", "channel": "A", "name": "P1", "driver": "modbus_tcp", "host": "192.0.2.1", "port": 502,
         "publish": {"sub_device_id": "SUB_P1"}, "tags": [tag("T1", "1"), tag("T2", "2")]}]})]
}

fn with_groups(groups: Value) -> Vec<Value> {
    let mut v = base();
    v[0]["devices"][0]["groups"] = groups;
    v
}

fn chans(v: Vec<Value>) -> Vec<Channel> {
    v.into_iter().map(|c| serde_json::from_value(c).expect("a channel")).collect()
}

fn merge(base: Option<Vec<Value>>, ours: Vec<Value>, theirs: Vec<Value>) -> Merged {
    let base = base.map(chans);
    merge_import(base.as_deref(), &chans(ours), &chans(theirs), &[])
}

fn groups_of(m: &Merged) -> Value {
    serde_json::to_value(&m.channels[0].devices[0].groups).unwrap()
}

#[test]
fn group_objects_are_merged_by_path_like_the_tags() {
    let b = || with_groups(json!([{"path": "Pump", "description": "old"}, {"path": "Gone"}, {"path": "Mine"}]));
    // nothing changed: nothing happens
    let m = merge(Some(b()), b(), b());
    assert!(m.conflicts.is_empty() && m.summary.devices_changed.is_empty());
    assert_eq!(m.channels, chans(b()));

    // the export changed a description, dropped a group and brought a new, empty one; you had touched none of them
    let theirs = with_groups(
        json!([{"path": "Pump", "description": "new"}, {"path": "Mine"}, {"path": "Spare", "description": "s"}]),
    );
    let m = merge(Some(b()), b(), theirs.clone());
    assert!(m.conflicts.is_empty(), "{:?}", m.conflicts);
    assert_eq!(
        groups_of(&m),
        json!([{"path": "Pump", "description": "new"}, {"path": "Mine"}, {"path": "Spare", "description": "s"}])
    );
    assert_eq!(m.summary.devices_changed, ["A/P1"]);

    // your edits win: your description stays where the export did not change it, your own group stays, and the one
    // you removed stays removed
    let ours = with_groups(
        json!([{"path": "Pump", "description": "mine"}, {"path": "Gone"}, {"path": "Yours", "description": "y"}]),
    );
    let m = merge(Some(b()), ours.clone(), b());
    assert!(m.conflicts.is_empty(), "{:?}", m.conflicts);
    assert_eq!(
        groups_of(&m),
        json!([{"path": "Pump", "description": "mine"}, {"path": "Gone"}, {"path": "Yours", "description": "y"}])
    );

    // both changed the description: a conflict, yours kept (or the import's, when asked)
    let m = merge(Some(b()), ours.clone(), theirs.clone());
    let c = m.conflicts.iter().find(|c| c.path == "A/P1/groups/Pump/description").expect("the description conflict");
    assert_eq!((c.kind, c.kept), ("field", "yours"));
    assert_eq!((c.base.clone(), c.ours.clone(), c.theirs.clone()), (json!("old"), json!("mine"), json!("new")));
    assert_eq!(groups_of(&m)[0], json!({"path": "Pump", "description": "mine"}));
    let (bc, oc, tc) = (chans(b()), chans(ours), chans(theirs));
    let m = merge_import_with(
        Some(Side { channels: &bc, excluded: &[] }),
        Side { channels: &oc, excluded: &[] },
        Side { channels: &tc, excluded: &[] },
        &MergeOptions { prefer: Prefer::Import, protect: None },
    );
    assert_eq!(groups_of(&m)[0], json!({"path": "Pump", "description": "new"}));
}

#[test]
fn a_group_dropped_or_removed_on_one_side_and_changed_on_the_other_is_a_conflict() {
    let b = || with_groups(json!([{"path": "Pump", "description": "old"}, {"path": "Valve", "description": "v"}]));
    // the export dropped `Pump`, which you had described anew: kept, and reported
    let ours = with_groups(json!([{"path": "Pump", "description": "mine"}, {"path": "Valve", "description": "v"}]));
    let theirs = with_groups(json!([{"path": "Valve", "description": "v"}]));
    let m = merge(Some(b()), ours, theirs);
    assert_eq!(m.conflicts.len(), 1);
    assert_eq!((m.conflicts[0].kind, m.conflicts[0].path.as_str()), ("removed_by_import", "A/P1/groups/Pump"));
    assert_eq!(groups_of(&m), json!([{"path": "Pump", "description": "mine"}, {"path": "Valve", "description": "v"}]));
    // you removed `Valve`, whose description the export changed: stays removed, and reported
    let ours = with_groups(json!([{"path": "Pump", "description": "old"}]));
    let theirs =
        with_groups(json!([{"path": "Pump", "description": "old"}, {"path": "Valve", "description": "changed"}]));
    let m = merge(Some(b()), ours, theirs);
    assert_eq!(m.conflicts.len(), 1);
    assert_eq!((m.conflicts[0].kind, m.conflicts[0].path.as_str()), ("removed_by_you", "A/P1/groups/Valve"));
    assert_eq!(groups_of(&m), json!([{"path": "Pump", "description": "old"}]));
}

#[test]
fn a_base_from_before_group_objects_takes_the_groups_of_the_export() {
    // the previous import was made before group objects existed: the re-import adds them, your tags and edits stay
    let mut ours = base();
    ours[0]["devices"][0]["host"] = json!("192.0.2.55");
    let theirs = with_groups(json!([{"path": "Pump", "description": "Feed pump"}, {"path": "Empty"}]));
    let m = merge(Some(base()), ours, theirs);
    assert!(m.conflicts.is_empty(), "{:?}", m.conflicts);
    assert_eq!(groups_of(&m), json!([{"path": "Pump", "description": "Feed pump"}, {"path": "Empty"}]));
    assert_eq!(m.channels[0].devices[0].host, "192.0.2.55");
    assert_eq!(m.channels[0].devices[0].tags.len(), 2);
}

#[test]
fn a_project_without_group_objects_merges_as_it_did() {
    let mut theirs = base();
    theirs[0]["devices"][0]["tags"][0]["address"] = json!("100");
    let m = merge(Some(base()), base(), theirs);
    assert!(m.conflicts.is_empty());
    assert!(m.channels[0].devices[0].groups.is_empty());
    let text = serde_json::to_string(&m.channels).unwrap();
    assert!(!text.contains("\"groups\""), "{text}");
}

#[test]
fn a_group_object_whose_name_is_a_tag_of_the_merged_device_gives_way_and_is_reported() {
    // the export brings a group `T1`, which is a tag here; and you made a group `New`, which the export makes a tag
    let ours = with_groups(json!([{"path": "New.Sub", "description": "mine"}]));
    let mut theirs = with_groups(json!([{"path": "T1"}, {"path": "Fine"}]));
    theirs[0]["devices"][0]["tags"].as_array_mut().unwrap().push(tag("New", "7"));
    let m = merge(Some(base()), ours, theirs);
    assert_eq!(groups_of(&m), json!([{"path": "Fine"}]));
    assert!(m.channels[0].devices[0].tags.iter().any(|t| t.name == "New"));
    let mut got: Vec<(&str, &str, &str)> = m.conflicts.iter().map(|c| (c.kind, c.path.as_str(), c.kept)).collect();
    got.sort();
    assert_eq!(got, [("field", "A/P1/groups/New.Sub", "import"), ("field", "A/P1/groups/T1", "yours")]);
    assert!(m
        .conflicts
        .iter()
        .all(|c| c.note.as_deref().is_some_and(|n| n.contains("cannot be both a tag and a tag group"))));
    // the merged device is one the project file accepts
    m.channels[0].devices[0].validate().unwrap();
    assert!(m.errors.is_empty(), "{:?}", m.errors);
}
