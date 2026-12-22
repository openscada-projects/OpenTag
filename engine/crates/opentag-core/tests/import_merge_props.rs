//! Property tests of the three-way import merge (`config::import_merge`, D-227/D-412): random projects, random edits by
//! the operator and by the export, and the laws the merge must keep whatever they are. Seeded, so a failure names the
//! seed that reproduces it.

use std::collections::{BTreeMap, BTreeSet};

use opentag_core::config::import_merge::{
    merge_import, merge_import_with, MergeOptions, Merged, Prefer, Protect, Side,
};
use opentag_core::config::{Channel, ExcludedDevice};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::{json, Value};

const CASES: u64 = 600;

fn chans(v: &Value) -> Vec<Channel> {
    serde_json::from_value(v.clone()).expect("channels")
}

fn tag(name: &str, address: &str) -> Value {
    json!({"name": name, "address": address, "dtype": "int16"})
}

fn dev(channel: &str, name: &str, host: &str, tags: Vec<Value>) -> Value {
    json!({"id": format!("{channel}/{name}"), "channel": channel, "name": name, "driver": "modbus_tcp", "host": host,
           "port": 502, "publish": {"sub_device_id": format!("SUB_{channel}_{name}")}, "tags": tags})
}

/// A random project: 1 to 3 channels, 0 to 4 devices each, 0 to 5 tags each; every name and address is unique, so
/// the identity of a device or tag is its name only.
fn random_project(rng: &mut StdRng) -> Value {
    let mut n = 0u32;
    let mut next = |p: &str| {
        n += 1;
        format!("{p}{n}")
    };
    let channels: Vec<Value> = (0..rng.random_range(1..=3))
        .map(|_| {
            let cname = next("C");
            let devices: Vec<Value> = (0..rng.random_range(0..=4))
                .map(|_| {
                    let dname = next("D");
                    let tags = (0..rng.random_range(0..=5)).map(|_| tag(&next("T"), &next("A"))).collect();
                    let host = format!("192.0.2.{}", rng.random_range(1..250));
                    dev(&cname, &dname, &host, tags)
                })
                .collect();
            json!({"name": cname, "devices": devices})
        })
        .collect();
    Value::Array(channels)
}

fn devices_mut(p: &mut Value) -> Vec<&mut Value> {
    p.as_array_mut().unwrap().iter_mut().flat_map(|c| c["devices"].as_array_mut().unwrap().iter_mut()).collect()
}

fn device_ids(p: &Value) -> Vec<String> {
    p.as_array()
        .unwrap()
        .iter()
        .flat_map(|c| c["devices"].as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap().to_string()))
        .collect()
}

fn find<'a>(p: &'a Value, id: &str) -> Option<&'a Value> {
    p.as_array().unwrap().iter().flat_map(|c| c["devices"].as_array().unwrap().iter()).find(|d| d["id"] == id)
}

/// One random edit. `fresh` makes names that no other edit or project uses.
fn edit(p: &mut Value, rng: &mut StdRng, fresh: &mut u32, only: Option<&BTreeSet<String>>) {
    let mut devs = devices_mut(p);
    devs.retain(|d| only.is_none_or(|o| o.contains(d["id"].as_str().unwrap())));
    if devs.is_empty() {
        return;
    }
    let i = rng.random_range(0..devs.len());
    let d = &mut *devs[i];
    *fresh += 1;
    match rng.random_range(0..5) {
        0 => d["host"] = json!(format!("10.{}.0.1", *fresh)),
        1 => {
            let tags = d["tags"].as_array_mut().unwrap();
            if let Some(t) = tags.first_mut() {
                t["address"] = json!(format!("E{}", *fresh));
            }
        }
        2 => d["tags"].as_array_mut().unwrap().push(tag(&format!("N{}", *fresh), &format!("NA{}", *fresh))),
        3 => {
            let tags = d["tags"].as_array_mut().unwrap();
            if !tags.is_empty() {
                tags.remove(0);
            }
        }
        _ => d["publish"]["sub_device_id"] = json!(format!("CONF_{}", *fresh)),
    }
}

fn run(base: &Value, ours: &Value, theirs: &Value, prefer: Prefer) -> Merged {
    let (b, o, t) = (chans(base), chans(ours), chans(theirs));
    merge_import_with(
        Some(Side { channels: &b, excluded: &[] }),
        Side { channels: &o, excluded: &[] },
        Side { channels: &t, excluded: &[] },
        &MergeOptions { prefer, protect: None },
    )
}

fn as_json(m: &Merged) -> Value {
    serde_json::to_value(&m.channels).unwrap()
}

fn normal(v: &Value) -> Value {
    serde_json::to_value(chans(v)).unwrap()
}

#[test]
fn re_importing_the_same_export_is_no_change_whatever_the_operator_did() {
    for seed in 0..CASES {
        let mut rng = StdRng::seed_from_u64(seed);
        let base = random_project(&mut rng);
        let mut ours = base.clone();
        let mut fresh = 0;
        for _ in 0..rng.random_range(0..6) {
            edit(&mut ours, &mut rng, &mut fresh, None);
        }
        for prefer in [Prefer::Yours, Prefer::Import] {
            let m = run(&base, &ours, &base, prefer);
            assert_eq!(as_json(&m), normal(&ours), "seed {seed}: the operator's project is unchanged");
            assert!(m.conflicts.is_empty(), "seed {seed}: {:?}", m.conflicts);
            assert!(m.errors.is_empty());
            assert!(
                m.summary.devices_added.is_empty()
                    && m.summary.devices_removed.is_empty()
                    && m.summary.devices_changed.is_empty()
                    && m.summary.tags_added + m.summary.tags_removed + m.summary.tags_changed == 0,
                "seed {seed}: {:?}",
                m.summary
            );
        }
    }
}

#[test]
fn a_merge_applied_twice_with_the_result_as_the_base_changes_nothing_more() {
    for seed in 0..CASES {
        let mut rng = StdRng::seed_from_u64(1_000_000 + seed);
        let base = random_project(&mut rng);
        let (mut ours, mut theirs) = (base.clone(), base.clone());
        let mut fresh = 0;
        for _ in 0..rng.random_range(0..5) {
            edit(&mut ours, &mut rng, &mut fresh, None);
        }
        for _ in 0..rng.random_range(0..5) {
            edit(&mut theirs, &mut rng, &mut fresh, None);
        }
        for prefer in [Prefer::Yours, Prefer::Import] {
            let first = run(&base, &ours, &theirs, prefer);
            assert!(first.errors.is_empty(), "seed {seed}: {:?}", first.errors);
            // the import is applied: the base is the export, the project the merge; the same file again
            let again = run(&theirs, &as_json(&first), &theirs, prefer);
            assert_eq!(as_json(&again), as_json(&first), "seed {seed}");
            assert!(again.conflicts.is_empty(), "seed {seed}: conflicts do not come back: {:?}", again.conflicts);
        }
    }
}

#[test]
fn disjoint_edits_all_arrive_and_nothing_conflicts() {
    for seed in 0..CASES {
        let mut rng = StdRng::seed_from_u64(2_000_000 + seed);
        let base = random_project(&mut rng);
        let ids = device_ids(&base);
        if ids.len() < 2 {
            continue;
        }
        // the operator edits some devices, the export others
        let (mine, theirs_ids): (BTreeSet<String>, BTreeSet<String>) = {
            let mut a = BTreeSet::new();
            let mut b = BTreeSet::new();
            for id in &ids {
                if rng.random_bool(0.5) {
                    a.insert(id.clone());
                } else {
                    b.insert(id.clone());
                }
            }
            (a, b)
        };
        let (mut ours, mut theirs) = (base.clone(), base.clone());
        let mut fresh = 0;
        for _ in 0..rng.random_range(0..5) {
            edit(&mut ours, &mut rng, &mut fresh, Some(&mine));
        }
        for _ in 0..rng.random_range(0..5) {
            edit(&mut theirs, &mut rng, &mut fresh, Some(&theirs_ids));
        }
        let m = run(&base, &ours, &theirs, Prefer::Yours);
        assert!(m.conflicts.is_empty(), "seed {seed}: {:?}", m.conflicts);
        let merged = as_json(&m);
        for id in &ids {
            // the side that touched a device decides it (the export's tag edits merge by tag name)
            let want = if mine.contains(id) { find(&ours, id) } else { find(&theirs, id) };
            let got = find(&merged, id);
            assert_eq!(got.map(|d| d.to_string()), want.map(|d| normal_device(d).to_string()), "seed {seed}: {id}");
        }
    }
}

fn normal_device(d: &Value) -> Value {
    let wrapped = json!([{"name": d["channel"], "devices": [d]}]);
    normal(&wrapped)[0]["devices"][0].clone()
}

#[test]
fn nothing_the_operator_added_or_edited_is_lost_or_overwritten() {
    for seed in 0..CASES {
        let mut rng = StdRng::seed_from_u64(3_000_000 + seed);
        let base = random_project(&mut rng);
        let (mut ours, mut theirs) = (base.clone(), base.clone());
        let mut fresh = 0;
        for _ in 0..rng.random_range(0..6) {
            edit(&mut ours, &mut rng, &mut fresh, None);
        }
        // the operator adds a device and a tag, as a person would
        let cname = base[0]["name"].as_str().unwrap().to_string();
        ours[0]["devices"].as_array_mut().unwrap().push(dev(&cname, "MINE", "10.0.0.1", vec![tag("M1", "MA1")]));
        for _ in 0..rng.random_range(0..6) {
            edit(&mut theirs, &mut rng, &mut fresh, None);
        }
        // and the export sometimes drops a whole device
        let ids = device_ids(&theirs);
        if !ids.is_empty() && rng.random_bool(0.5) {
            let gone = ids[rng.random_range(0..ids.len())].clone();
            for c in theirs.as_array_mut().unwrap() {
                c["devices"].as_array_mut().unwrap().retain(|d| d["id"] != json!(gone));
            }
        }
        let m = run(&base, &ours, &theirs, Prefer::Yours);
        assert!(m.errors.is_empty(), "seed {seed}");
        let merged = as_json(&m);
        assert!(find(&merged, &format!("{cname}/MINE")).is_some(), "seed {seed}: an added device stays");
        // every device the operator has is still there unless the merge said it removed it (and then it was untouched)
        for id in device_ids(&ours) {
            let kept = find(&merged, &id).is_some();
            let removed = m.summary.devices_removed.contains(&id);
            assert!(
                kept != removed,
                "seed {seed}: {id} is either kept or reported removed: kept={kept} removed={removed}"
            );
            if removed {
                assert_eq!(find(&ours, &id), find(&base, &id), "seed {seed}: only a device nobody edited is removed");
            }
        }
        // every conflict keeps the operator's value
        for c in m.conflicts.iter().filter(|c| c.kind == "field") {
            assert_eq!(c.kept, "yours");
        }
        // every tag the operator has on a device that is still there is there, unless it was dropped untouched
        for id in device_ids(&ours) {
            let (Some(o), Some(g)) = (find(&ours, &id), find(&merged, &id)) else { continue };
            let names: BTreeSet<&str> =
                g["tags"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
            for t in o["tags"].as_array().unwrap() {
                let n = t["name"].as_str().unwrap();
                if !names.contains(n) {
                    let in_base = find(&base, &id)
                        .and_then(|b| b["tags"].as_array().unwrap().iter().find(|x| x["name"] == t["name"]));
                    assert_eq!(
                        in_base,
                        Some(t),
                        "seed {seed}: tag {id}#{n} was edited or added by the operator and is gone"
                    );
                }
            }
        }
    }
}

#[test]
fn what_the_export_added_arrives_and_what_it_dropped_goes_only_untouched() {
    for seed in 0..CASES {
        let mut rng = StdRng::seed_from_u64(4_000_000 + seed);
        let base = random_project(&mut rng);
        let mut theirs = base.clone();
        let cname = base[0]["name"].as_str().unwrap().to_string();
        theirs[0]["devices"].as_array_mut().unwrap().push(dev(&cname, "NEWDEV", "10.1.1.1", vec![tag("X", "XA")]));
        let m = run(&base, &base, &theirs, Prefer::Yours);
        assert!(find(&as_json(&m), &format!("{cname}/NEWDEV")).is_some(), "seed {seed}");
        assert_eq!(m.summary.devices_added, [format!("{cname}/NEWDEV")]);
        // and dropped again: gone, since the project never touched it (the project has it from the first merge)
        let m2 = run(&theirs, &as_json(&m), &base, Prefer::Yours);
        assert!(find(&as_json(&m2), &format!("{cname}/NEWDEV")).is_none(), "seed {seed}");
        // an edit by the operator in between keeps it
        let mut edited = as_json(&m);
        for d in devices_mut(&mut edited) {
            if d["id"] == json!(format!("{cname}/NEWDEV")) {
                d["host"] = json!("10.9.9.9");
            }
        }
        let m3 = run(&theirs, &edited, &base, Prefer::Yours);
        assert!(find(&as_json(&m3), &format!("{cname}/NEWDEV")).is_some(), "seed {seed}");
        assert_eq!(m3.conflicts.len(), 1);
        assert_eq!(m3.conflicts[0].kind, "removed_by_import");
    }
}

#[test]
fn grants_are_never_touched() {
    for seed in 0..CASES {
        let mut rng = StdRng::seed_from_u64(5_000_000 + seed);
        let base = random_project(&mut rng);
        let mut ours = base.clone();
        // a grant on the first tag of the first device that has one
        let mut granted: Option<String> = None;
        for d in devices_mut(&mut ours) {
            if let Some(t) = d["tags"].as_array_mut().unwrap().first_mut() {
                t["write"] = json!({"roles": ["operator"], "interfaces": ["rest"], "min": 0, "max": 10});
                d["writes"] = json!({"enabled": true, "identity": "none"});
                granted = Some(d["id"].as_str().unwrap().to_string());
                break;
            }
        }
        let mut theirs = base.clone();
        let mut fresh = 0;
        for _ in 0..rng.random_range(0..6) {
            edit(&mut theirs, &mut rng, &mut fresh, None);
        }
        for prefer in [Prefer::Yours, Prefer::Import] {
            let m = run(&base, &ours, &theirs, prefer);
            let merged = as_json(&m);
            if let Some(id) = &granted {
                if let (Some(o), Some(g)) = (find(&ours, id).map(normal_device), find(&merged, id)) {
                    assert_eq!(g["writes"], o["writes"], "seed {seed}");
                    let o_first = &o["tags"][0];
                    let g_tag = g["tags"].as_array().unwrap().iter().find(|t| t["name"] == o_first["name"]);
                    if let Some(g_tag) = g_tag {
                        assert_eq!(g_tag["write"], o_first["write"], "seed {seed}");
                    }
                }
            }
            // and the export never creates one anywhere
            let text = serde_json::to_string(&merged).unwrap();
            let grants_now = text.matches("\"write\"").count() + text.matches("\"writes\"").count();
            let grants_ours = serde_json::to_string(&normal(&ours)).unwrap();
            let grants_ours = grants_ours.matches("\"write\"").count() + grants_ours.matches("\"writes\"").count();
            assert!(grants_now <= grants_ours, "seed {seed}: the import added a grant");
        }
    }
}

#[test]
fn a_device_something_still_uses_is_never_removed_and_a_rename_is_spotted() {
    for seed in 0..CASES {
        let mut rng = StdRng::seed_from_u64(6_000_000 + seed);
        let mut base = random_project(&mut rng);
        let ids = device_ids(&base);
        let Some(victim) = ids.first().cloned() else { continue };
        // the victim has tags, so that a rename can be spotted by its addresses
        let cname = victim.split('/').next().unwrap().to_string();
        for d in devices_mut(&mut base) {
            if d["id"] == json!(victim) && d["tags"].as_array().unwrap().is_empty() {
                d["tags"] = json!([tag("TT", "TTA")]);
            }
        }
        // the export renames it
        let mut theirs = base.clone();
        let renamed = format!("{cname}/RENAMED");
        for d in devices_mut(&mut theirs) {
            if d["id"] == json!(victim) {
                d["id"] = json!(renamed);
                d["name"] = json!("RENAMED");
            }
        }
        let doc = json!({"alarms": [{"id": "a1", "tag": format!("{victim}/{}", find(&base, &victim).unwrap()["tags"][0]["name"].as_str().unwrap()), "type": "limit"}]});
        let protect = Protect::from_project(&doc, &chans(&base));
        let (b, o, t) = (chans(&base), chans(&base), chans(&theirs));
        let m = merge_import_with(
            Some(Side { channels: &b, excluded: &[] }),
            Side { channels: &o, excluded: &[] },
            Side { channels: &t, excluded: &[] },
            &MergeOptions { prefer: Prefer::Yours, protect: Some(&protect) },
        );
        let merged = as_json(&m);
        assert!(find(&merged, &victim).is_some(), "seed {seed}: the alarm's device stays");
        assert!(find(&merged, &renamed).is_some(), "seed {seed}: and the new one arrives");
        assert!(
            m.conflicts.iter().any(|c| c.path == victim && c.note.as_deref().is_some_and(|n| n.contains("alarm a1"))),
            "seed {seed}"
        );
        assert!(m.renames.iter().any(|r| r.from == victim && r.to == renamed), "seed {seed}: {:?}", m.renames);
        // without the alarm the old one goes, and the rename is still reported
        let m = merge_import(Some(&b), &o, &t, &[]);
        assert!(find(&as_json(&m), &victim).is_none(), "seed {seed}");
        assert!(m.renames.iter().any(|r| r.from == victim && r.to == renamed), "seed {seed}");
    }
}

#[test]
fn the_excluded_list_follows_the_export_and_never_names_a_device_of_the_project() {
    let ex = |c: &str, d: &str, reason: &str| ExcludedDevice {
        channel: c.into(),
        device: d.into(),
        kep_driver: "Simulator".into(),
        tags: 1,
        reason: reason.into(),
    };
    for seed in 0..CASES {
        let mut rng = StdRng::seed_from_u64(7_000_000 + seed);
        let base = random_project(&mut rng);
        let (b, o) = (chans(&base), chans(&base));
        let ids = device_ids(&base);
        // the export excludes some devices of the project (they were edited into the export's excluded list) and one new one
        let mut theirs_ex = vec![ex("Z", "SIM", "simulator")];
        if let Some(id) = ids.first() {
            let (c, d) = id.split_once('/').unwrap();
            theirs_ex.push(ex(c, d, "now excluded"));
        }
        let m = merge_import_with(
            Some(Side { channels: &b, excluded: &[] }),
            Side { channels: &o, excluded: &[] },
            Side { channels: &b, excluded: &theirs_ex },
            &MergeOptions::default(),
        );
        for e in &m.excluded {
            assert!(!ids.contains(&format!("{}/{}", e.channel, e.device)), "seed {seed}: {e:?} is in the project");
        }
        assert!(m.excluded.iter().any(|e| e.device == "SIM"), "seed {seed}");
        // a second import with the first merge's excluded list as ours and base: unchanged
        let ours_ex = m.excluded.clone();
        let again = merge_import_with(
            Some(Side { channels: &b, excluded: &theirs_ex }),
            Side { channels: &o, excluded: &ours_ex },
            Side { channels: &b, excluded: &theirs_ex },
            &MergeOptions::default(),
        );
        assert_eq!(again.excluded, ours_ex, "seed {seed}");
    }
    let _: BTreeMap<u8, u8> = BTreeMap::new();
}
