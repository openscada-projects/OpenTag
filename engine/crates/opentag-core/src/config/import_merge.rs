//! The three-way merge of a KEPServerEX import into an existing project v2 (ADR-0013, step 2 of the v2 import).
//!
//! * **base**: the previous import, as it was written (`config/.import-base.json`; `None` for the first import into a
//!   project that was not made by one);
//! * **theirs**: the new import (`kep_import::v2_from_import`);
//! * **ours**: the project as it is now (the user's edits, streams, grants...).
//!
//! The merge works on the project's JSON, keyed by channel name, device id and tag name, and by leaf field below
//! those. For each field: `ours == theirs` keep it; `theirs == base` (the export did not change it) keep **ours**;
//! `ours == base` (the user did not change it) take **theirs**; otherwise it is a **conflict**: the user's value is
//! kept and the conflict is reported. Nothing is ever deleted silently: a device or tag the export dropped is removed
//! only when the user never touched it, otherwise it stays and is reported; what the user added stays. Streams, write
//! grants, node settings, the project's name and title are not part of an import and are never read here.
//!
//! Without a base (the first import into an existing project) the devices that are in both are **kept as they are**
//! (the project wins), the devices that are only in the import are added, and a note says how many were kept.
//!
//! On top of the plain merge (D-412):
//! * `Prefer` says who wins a **field** conflict (the default is yours; `Prefer::Import` takes the export's value and
//!   still reports the conflict). Nothing else is ever decided for you: a removal of something you edited is always kept.
//! * [`Protect`] keeps a device or tag the export dropped when a derived tag, an alarm, a stream or a log group of the
//!   project still names it (reported as `removed_by_import` with the users in `note`): the project would not load
//!   without it, and the things you added are never broken by an import.
//! * A device removed and a device added with the same driver, host, port and (nearly) the same addresses are listed as
//!   a probable **rename**; the merge never renames anything itself.
//! * The `write` and `writes` blocks (write grants, RFC 0002) are never merged: yours stay, the export has none, and
//!   a result that differs from yours in a grant is an error.
//! * A merged channel that cannot be read back is an **error** (`Merged::errors`), never a dropped channel.
//! * The excluded devices are merged like everything else (base, yours, export) and an entry whose device is in the
//!   project is dropped.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value as Json};

use super::models::{Channel, ExcludedDevice};
use super::streams::{path_pattern_matches, path_pattern_reaches};

/// Who wins when you and the export both changed the same field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Prefer {
    /// Your value stays (the default: an operator's edit is never overwritten by a re-import).
    #[default]
    Yours,
    /// The export's value is taken (the conflict is still reported, with `kept: "import"`).
    Import,
}

impl Prefer {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "yours" | "ours" | "project" => Some(Self::Yours),
            "import" | "theirs" | "export" => Some(Self::Import),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Yours => "yours",
            Self::Import => "import",
        }
    }
}

/// One thing the merge could not decide on its own.
#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    /// `field` (both changed it), `removed_by_import` (the export dropped what you edited, or what something of
    /// yours still uses) or `removed_by_you` (you removed what the export changed).
    pub kind: &'static str,
    /// `Channel/Device`, `Channel/Device#tag` or `Channel`, then `/field/path` below it; `excluded:Channel/Device`
    /// for an entry of the excluded list.
    pub path: String,
    pub base: Json,
    pub ours: Json,
    pub theirs: Json,
    /// Whose value is in the result: `yours` or `import` (only a `field` conflict with [`Prefer::Import`]).
    pub kept: &'static str,
    /// Why, when it is not obvious (what still uses a device the export dropped).
    pub note: Option<String>,
}

impl Conflict {
    pub fn to_json(&self) -> Json {
        let mut v = json!({"kind": self.kind, "path": self.path, "base": self.base, "ours": self.ours,
                           "theirs": self.theirs, "kept": self.kept});
        if let Some(n) = &self.note {
            v["note"] = json!(n);
        }
        v
    }
}

/// A device the export no longer has next to a new one that looks like it: probably renamed in KEPServerEX.
#[derive(Debug, Clone, PartialEq)]
pub struct Rename {
    pub from: String,
    pub to: String,
    /// Tags of the two with the same address, and how many each has.
    pub tags_matching: usize,
    pub tags_from: usize,
    pub tags_to: usize,
}

impl Rename {
    pub fn to_json(&self) -> Json {
        json!({"from": self.from, "to": self.to, "tags_matching": self.tags_matching, "tags_from": self.tags_from,
               "tags_to": self.tags_to})
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MergeSummary {
    pub devices_added: Vec<String>,
    pub devices_removed: Vec<String>,
    pub devices_changed: Vec<String>,
    pub devices_kept_yours: Vec<String>,
    pub tags_added: usize,
    pub tags_removed: usize,
    pub tags_changed: usize,
    pub channels_added: Vec<String>,
    pub channels_removed: Vec<String>,
    /// `Channel/Device` of the excluded list entries added and dropped.
    pub excluded_added: Vec<String>,
    pub excluded_removed: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Merged {
    pub channels: Vec<Channel>,
    pub excluded: Vec<ExcludedDevice>,
    pub conflicts: Vec<Conflict>,
    pub summary: MergeSummary,
    pub notes: Vec<String>,
    /// Probable renames (devices removed and added with the same host and addresses); nothing is renamed.
    pub renames: Vec<Rename>,
    /// Problems with the result itself (a channel that cannot be read back, a changed write grant). A merge with
    /// errors must not be written.
    pub errors: Vec<String>,
}

/// What the rest of the project (derived tags, alarms, streams, log groups) names, so that an import does not take
/// it away: `Channel/Device` -> who uses it, and `Channel/Device#tag` likewise.
#[derive(Debug, Clone, Default)]
pub struct Protect {
    devices: BTreeMap<String, Vec<String>>,
    tags: BTreeMap<String, Vec<String>>,
}

impl Protect {
    /// Look through the `derived`, `alarms`, `streams` and `log_groups` of a project document for what they name of the
    /// devices and tags in `channels`: exact paths `Channel/Device[/Tag]`, and the patterns of a `select` (`include`
    /// minus `exclude`, with the `group:` and `device:` prefixes), expanded the way RFC 0006 section 3 says a stream
    /// resolves them: `*` and `?` inside a level, `**` across levels. A pattern protects the devices and tags it selects
    /// now; for a device with no tag it protects the device when the pattern could name something below it.
    pub fn from_project(doc: &Json, channels: &[Channel]) -> Self {
        let mut p = Self::default();
        let mut ids: Vec<&str> = channels.iter().flat_map(|c| c.devices.iter().map(|d| d.id.as_str())).collect();
        ids.sort_by_key(|i| std::cmp::Reverse(i.len())); // the longest id first: `A/B` before `A`
        for (key, label) in
            [("derived", "derived tag"), ("alarms", "alarm"), ("streams", "stream"), ("log_groups", "log group")]
        {
            for spec in doc.get(key).and_then(Json::as_array).into_iter().flatten() {
                let who = format!("{label} {}", spec.get("id").and_then(Json::as_str).unwrap_or("?"));
                // what a `select` includes is patterns; its excludes name nothing that is used; everything else is exact
                let (mut includes, mut excludes, mut exact) = (Vec::new(), Vec::new(), Vec::new());
                if let Some(sel) = spec.get("select") {
                    leaves(sel.get("include").unwrap_or(&Json::Null), &mut includes);
                    leaves(sel.get("exclude").unwrap_or(&Json::Null), &mut excludes);
                    let mut rest = obj(spec);
                    rest.remove("select");
                    leaves(&Json::Object(rest), &mut exact);
                } else {
                    leaves(spec, &mut exact);
                }
                // a wide log group names its tags as the keys of `columns`
                if let Some(cols) = spec.get("columns").and_then(Json::as_object) {
                    exact.extend(cols.keys().cloned());
                }
                for s in exact.iter().chain(includes.iter()) {
                    let (kind, path) = match s.split_once(':') {
                        Some(("group", rest)) => ("group", rest),
                        Some(("device", rest)) => ("device", rest),
                        Some(("event", _)) => continue,
                        _ => ("tag", s.as_str()),
                    };
                    if path.contains(['*', '?']) {
                        p.expand(kind, path, &excludes, channels, &who);
                    } else {
                        p.exact(kind, path, &ids, channels, &who);
                    }
                }
            }
        }
        for v in p.devices.values_mut().chain(p.tags.values_mut()) {
            v.sort();
            v.dedup();
        }
        p
    }

    /// `Channel/Device`, `Channel/Device/Tag`, `device:Channel/Device`, `group:Channel/Device/Group`, written out.
    fn exact(&mut self, kind: &str, path: &str, ids: &[&str], channels: &[Channel], who: &str) {
        for id in ids {
            if path == *id {
                self.devices.entry((*id).to_string()).or_default().push(who.to_string());
                return;
            }
            let Some(rest) = path.strip_prefix(&format!("{id}/")) else { continue };
            self.devices.entry((*id).to_string()).or_default().push(who.to_string());
            if kind == "group" {
                // every tag of the group `Group.Tag`
                let prefix = format!("{rest}.");
                for d in channels.iter().flat_map(|c| &c.devices).filter(|d| d.id == *id) {
                    for t in d.tags.iter().filter(|t| t.name.starts_with(&prefix)) {
                        self.tags.entry(format!("{id}#{}", t.name)).or_default().push(who.to_string());
                    }
                }
            } else if kind == "tag" {
                self.tags.entry(format!("{id}#{rest}")).or_default().push(who.to_string());
            }
            return;
        }
    }

    /// A pattern, expanded against the tags and devices of the project.
    fn expand(&mut self, kind: &str, pattern: &str, excludes: &[String], channels: &[Channel], who: &str) {
        let excluded = |path: &str| {
            excludes.iter().any(|e| match e.split_once(':') {
                Some(("group" | "device" | "event", _)) => false, // those prefixes are matched on their own, below
                _ => path_pattern_matches(e, path),
            })
        };
        let excluded_group = |group: &str| {
            excludes.iter().any(|e| e.strip_prefix("group:").is_some_and(|g| path_pattern_matches(g, group)))
        };
        let excluded_device =
            |id: &str| excludes.iter().any(|e| e.strip_prefix("device:").is_some_and(|g| path_pattern_matches(g, id)));
        for d in channels.iter().flat_map(|c| &c.devices) {
            if excluded_device(&d.id) && kind != "tag" {
                continue;
            }
            match kind {
                "device" => {
                    if path_pattern_matches(pattern, &d.id) {
                        self.devices.entry(d.id.clone()).or_default().push(who.to_string());
                    }
                }
                "group" => {
                    for t in &d.tags {
                        let (full, mut hit) = (format!("{}/{}", d.id, t.name), false);
                        // `A.B.T` is in the groups `A` and `A.B`
                        for (i, _) in t.name.match_indices('.') {
                            let group = format!("{}/{}", d.id, &t.name[..i]);
                            hit |= path_pattern_matches(pattern, &group) && !excluded_group(&group);
                        }
                        if hit && !excluded(&full) {
                            self.devices.entry(d.id.clone()).or_default().push(who.to_string());
                            self.tags.entry(format!("{}#{}", d.id, t.name)).or_default().push(who.to_string());
                        }
                    }
                }
                _ => {
                    let mut any = false;
                    for t in &d.tags {
                        let full = format!("{}/{}", d.id, t.name);
                        if path_pattern_matches(pattern, &full) && !excluded(&full) {
                            any = true;
                            self.tags.entry(format!("{}#{}", d.id, t.name)).or_default().push(who.to_string());
                        }
                    }
                    if any || (d.tags.is_empty() && path_pattern_reaches(pattern, &d.id)) {
                        self.devices.entry(d.id.clone()).or_default().push(who.to_string());
                    }
                }
            }
        }
    }

    fn device(&self, id: &str) -> Option<String> {
        self.devices.get(id).map(|u| format!("still used by {}", u.join(", ")))
    }

    fn tag(&self, device: &str, tag: &str) -> Option<String> {
        self.tags.get(&format!("{device}#{tag}")).map(|u| format!("still used by {}", u.join(", ")))
    }

    pub fn is_empty(&self) -> bool {
        self.devices.is_empty() && self.tags.is_empty()
    }
}

fn leaves(v: &Json, out: &mut Vec<String>) {
    match v {
        Json::String(s) => out.push(s.clone()),
        Json::Array(a) => a.iter().for_each(|x| leaves(x, out)),
        Json::Object(o) => o.values().for_each(|x| leaves(x, out)),
        _ => {}
    }
}

/// Everything one side of the merge consists of.
#[derive(Debug, Clone, Copy)]
pub struct Side<'a> {
    pub channels: &'a [Channel],
    pub excluded: &'a [ExcludedDevice],
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MergeOptions<'a> {
    pub prefer: Prefer,
    pub protect: Option<&'a Protect>,
}

fn to_json<T: serde::Serialize>(v: &T) -> Json {
    super::reader::without_nulls(serde_json::to_value(v).unwrap_or(Json::Null))
}

fn obj(v: &Json) -> Map<String, Json> {
    v.as_object().cloned().unwrap_or_default()
}

fn without(v: &Json, key: &str) -> Json {
    let mut m = obj(v);
    m.remove(key);
    Json::Object(m)
}

fn name_of(v: &Json, key: &str) -> String {
    v.get(key).and_then(Json::as_str).unwrap_or_default().to_string()
}

struct Ctx<'a> {
    prefer: Prefer,
    protect: Option<&'a Protect>,
    conflicts: Vec<Conflict>,
}

/// The write grants (`write` of a tag, `writes` of a device) are never merged: yours stay.
fn is_grant(key: &str) -> bool {
    key == "write" || key == "writes"
}

/// Three-way merge of one JSON value. `None` is "absent". Returns the merged value; conflicts go to `cx`.
fn merge_value(
    base: Option<&Json>,
    ours: Option<&Json>,
    theirs: Option<&Json>,
    path: &str,
    cx: &mut Ctx,
) -> Option<Json> {
    if ours == theirs || theirs == base {
        return ours.cloned();
    }
    if ours == base {
        return theirs.cloned();
    }
    if let (Some(Json::Object(o)), Some(Json::Object(t))) = (ours, theirs) {
        let b = base.and_then(Json::as_object).cloned().unwrap_or_default();
        let mut keys: Vec<&String> = o.keys().collect();
        keys.extend(t.keys().filter(|k| !o.contains_key(*k)));
        let mut merged = Map::new();
        for k in keys {
            if is_grant(k) {
                if let Some(v) = o.get(k) {
                    merged.insert(k.clone(), v.clone());
                }
                continue;
            }
            let sub = format!("{path}/{k}");
            if let Some(v) = merge_value(b.get(k), o.get(k), t.get(k), &sub, cx) {
                merged.insert(k.clone(), v);
            }
        }
        return Some(Json::Object(merged));
    }
    let (kept, value) = match cx.prefer {
        Prefer::Yours => ("yours", ours),
        Prefer::Import => ("import", theirs),
    };
    cx.conflicts.push(Conflict {
        kind: "field",
        path: path.to_string(),
        base: base.cloned().unwrap_or(Json::Null),
        ours: ours.cloned().unwrap_or(Json::Null),
        theirs: theirs.cloned().unwrap_or(Json::Null),
        kept,
        note: None,
    });
    value.cloned()
}

fn removed_conflict(path: String, base: Json, ours: Json, note: Option<String>) -> Conflict {
    Conflict { kind: "removed_by_import", path, base, ours, theirs: Json::Null, kept: "yours", note }
}

fn removed_by_you(path: String, base: Json, theirs: Json) -> Conflict {
    Conflict { kind: "removed_by_you", path, base, ours: Json::Null, theirs, kept: "yours", note: None }
}

/// The merged order: ours first (minus what is dropped), then what is new in theirs, in theirs' order.
fn keyed<'a>(items: &'a [Json], key: &str) -> Vec<(String, &'a Json)> {
    items.iter().map(|i| (name_of(i, key), i)).collect()
}

fn find<'a>(v: &'a [(String, &'a Json)], k: &str) -> Option<&'a Json> {
    v.iter().find(|(n, _)| n == k).map(|(_, j)| *j)
}

/// Merge tags of one device (lists of tag objects keyed by `name`).
fn merge_tags(
    device_id: &str,
    base: Option<&[Json]>,
    ours: &[Json],
    theirs: &[Json],
    cx: &mut Ctx,
    sum: &mut MergeSummary,
) -> Vec<Json> {
    let (ko, kt) = (keyed(ours, "name"), keyed(theirs, "name"));
    let kb = base.map(|b| keyed(b, "name"));
    let mut merged: Vec<Json> = Vec::new();
    for (name, o) in &ko {
        let path = format!("{device_id}#{name}");
        let (t, b) = (find(&kt, name), kb.as_ref().and_then(|k| find(k, name)));
        match (t, b) {
            (Some(t), b) => {
                let m = merge_value(b, Some(o), Some(t), &path, cx).unwrap_or_else(|| (*o).clone());
                if m != **o {
                    sum.tags_changed += 1;
                }
                merged.push(m);
            }
            (None, Some(b)) => {
                // the export dropped this tag
                let used = cx.protect.and_then(|p| p.tag(device_id, name));
                if **o == *b && used.is_none() {
                    sum.tags_removed += 1;
                } else {
                    cx.conflicts.push(removed_conflict(path, b.clone(), (*o).clone(), used));
                    merged.push((*o).clone());
                }
            }
            // not in the export and not in the previous import (or there is none): yours, kept
            (None, None) => merged.push((*o).clone()),
        }
    }
    for (name, t) in &kt {
        if find(&ko, name).is_some() {
            continue;
        }
        let b = kb.as_ref().and_then(|k| find(k, name));
        match b {
            // you removed it: stays removed unless the export changed it since
            Some(b) if *b == **t => {}
            Some(b) => cx.conflicts.push(removed_by_you(format!("{device_id}#{name}"), b.clone(), (*t).clone())),
            None => {
                sum.tags_added += 1;
                merged.push((*t).clone());
            }
        }
    }
    merged
}

/// Merge the tag group objects of one device (keyed by `path`), by the rules of the tags (TAG-15, D-483): a
/// description both sides changed is a `field` conflict, a group the export dropped goes unless you changed it, one
/// you removed stays removed unless the export changed it. A group of the export whose name is a tag in the merged
/// device is left out and reported: a name cannot be both.
fn merge_groups(
    device_id: &str,
    base: Option<&[Json]>,
    ours: &[Json],
    theirs: &[Json],
    tags: &[Json],
    cx: &mut Ctx,
) -> Vec<Json> {
    let (ko, kt) = (keyed(ours, "path"), keyed(theirs, "path"));
    let kb = base.map(|b| keyed(b, "path"));
    let at = |path: &str| format!("{device_id}/groups/{path}");
    let mut merged: Vec<Json> = Vec::new();
    for (path, o) in &ko {
        let (t, b) = (find(&kt, path), kb.as_ref().and_then(|k| find(k, path)));
        match (t, b) {
            (Some(t), b) => {
                merged.push(merge_value(b, Some(o), Some(t), &at(path), cx).unwrap_or_else(|| (*o).clone()))
            }
            (None, Some(b)) if **o == *b => {} // the export dropped the group and you had not touched it
            (None, Some(b)) => {
                cx.conflicts.push(removed_conflict(at(path), b.clone(), (*o).clone(), None));
                merged.push((*o).clone());
            }
            (None, None) => merged.push((*o).clone()),
        }
    }
    for (path, t) in &kt {
        if find(&ko, path).is_some() {
            continue;
        }
        match kb.as_ref().and_then(|k| find(k, path)) {
            Some(b) if *b == **t => {}
            Some(b) => cx.conflicts.push(removed_by_you(at(path), b.clone(), (*t).clone())),
            None => merged.push((*t).clone()),
        }
    }
    // a name cannot be both a tag and a tag group: the tag carries data, so the group object gives way, and it is said
    let tag_names: BTreeSet<String> = tags.iter().map(|t| name_of(t, "name")).collect();
    merged.retain(|g| {
        let path = name_of(g, "path");
        let clash =
            std::iter::once(path.as_str()).chain(super::groups::ancestors(&path)).find(|p| tag_names.contains(*p));
        let Some(tag) = clash else { return true };
        let yours = find(&ko, &path).is_some();
        cx.conflicts.push(Conflict {
            kind: "field",
            path: at(&path),
            base: Json::Null,
            ours: if yours { g.clone() } else { Json::Null },
            theirs: if yours { Json::Null } else { g.clone() },
            kept: if yours { "import" } else { "yours" },
            note: Some(format!(
                "{tag:?} is a tag of the merged device, and a name cannot be both a tag and a tag group: the group object is left out"
            )),
        });
        false
    });
    merged
}

/// The device without its lists of keyed objects (`tags`, `groups`), which are merged by key.
fn fields_of(device: &Json) -> Json {
    without(&without(device, "tags"), "groups")
}

fn list_of<'a>(device: &'a Json, key: &str) -> &'a [Json] {
    device.get(key).and_then(Json::as_array).map_or(&[][..], Vec::as_slice)
}

fn excluded_key(e: &ExcludedDevice) -> String {
    format!("{}/{}", e.channel, e.device)
}

/// The excluded list: the export's, merged with the base and yours by `Channel/Device`; an entry whose device is in
/// the project is dropped (the device is imported, or you kept it).
fn merge_excluded(
    base: Option<&[ExcludedDevice]>,
    ours: &[ExcludedDevice],
    theirs: &[ExcludedDevice],
    present: &BTreeSet<String>,
    cx: &mut Ctx,
    sum: &mut MergeSummary,
) -> Vec<ExcludedDevice> {
    fn by_key(v: &[ExcludedDevice]) -> Vec<(String, &ExcludedDevice)> {
        v.iter().map(|e| (excluded_key(e), e)).collect()
    }
    let (ko, kt) = (by_key(ours), by_key(theirs));
    let kb = base.map(by_key);
    let get = |v: &[(String, &ExcludedDevice)], k: &str| v.iter().find(|(n, _)| n == k).map(|(_, e)| (*e).clone());
    let mut keys: Vec<String> = ko.iter().map(|(k, _)| k.clone()).collect();
    keys.extend(kt.iter().map(|(k, _)| k.clone()).filter(|k| !ko.iter().any(|(n, _)| n == k)));
    let mut out = Vec::new();
    for key in keys {
        let (o, t) = (get(&ko, &key), get(&kt, &key));
        let b = kb.as_ref().and_then(|k| get(k, &key));
        let chosen = match (&o, &t, base.is_some()) {
            (Some(o), Some(t), true) => {
                let m = merge_value(
                    b.as_ref().map(to_json).as_ref(),
                    Some(&to_json(o)),
                    Some(&to_json(t)),
                    &format!("excluded:{key}"),
                    cx,
                );
                m.and_then(|m| serde_json::from_value::<ExcludedDevice>(m).ok()).or_else(|| Some(o.clone()))
            }
            // no base: the export's list is the importer's own statement of what it skipped
            (Some(_), Some(t), false) => Some(t.clone()),
            (None, Some(t), _) => match &b {
                Some(b) if b == t => None, // you removed an entry the export still has: stays removed
                _ => Some(t.clone()),
            },
            (Some(o), None, _) => match &b {
                // the export no longer excludes it (it is imported now, or gone): an entry you did not touch goes
                Some(b) if b == o => None,
                _ => Some(o.clone()),
            },
            (None, None, _) => None,
        };
        let Some(e) = chosen else {
            if o.is_some() {
                sum.excluded_removed.push(key);
            }
            continue;
        };
        if present.contains(&key) {
            // the project has this device: it is not excluded
            if o.is_some() {
                sum.excluded_removed.push(key);
            }
            continue;
        }
        if o.is_none() {
            sum.excluded_added.push(key);
        }
        out.push(e);
    }
    out
}

fn address_set(device: &Json) -> BTreeSet<String> {
    device["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t.get("address").and_then(Json::as_str).map(str::to_string))
        .collect()
}

/// Pair a device that went away with one that arrived when they talk to the same host in the same way and read
/// (nearly) the same addresses.
fn find_renames(gone: &[Json], arrived: &[Json]) -> Vec<Rename> {
    let same_target = |a: &Json, b: &Json| {
        ["driver", "host", "port"].iter().all(|k| a.get(*k) == b.get(*k)) && a.get("params") == b.get("params")
    };
    let mut scored: Vec<(usize, usize, usize, usize)> = Vec::new(); // (matching, gone index, arrived index, total)
    for (i, g) in gone.iter().enumerate() {
        for (j, a) in arrived.iter().enumerate() {
            if !same_target(g, a) {
                continue;
            }
            let (sg, sa) = (address_set(g), address_set(a));
            let matching = sg.intersection(&sa).count();
            let total = sg.union(&sa).count();
            // at least four fifths of the addresses are the same (two devices with no tags at all: the target alone)
            if (total == 0 || matching * 5 >= total * 4) && g.get("id") != a.get("id") {
                scored.push((matching, i, j, total));
            }
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let (mut used_g, mut used_a) = (BTreeSet::new(), BTreeSet::new());
    let mut out = Vec::new();
    for (matching, i, j, _) in scored {
        if used_g.contains(&i) || used_a.contains(&j) {
            continue;
        }
        used_g.insert(i);
        used_a.insert(j);
        out.push(Rename {
            from: name_of(&gone[i], "id"),
            to: name_of(&arrived[j], "id"),
            tags_matching: matching,
            tags_from: address_set(&gone[i]).len(),
            tags_to: address_set(&arrived[j]).len(),
        });
    }
    out.sort_by(|a, b| a.from.cmp(&b.from));
    out
}

/// `Channel/Device` -> the write grants it holds (the `writes` of the device, the `write` of each tag).
fn grants_of(channels: &[Json]) -> BTreeMap<String, Json> {
    let mut out = BTreeMap::new();
    for c in channels {
        for d in c["devices"].as_array().into_iter().flatten() {
            let id = name_of(d, "id");
            if let Some(w) = d.get("writes") {
                out.insert(id.clone(), w.clone());
            }
            for t in d["tags"].as_array().into_iter().flatten() {
                if let Some(w) = t.get("write") {
                    out.insert(format!("{id}#{}", name_of(t, "name")), w.clone());
                }
            }
        }
    }
    out
}

/// The merged channels as models. One that cannot be read back is **not dropped**: it is an error, and the project's
/// own channel of that name (if it has one) stays, so a caller that ignores the errors still loses nothing.
fn read_back(merged: Vec<Json>, ours: &[Channel]) -> (Vec<Channel>, Vec<String>) {
    let (mut channels, mut errors) = (Vec::new(), Vec::new());
    for c in merged {
        let name = name_of(&c, "name");
        match serde_json::from_value::<Channel>(c) {
            Ok(c) => channels.push(c),
            Err(e) => {
                errors.push(format!("channel {name:?}: the merged channel is not valid: {e}"));
                if let Some(o) = ours.iter().find(|o| o.name == name) {
                    channels.push(o.clone());
                }
            }
        }
    }
    (channels, errors)
}

/// Three-way merge of the new import into the project: see the module documentation.
pub fn merge_import_with(base: Option<Side>, ours: Side, theirs: Side, opts: &MergeOptions) -> Merged {
    let first_import = base.is_none();
    let (b_json, o_json, t_json): (Vec<Json>, Vec<Json>, Vec<Json>) = (
        base.map_or(&[][..], |b| b.channels).iter().map(to_json).collect(),
        ours.channels.iter().map(to_json).collect(),
        theirs.channels.iter().map(to_json).collect(),
    );
    let (kb, ko, kt) = (keyed(&b_json, "name"), keyed(&o_json, "name"), keyed(&t_json, "name"));
    let mut cx = Ctx { prefer: opts.prefer, protect: opts.protect, conflicts: Vec::new() };
    let mut sum = MergeSummary::default();
    let mut notes = Vec::new();
    let mut out_channels: Vec<Json> = Vec::new();
    // the devices that went away and the ones that arrived, for the rename hints
    let mut gone: Vec<Json> = Vec::new();

    let devices = |c: &Json| -> Vec<Json> { c["devices"].as_array().cloned().unwrap_or_default() };
    let merge_channel = |name: &str,
                         o: Option<&Json>,
                         t: Option<&Json>,
                         b: Option<&Json>,
                         cx: &mut Ctx,
                         sum: &mut MergeSummary,
                         gone: &mut Vec<Json>|
     -> Option<Json> {
        // channel fields except the devices
        let fields = match (o, t) {
            (Some(o), Some(t)) if !first_import => merge_value(
                b.map(|b| without(b, "devices")).as_ref(),
                Some(&without(o, "devices")),
                Some(&without(t, "devices")),
                name,
                cx,
            ),
            (Some(o), _) => Some(without(o, "devices")),
            (None, Some(t)) => Some(without(t, "devices")),
            (None, None) => None,
        }?;
        let (od, td, bd) = (o.map(devices).unwrap_or_default(), t.map(devices).unwrap_or_default(), b.map(devices));
        let (ko, kt) = (keyed(&od, "id"), keyed(&td, "id"));
        let kb = bd.as_ref().map(|d| keyed(d, "id"));
        let mut devs: Vec<Json> = Vec::new();
        for (id, od) in &ko {
            let (td, bd) = (find(&kt, id), kb.as_ref().and_then(|k| find(k, id)));
            match (td, bd) {
                (Some(_), _) if first_import => {
                    sum.devices_kept_yours.push(id.clone());
                    devs.push((*od).clone());
                }
                (Some(td), bd) => {
                    let mut merged =
                        merge_value(bd.map(fields_of).as_ref(), Some(&fields_of(od)), Some(&fields_of(td)), id, cx)
                            .unwrap_or_else(|| fields_of(od));
                    let tags = merge_tags(
                        id,
                        bd.map(|b| b["tags"].as_array().map_or(&[][..], Vec::as_slice)),
                        od["tags"].as_array().map_or(&[][..], Vec::as_slice),
                        td["tags"].as_array().map_or(&[][..], Vec::as_slice),
                        cx,
                        sum,
                    );
                    let groups = merge_groups(
                        id,
                        bd.map(|b| list_of(b, "groups")),
                        list_of(od, "groups"),
                        list_of(td, "groups"),
                        &tags,
                        cx,
                    );
                    merged["tags"] = Json::Array(tags);
                    if !groups.is_empty() {
                        merged["groups"] = Json::Array(groups);
                    }
                    if merged != **od {
                        sum.devices_changed.push(id.clone());
                    }
                    devs.push(merged);
                }
                (None, Some(bd)) => {
                    let used = cx.protect.and_then(|p| p.device(id));
                    if **od == *bd && used.is_none() {
                        sum.devices_removed.push(id.clone());
                        gone.push((*od).clone());
                    } else {
                        cx.conflicts.push(removed_conflict(id.clone(), without(bd, "tags"), without(od, "tags"), used));
                        gone.push((*od).clone());
                        devs.push((*od).clone());
                    }
                }
                (None, None) => {
                    sum.devices_kept_yours.push(id.clone());
                    devs.push((*od).clone());
                }
            }
        }
        for (id, td) in &kt {
            if find(&ko, id).is_some() {
                continue;
            }
            match kb.as_ref().and_then(|k| find(k, id)) {
                Some(bd) if *bd == **td => {}
                Some(bd) => cx.conflicts.push(removed_by_you(id.clone(), without(bd, "tags"), without(td, "tags"))),
                None => {
                    sum.devices_added.push(id.clone());
                    sum.tags_added += td["tags"].as_array().map_or(0, Vec::len);
                    devs.push((*td).clone());
                }
            }
        }
        let mut ch = fields;
        ch["devices"] = Json::Array(devs);
        Some(ch)
    };

    for (name, o) in &ko {
        let (t, b) = (find(&kt, name), find(&kb, name));
        match (t, b) {
            (Some(t), b) => {
                if let Some(c) = merge_channel(name, Some(o), Some(t), b, &mut cx, &mut sum, &mut gone) {
                    out_channels.push(c);
                }
            }
            (None, Some(b)) => {
                // the export dropped the channel: only one nobody touched (and nothing uses) goes
                let used: Vec<String> = devices(o)
                    .iter()
                    .filter_map(|d| {
                        cx.protect
                            .and_then(|p| p.device(&name_of(d, "id")))
                            .map(|u| format!("{}: {u}", name_of(d, "id")))
                    })
                    .collect();
                if **o == *b && used.is_empty() {
                    sum.channels_removed.push(name.clone());
                    sum.devices_removed.extend(devices(o).iter().map(|d| name_of(d, "id")));
                    gone.extend(devices(o));
                } else {
                    let note = (!used.is_empty()).then(|| used.join("; "));
                    cx.conflicts.push(removed_conflict(
                        name.clone(),
                        without(b, "devices"),
                        without(o, "devices"),
                        note,
                    ));
                    gone.extend(devices(o));
                    out_channels.push((*o).clone());
                }
            }
            (None, None) => {
                if let Some(c) = merge_channel(name, Some(o), None, None, &mut cx, &mut sum, &mut gone) {
                    out_channels.push(c);
                }
            }
        }
    }
    for (name, t) in &kt {
        if find(&ko, name).is_some() {
            continue;
        }
        match find(&kb, name) {
            Some(b) if devices(b) == devices(t) && without(b, "devices") == without(t, "devices") => {} // you removed it
            Some(b) => cx.conflicts.push(removed_by_you(name.clone(), without(b, "devices"), without(t, "devices"))),
            None => {
                sum.channels_added.push(name.clone());
                let c = merge_channel(name, None, Some(t), None, &mut cx, &mut sum, &mut gone);
                if let Some(c) = c {
                    out_channels.push(c);
                }
            }
        }
    }
    if first_import && !sum.devices_kept_yours.is_empty() {
        let missing: usize = sum
            .devices_kept_yours
            .iter()
            .map(|id| {
                let dev = |chs: &[Json]| -> Option<Json> {
                    chs.iter()
                        .flat_map(|c| c["devices"].as_array().cloned().unwrap_or_default())
                        .find(|d| name_of(d, "id") == *id)
                };
                let (o, t) = (dev(&o_json), dev(&t_json));
                match (o, t) {
                    (Some(o), Some(t)) => {
                        let have = |d: &Json| -> BTreeSet<String> {
                            d["tags"].as_array().into_iter().flatten().map(|x| name_of(x, "name")).collect()
                        };
                        have(&t).difference(&have(&o)).count()
                    }
                    _ => 0,
                }
            })
            .sum();
        notes.push(format!(
            "no previous import to compare with: {} device(s) already in the project were kept as they are, {} device(s) are new{}",
            sum.devices_kept_yours.len(),
            sum.devices_added.len(),
            if missing > 0 { format!("; {missing} tag(s) of those devices that the export has and the project lacks were not added") } else { String::new() }
        ));
    }

    // the grants are yours, whatever happened above: nothing of an import may add, change or drop one
    let mut errors = Vec::new();
    let before = grants_of(&o_json);
    let after = grants_of(&out_channels);
    for (k, v) in &after {
        if before.get(k) != Some(v) {
            errors.push(format!("the merge would add or change the write grant of {k}: an import never does that"));
        }
    }
    let after_ids: BTreeSet<String> = out_channels
        .iter()
        .flat_map(|c| c["devices"].as_array().cloned().unwrap_or_default())
        .map(|d| name_of(&d, "id"))
        .collect();
    for k in before.keys() {
        let device = k.split('#').next().unwrap_or("");
        if after_ids.contains(device) && !after.contains_key(k) {
            errors.push(format!("the merge would drop the write grant of {k}: an import never does that"));
        }
    }

    // a channel that cannot be read back is an error, and yours stays (nothing is dropped silently)
    let (channels, unreadable) = read_back(out_channels, ours.channels);
    errors.extend(unreadable);

    let present: BTreeSet<String> = channels.iter().flat_map(|c| c.devices.iter().map(|d| d.id.clone())).collect();
    let excluded =
        merge_excluded(base.map(|b| b.excluded), ours.excluded, theirs.excluded, &present, &mut cx, &mut sum);

    // renames: a device that went away (removed, or kept because you edited it) and a new one with the same target
    let arrived: Vec<Json> = channels
        .iter()
        .flat_map(|c| c.devices.iter())
        .filter(|d| sum.devices_added.contains(&d.id))
        .map(to_json)
        .collect();
    let renames = find_renames(&gone, &arrived);

    Merged { channels, excluded, conflicts: cx.conflicts, summary: sum, notes, renames, errors }
}

/// [`merge_import_with`] on channels alone: the export's excluded list is taken as it is (minus the devices that are
/// in the project), nothing is protected, your value wins a field conflict.
pub fn merge_import(
    base: Option<&[Channel]>,
    ours: &[Channel],
    theirs: &[Channel],
    theirs_excluded: &[ExcludedDevice],
) -> Merged {
    let none: &[ExcludedDevice] = &[];
    merge_import_with(
        base.map(|channels| Side { channels, excluded: none }),
        Side { channels: ours, excluded: none },
        Side { channels: theirs, excluded: theirs_excluded },
        &MergeOptions::default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_merged_channel_that_cannot_be_read_back_is_an_error_and_yours_stays() {
        let ours: Vec<Channel> = serde_json::from_value(json!([{"name": "A", "devices": []}])).unwrap();
        let bad = json!({"name": "A", "devices": "not a list"});
        let new_bad = json!({"name": "B", "devices": 7});
        let good = json!({"name": "C", "devices": []});
        let (channels, errors) = read_back(vec![bad, new_bad, good], &ours);
        assert_eq!(
            channels.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["A", "C"],
            "yours stays, the new bad one is not made up"
        );
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors[0].contains("\"A\"") && errors[1].contains("\"B\""));
    }
}
