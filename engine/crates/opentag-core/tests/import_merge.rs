//! The three-way merge of an import into a project (`config::import_merge`): a table of the cases.

use opentag_core::config::import_merge::{
    merge_import, merge_import_with, MergeOptions, Merged, Prefer, Protect, Side,
};
use opentag_core::config::Channel;
use serde_json::{json, Value};

fn tag(name: &str, address: &str) -> Value {
    json!({"name": name, "address": address, "dtype": "int16"})
}

fn dev(channel: &str, name: &str, host: &str, tags: Vec<Value>) -> Value {
    json!({"id": format!("{channel}/{name}"), "channel": channel, "name": name, "driver": "modbus_tcp", "host": host,
           "port": 502, "publish": {"sub_device_id": format!("SUB_{name}")}, "tags": tags})
}

fn ch(name: &str, devices: Vec<Value>) -> Value {
    json!({"name": name, "devices": devices})
}

fn chans(v: Vec<Value>) -> Vec<Channel> {
    v.into_iter().map(|c| serde_json::from_value(c).expect("a channel")).collect()
}

fn merge(base: Option<Vec<Value>>, ours: Vec<Value>, theirs: Vec<Value>) -> Merged {
    let base = base.map(chans);
    merge_import(base.as_deref(), &chans(ours), &chans(theirs), &[])
}

fn tags_of(m: &Merged, id: &str) -> Vec<(String, String)> {
    m.channels
        .iter()
        .flat_map(|c| c.devices.iter())
        .find(|d| d.id == id)
        .map(|d| d.tags.iter().map(|t| (t.name.clone(), t.address.clone())).collect())
        .unwrap_or_default()
}

fn host_of(m: &Merged, id: &str) -> Option<String> {
    m.channels.iter().flat_map(|c| c.devices.iter()).find(|d| d.id == id).map(|d| d.host.clone())
}

fn base() -> Vec<Value> {
    vec![ch(
        "A",
        vec![
            dev("A", "P1", "192.0.2.1", vec![tag("T1", "1"), tag("T2", "2")]),
            dev("A", "P2", "192.0.2.2", vec![tag("X", "9")]),
        ],
    )]
}

#[test]
fn nothing_changed_anywhere() {
    let m = merge(Some(base()), base(), base());
    assert!(m.conflicts.is_empty());
    assert_eq!(m.channels, chans(base()));
    assert!(
        m.summary.devices_added.is_empty()
            && m.summary.devices_removed.is_empty()
            && m.summary.devices_changed.is_empty()
    );
}

#[test]
fn the_export_changed_it_and_you_did_not_so_theirs_is_taken() {
    let mut theirs = base();
    theirs[0]["devices"][0]["host"] = json!("192.0.2.77");
    theirs[0]["devices"][0]["tags"][0]["address"] = json!("100");
    let m = merge(Some(base()), base(), theirs);
    assert!(m.conflicts.is_empty());
    assert_eq!(host_of(&m, "A/P1").as_deref(), Some("192.0.2.77"));
    assert_eq!(tags_of(&m, "A/P1")[0], ("T1".to_string(), "100".to_string()));
    assert_eq!(m.summary.devices_changed, ["A/P1"]);
    assert_eq!(m.summary.tags_changed, 1);
}

#[test]
fn you_changed_it_and_the_export_did_not_so_yours_is_kept() {
    let mut ours = base();
    ours[0]["devices"][0]["host"] = json!("10.0.0.5");
    ours[0]["devices"][0]["publish"]["sub_device_id"] = json!("CONFIRMED_ID");
    let m = merge(Some(base()), ours, base());
    assert!(m.conflicts.is_empty());
    assert_eq!(host_of(&m, "A/P1").as_deref(), Some("10.0.0.5"));
    let d = m.channels[0].devices[0].clone();
    assert_eq!(
        d.publish.sub_device_id.as_deref(),
        Some("CONFIRMED_ID"),
        "a confirmed SubDeviceId survives a re-import"
    );
}

#[test]
fn both_changed_the_same_field_differently_is_a_conflict_and_yours_is_kept() {
    let (mut ours, mut theirs) = (base(), base());
    ours[0]["devices"][0]["host"] = json!("10.0.0.5");
    theirs[0]["devices"][0]["host"] = json!("192.0.2.77");
    ours[0]["devices"][0]["tags"][1]["address"] = json!("20");
    theirs[0]["devices"][0]["tags"][1]["address"] = json!("21");
    let m = merge(Some(base()), ours, theirs);
    assert_eq!(m.conflicts.len(), 2);
    let c = &m.conflicts[0];
    assert_eq!((c.kind, c.path.as_str()), ("field", "A/P1/host"));
    assert_eq!(
        (c.base.clone(), c.ours.clone(), c.theirs.clone()),
        (json!("192.0.2.1"), json!("10.0.0.5"), json!("192.0.2.77"))
    );
    assert_eq!(m.conflicts[1].path, "A/P1#T2/address");
    assert_eq!(host_of(&m, "A/P1").as_deref(), Some("10.0.0.5"));
    assert_eq!(tags_of(&m, "A/P1")[1].1, "20");
}

#[test]
fn both_made_the_same_change_is_no_conflict() {
    let (mut ours, mut theirs) = (base(), base());
    ours[0]["devices"][0]["host"] = json!("10.0.0.9");
    theirs[0]["devices"][0]["host"] = json!("10.0.0.9");
    let m = merge(Some(base()), ours, theirs);
    assert!(m.conflicts.is_empty());
    assert_eq!(host_of(&m, "A/P1").as_deref(), Some("10.0.0.9"));
}

#[test]
fn nested_fields_merge_one_by_one() {
    let (mut ours, mut theirs) = (base(), base());
    ours[0]["devices"][0]["params"] = json!({"slot": 1});
    theirs[0]["devices"][0]["publish"]["env"] = json!("prod");
    let m = merge(Some(base()), ours, theirs);
    assert!(m.conflicts.is_empty(), "{:?}", m.conflicts);
    let d = &m.channels[0].devices[0];
    assert_eq!((d.params.get("slot").cloned(), d.publish.env.clone()), (Some(json!(1)), "prod".to_string()));
}

#[test]
fn new_devices_and_tags_in_the_export_are_added() {
    let mut theirs = base();
    theirs[0]["devices"][0]["tags"].as_array_mut().unwrap().push(tag("T3", "3"));
    theirs[0]["devices"].as_array_mut().unwrap().push(dev("A", "P3", "192.0.2.3", vec![tag("Y", "7")]));
    theirs.push(ch("B", vec![dev("B", "Q1", "192.0.2.4", vec![tag("Z", "8")])]));
    let m = merge(Some(base()), base(), theirs);
    assert!(m.conflicts.is_empty());
    assert_eq!(m.summary.devices_added, ["A/P3", "B/Q1"]);
    assert_eq!(m.summary.channels_added, ["B"]);
    assert_eq!(m.summary.tags_added, 3);
    assert_eq!(tags_of(&m, "A/P1").len(), 3);
    assert_eq!(m.channels.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["A", "B"]);
}

#[test]
fn what_you_added_stays() {
    let mut ours = base();
    ours[0]["devices"].as_array_mut().unwrap().push(dev("A", "MINE", "10.0.0.1", vec![tag("M", "1")]));
    ours[0]["devices"][0]["tags"].as_array_mut().unwrap().push(tag("MYTAG", "5"));
    ours.push(ch("MYCH", vec![]));
    let m = merge(Some(base()), ours.clone(), base());
    assert!(m.conflicts.is_empty());
    assert_eq!(m.channels, chans(ours));
}

#[test]
fn what_the_export_dropped_goes_only_if_you_never_touched_it() {
    // dropped and untouched: removed
    let mut theirs = base();
    theirs[0]["devices"][0]["tags"].as_array_mut().unwrap().remove(1);
    theirs[0]["devices"].as_array_mut().unwrap().remove(1);
    let m = merge(Some(base()), base(), theirs.clone());
    assert!(m.conflicts.is_empty());
    assert_eq!(m.summary.devices_removed, ["A/P2"]);
    assert_eq!(m.summary.tags_removed, 1);
    assert_eq!(tags_of(&m, "A/P1").len(), 1);
    assert!(host_of(&m, "A/P2").is_none());
    // dropped but you edited it: kept and reported, never silently deleted
    let mut ours = base();
    ours[0]["devices"][1]["host"] = json!("10.9.9.9");
    ours[0]["devices"][0]["tags"][1]["address"] = json!("22");
    let m = merge(Some(base()), ours, theirs);
    let mut got: Vec<(&str, &str)> = m.conflicts.iter().map(|c| (c.kind, c.path.as_str())).collect();
    got.sort();
    assert_eq!(got, [("removed_by_import", "A/P1#T2"), ("removed_by_import", "A/P2")]);
    assert_eq!(host_of(&m, "A/P2").as_deref(), Some("10.9.9.9"));
    assert_eq!(tags_of(&m, "A/P1").len(), 2);
}

#[test]
fn what_you_removed_stays_removed_unless_the_export_changed_it() {
    let mut ours = base();
    ours[0]["devices"].as_array_mut().unwrap().remove(1);
    ours[0]["devices"][0]["tags"].as_array_mut().unwrap().remove(1);
    // the export did not touch them: no conflict, still removed
    let m = merge(Some(base()), ours.clone(), base());
    assert!(m.conflicts.is_empty());
    assert!(host_of(&m, "A/P2").is_none());
    assert_eq!(tags_of(&m, "A/P1").len(), 1);
    // the export changed the device you removed: reported, stays removed
    let mut theirs = base();
    theirs[0]["devices"][1]["host"] = json!("192.0.2.99");
    let m = merge(Some(base()), ours, theirs);
    assert_eq!(m.conflicts.len(), 1);
    assert_eq!((m.conflicts[0].kind, m.conflicts[0].path.as_str()), ("removed_by_you", "A/P2"));
    assert!(host_of(&m, "A/P2").is_none());
}

#[test]
fn a_channel_the_export_dropped() {
    let both = vec![
        ch("A", vec![dev("A", "P1", "192.0.2.1", vec![tag("T1", "1")])]),
        ch("B", vec![dev("B", "Q1", "192.0.2.4", vec![])]),
    ];
    let theirs = vec![both[0].clone()];
    let m = merge(Some(both.clone()), both.clone(), theirs.clone());
    assert!(m.conflicts.is_empty());
    assert_eq!(
        (m.summary.channels_removed.clone(), m.summary.devices_removed.clone()),
        (vec!["B".to_string()], vec!["B/Q1".to_string()])
    );
    assert_eq!(m.channels.len(), 1);
    let mut edited = both.clone();
    edited[1]["devices"][0]["host"] = json!("10.1.1.1");
    let m = merge(Some(both), edited, theirs);
    assert_eq!(m.conflicts.len(), 1);
    assert_eq!(m.channels.len(), 2, "an edited channel is not deleted");
}

#[test]
fn without_a_previous_import_the_project_wins() {
    let mut ours = base();
    ours[0]["devices"][0]["host"] = json!("10.0.0.5");
    let mut theirs = base();
    theirs[0]["devices"][0]["host"] = json!("192.0.2.77");
    theirs[0]["devices"].as_array_mut().unwrap().push(dev("A", "NEW", "192.0.2.50", vec![]));
    let m = merge(None, ours, theirs);
    assert!(m.conflicts.is_empty(), "no base, no conflicts: the project is kept");
    assert_eq!(host_of(&m, "A/P1").as_deref(), Some("10.0.0.5"));
    assert_eq!(m.summary.devices_added, ["A/NEW"]);
    assert_eq!(m.summary.devices_kept_yours, ["A/P1", "A/P2"]);
    assert!(m.notes[0].contains("no previous import") && m.notes[0].contains("2 device(s)"), "{:?}", m.notes);
    // and against an empty project it is a plain import
    let m = merge(None, vec![], base());
    assert_eq!(m.channels, chans(base()));
    assert_eq!(m.summary.devices_added.len(), 2);
}

#[test]
fn the_merge_is_idempotent_and_never_loses_a_device_without_saying() {
    // re-merging the result with the same export and the result as the new base changes nothing
    let mut theirs = base();
    theirs[0]["devices"][0]["host"] = json!("192.0.2.77");
    theirs[0]["devices"][0]["tags"].as_array_mut().unwrap().push(tag("T9", "9"));
    let first = merge(Some(base()), base(), theirs.clone());
    let again = merge_import(Some(&chans(theirs.clone())), &first.channels, &chans(theirs), &[]);
    assert_eq!(again.channels, first.channels);
    assert!(again.conflicts.is_empty() && again.summary.devices_added.is_empty());
}

#[test]
fn a_write_grant_is_never_created_changed_or_dropped_by_a_merge() {
    // an export that (wrongly) carries a grant: the merge reports an error instead of taking it
    let mut theirs = base();
    theirs[0]["devices"][0]["tags"][0]["write"] =
        json!({"roles": ["operator"], "interfaces": ["rest"], "min": 0, "max": 10});
    let m = merge(Some(base()), base(), theirs);
    assert_eq!(m.errors.len(), 1, "{:?}", m.errors);
    assert!(m.errors[0].contains("A/P1#T1") && m.errors[0].contains("never"), "{:?}", m.errors);
    // yours stays untouched when the export changes the tag next to it
    let mut ours = base();
    ours[0]["devices"][0]["tags"][0]["write"] =
        json!({"roles": ["operator"], "interfaces": ["rest"], "min": 0, "max": 10});
    let mut theirs = base();
    theirs[0]["devices"][0]["tags"][0]["address"] = json!("77");
    let m = merge(Some(base()), ours, theirs);
    assert!(m.errors.is_empty() && m.conflicts.is_empty(), "{:?}", m.errors);
    let t = &m.channels[0].devices[0].tags[0];
    assert_eq!(t.address, "77");
    assert!(t.write.is_some(), "the grant survived the address change");
}

// ------------------------------------------------------------------------------ what a pattern selects keeps its device

/// The export drops device `A/P2` (and tag `A/P1#T2`); `doc` is the rest of the project; the merge result.
fn merge_dropping_with(doc: Value) -> Merged {
    let mut theirs = base();
    theirs[0]["devices"][0]["tags"].as_array_mut().unwrap().remove(1);
    theirs[0]["devices"].as_array_mut().unwrap().remove(1);
    let (b, o, t) = (chans(base()), chans(base()), chans(theirs));
    let protect = Protect::from_project(&doc, &o);
    merge_import_with(
        Some(Side { channels: &b, excluded: &[] }),
        Side { channels: &o, excluded: &[] },
        Side { channels: &t, excluded: &[] },
        &MergeOptions { prefer: Prefer::Yours, protect: Some(&protect) },
    )
}

fn kept_reasons(m: &Merged) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = m
        .conflicts
        .iter()
        .filter(|c| c.kind == "removed_by_import")
        .map(|c| (c.path.clone(), c.note.clone().unwrap_or_default()))
        .collect();
    v.sort();
    v
}

#[test]
fn a_stream_that_selects_by_pattern_keeps_the_device_and_the_tag_it_selects() {
    for (pattern, device_kept) in
        [("A/**", true), ("A/P2/*", true), ("A/*/X", true), ("A/P?/X", true), ("A/P1/*", false), ("B/**", false)]
    {
        let m = merge_dropping_with(json!({"streams": [{"id": "s1", "select": {"include": [pattern]}}]}));
        assert_eq!(host_of(&m, "A/P2").is_some(), device_kept, "{pattern}");
        if device_kept {
            let reasons = kept_reasons(&m);
            assert!(reasons.iter().any(|(p, n)| p == "A/P2" && n.contains("stream s1")), "{pattern}: {reasons:?}");
        }
    }
    // a tag selected by a pattern is kept with the reason, a tag it does not select goes
    let m = merge_dropping_with(json!({"streams": [{"id": "s1", "select": {"include": ["A/P1/T*"]}}]}));
    assert_eq!(tags_of(&m, "A/P1").len(), 2);
    assert!(kept_reasons(&m).iter().any(|(p, n)| p == "A/P1#T2" && n.contains("stream s1")));
    let m = merge_dropping_with(json!({"streams": [{"id": "s1", "select": {"include": ["A/P1/T1"]}}]}));
    assert_eq!(tags_of(&m, "A/P1").len(), 1, "an exact path to T1 does not protect T2");
}

#[test]
fn an_exclude_takes_a_tag_out_of_what_a_pattern_protects() {
    let m = merge_dropping_with(
        json!({"streams": [{"id": "s1", "select": {"include": ["A/**"], "exclude": ["A/P2/X", "**/T2"]}}]}),
    );
    assert!(host_of(&m, "A/P2").is_none(), "the only tag of the device is excluded");
    assert_eq!(tags_of(&m, "A/P1").len(), 1);
    // an exact path in `exclude` is not a use
    let m =
        merge_dropping_with(json!({"streams": [{"id": "s1", "select": {"include": ["Z/**"], "exclude": ["A/P2/X"]}}]}));
    assert!(host_of(&m, "A/P2").is_none());
}

#[test]
fn log_groups_by_device_group_and_column_keys_keep_their_device() {
    // `device:` prefix, with a pattern and exact
    for sel in ["device:A/P?", "device:A/P2"] {
        let m = merge_dropping_with(json!({"log_groups": [{"id": "lg", "select": {"include": [sel]}}]}));
        assert!(host_of(&m, "A/P2").is_some(), "{sel}");
    }
    // a wide group names its tags as the keys of `columns`
    let m = merge_dropping_with(
        json!({"log_groups": [{"id": "wide", "select": {"include": ["A/P2/X"]}, "columns": {"A/P2/X": "x"}}]}),
    );
    assert!(kept_reasons(&m).iter().any(|(p, n)| p == "A/P2" && n.contains("log group wide")));
    let m = merge_dropping_with(
        json!({"log_groups": [{"id": "wide", "select": {"include": []}, "columns": {"A/P2/X": "x"}}]}),
    );
    assert!(host_of(&m, "A/P2").is_some(), "the column key alone protects");
    // a group (`Group.Tag`) pattern
    let mut ours = base();
    ours[0]["devices"][1]["tags"] = json!([tag("Pumps.Speed", "9"), tag("Other", "8")]);
    let mut theirs = ours.clone();
    theirs[0]["devices"].as_array_mut().unwrap().remove(1);
    let (b, o, t) = (chans(ours.clone()), chans(ours), chans(theirs));
    for (sel, kept) in [("group:A/P2/Pump*", true), ("group:A/P2/Pumps", true), ("group:A/P2/Nope*", false)] {
        let protect =
            Protect::from_project(&json!({"alarms": [], "streams": [{"id": "g", "select": {"include": [sel]}}]}), &o);
        let m = merge_import_with(
            Some(Side { channels: &b, excluded: &[] }),
            Side { channels: &o, excluded: &[] },
            Side { channels: &t, excluded: &[] },
            &MergeOptions { prefer: Prefer::Yours, protect: Some(&protect) },
        );
        assert_eq!(host_of(&m, "A/P2").is_some(), kept, "{sel}");
    }
}

#[test]
fn a_pattern_reaching_a_device_that_has_no_tag_keeps_it() {
    let mut ours = base();
    ours[0]["devices"][1]["tags"] = json!([]);
    let mut theirs = ours.clone();
    theirs[0]["devices"].as_array_mut().unwrap().remove(1);
    let (b, o, t) = (chans(ours.clone()), chans(ours), chans(theirs));
    for (sel, kept) in [("A/**", true), ("A/P2/*", true), ("B/**", false)] {
        let protect = Protect::from_project(&json!({"streams": [{"id": "s", "select": {"include": [sel]}}]}), &o);
        let m = merge_import_with(
            Some(Side { channels: &b, excluded: &[] }),
            Side { channels: &o, excluded: &[] },
            Side { channels: &t, excluded: &[] },
            &MergeOptions { prefer: Prefer::Yours, protect: Some(&protect) },
        );
        assert_eq!(host_of(&m, "A/P2").is_some(), kept, "{sel}");
    }
}
