//! Configuration writes (G7, slices 2 to 4): channels, devices and tags. One change = read `devices.json` under a lock,
//! check `If-Match`, apply the change, validate the result by loading it as the engine would,
//! write the files atomically (`.bak` kept), then record it in the audit log. A change that
//! fails at any step leaves the files as they were. The map, the overrides and
//! imports are later slices; a channel rename and a channel whose devices have map or override
//! entries are refused (409) until the YAML editing exists.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Map, Value as Json};

use super::audit::{Actor, AuditLog, Change};
use super::device_limits;
use super::loader::{from_json, is_v2, PROJECT_FILE};
use super::models::DevicesFile;
use super::writer::{check_if_match, write_files, WriteError};
use super::{config_revision, reader::without_nulls};

/// Why a change was refused or failed, in the shape the API answers with.
#[derive(Debug)]
pub struct WriteFailure {
    pub status: u16,
    pub message: String,
    /// pydantic-style `{"loc": [...], "msg", "type"}` entries (422).
    pub errors: Vec<Json>,
}

impl WriteFailure {
    pub(super) fn new(status: u16, message: impl Into<String>) -> Self {
        Self { status, message: message.into(), errors: Vec::new() }
    }

    pub(super) fn invalid(message: impl Into<String>, loc: &[&str]) -> Self {
        let message = message.into();
        let errors = vec![json!({"loc": loc, "msg": message, "type": "value_error"})];
        Self { status: 422, message, errors }
    }
}

impl From<WriteError> for WriteFailure {
    fn from(e: WriteError) -> Self {
        Self::new(e.status(), e.message())
    }
}

/// What a change did: the body of the write answer.
#[derive(Debug)]
pub struct Outcome {
    pub action: String,
    pub target: String,
    pub revision: String,
    pub files: Vec<String>,
    pub changes: Vec<Json>,
    pub warnings: Vec<String>,
    pub data: Json,
    /// YAML files whose comments could not be kept (the old text is in `<name>.bak`).
    pub comments_lost: Vec<String>,
    /// What a rename of a tag rewrote elsewhere in the project (D-512): `{kind, id, field, from, to}` each. Empty
    /// (and left out of the answer) for every other change.
    pub references_updated: Vec<Json>,
}

impl Outcome {
    pub fn body(&self) -> Json {
        let mut o = json!({"ok": true, "action": self.action, "target": self.target, "revision": self.revision,
            "files": self.files, "changes": self.changes, "truncated": 0, "warnings": self.warnings});
        if !self.data.is_null() {
            o["data"] = self.data.clone();
        }
        if !self.comments_lost.is_empty() {
            o["comments_lost"] = json!(self.comments_lost);
        }
        if !self.references_updated.is_empty() {
            o["references_updated"] = json!(self.references_updated);
        }
        o
    }
}

/// What `tags:generate` does with a tag the device already has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnDuplicate {
    /// Refuse the whole change (409), nothing is written.
    Fail,
    /// Keep the existing tag, leave the new one out.
    Skip,
    /// Put the new tag in the old one's place.
    Replace,
}

impl OnDuplicate {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "fail" => Some(Self::Fail),
            "skip" => Some(Self::Skip),
            "replace" => Some(Self::Replace),
            _ => None,
        }
    }
}

/// One proposed tag and what generating it would do.
#[derive(Debug, Clone)]
pub struct GeneratedRow {
    pub tag: Json,
    /// `new`, `replace` (an existing tag of this name would be replaced), `duplicate` (the device has the name
    /// and it is kept, or refused with `on_duplicate: fail`) or `invalid` (the driver cannot plan it).
    pub status: &'static str,
    pub reason: Option<String>,
}

/// The classification of a batch of proposed tags against a device (the dry run of `tags:generate`).
#[derive(Debug)]
pub struct GeneratePreview {
    pub rows: Vec<GeneratedRow>,
    pub revision: String,
}

pub struct ConfigWriter {
    pub(super) dir: PathBuf,
    pub(super) lock: Mutex<()>,
    tag_check: Option<TagCheck>,
    device_check: Option<DeviceCheck>,
}

/// Asks the engine's driver to plan one device (given as JSON): `(tag name, reason)` for each tag it
/// cannot read (an address the driver does not parse, a dtype it cannot serve).
pub type TagCheck = std::sync::Arc<dyn Fn(&Json) -> Vec<(String, String)> + Send + Sync>;

/// Asks the engine's driver whether it accepts a device (given as JSON) at all: `Some(reason)` for parameters it
/// refuses. `None` also for a driver this build does not have.
pub type DeviceCheck = std::sync::Arc<dyn Fn(&Json) -> Option<String> + Send + Sync>;

/// `devices.json` text as the Python engine writes it: indent 2, one tag per line.
pub fn devices_json_text(doc: &Json) -> String {
    devices_json_text_owned(doc.clone())
}

/// [`devices_json_text`] of a document the caller no longer needs (no copy of it is made).
pub fn devices_json_text_owned(mut doc: Json) -> String {
    let mut lines: Vec<String> = Vec::new();
    // a random marker: a string of the document that only looks like one is kept as it is (below), and one that is equal to a
    // marker cannot be guessed. (Its length used to be the document's text length, which serialized the whole project once more.)
    let nonce = {
        use std::hash::BuildHasher;
        format!("@@{:x}", std::collections::hash_map::RandomState::new().hash_one(0x5bd1_e995_u64))
    };
    if let Some(channels) = doc.get_mut("channels").and_then(Json::as_array_mut) {
        for ch in channels {
            for dev in ch.get_mut("devices").and_then(Json::as_array_mut).into_iter().flatten() {
                if let Some(tags) = dev.get_mut("tags").and_then(Json::as_array_mut) {
                    for tag in tags.iter_mut() {
                        lines.push(tag.to_string());
                        *tag = Json::String(format!("{nonce}:{}@@", lines.len() - 1));
                    }
                }
            }
        }
    }
    let pretty = serde_json::to_string_pretty(&doc).unwrap_or_default();
    // One pass over the text, putting each tag line where its placeholder stands. (A `replacen` per tag copied the
    // whole text once per tag: 22,000 tags of a plant made every write take 14 to 28 s.)
    let marker = format!("\"{nonce}:");
    let mut text = String::with_capacity(pretty.len() + lines.iter().map(String::len).sum::<usize>() + 1);
    let mut rest = pretty.as_str();
    while let Some(pos) = rest.find(&marker) {
        let after = &rest[pos + marker.len()..];
        let line = after
            .find("@@\"")
            .and_then(|end| after[..end].parse::<usize>().ok().map(|i| (i, end)))
            .and_then(|(i, end)| lines.get(i).map(|l| (l, end)));
        match line {
            Some((l, end)) => {
                text.push_str(&rest[..pos]);
                text.push_str(l);
                rest = &after[end + 3..];
            }
            None => {
                // not one of ours (a string of the document that happens to start like the marker): keep it
                text.push_str(&rest[..pos + marker.len()]);
                rest = after;
            }
        }
    }
    text.push_str(rest);
    text.push('\n');
    text
}

/// Does this YAML text have a comment (a `#` that starts a line or follows a space, outside quotes)?
pub(super) fn yaml_has_comments(text: &str) -> bool {
    text.lines().any(|line| {
        let (mut quote, mut prev) = (None::<char>, ' ');
        for c in line.chars() {
            match (quote, c) {
                (None, '\'' | '"') => quote = Some(c),
                (Some(q), c) if c == q => quote = None,
                (None, '#') if prev == ' ' || prev == '\t' => return true,
                _ => {}
            }
            prev = c;
        }
        false
    })
}

/// Every write grant of a devices document: `device id` → its `writes` block, `device id#tag` → its `write` block,
/// plus the names of all devices and tags (to tell a deleted thing from one that lost its grant).
type Grants = (std::collections::BTreeMap<String, Json>, std::collections::BTreeSet<String>);

fn grants_of(doc: &Json) -> Grants {
    let (mut grants, mut names) = (std::collections::BTreeMap::new(), std::collections::BTreeSet::new());
    for dev in
        doc["channels"].as_array().into_iter().flatten().flat_map(|c| c["devices"].as_array().into_iter().flatten())
    {
        let id = dev["id"].as_str().unwrap_or_default().to_string();
        names.insert(id.clone());
        if !dev["writes"].is_null() {
            grants.insert(id.clone(), dev["writes"].clone());
        }
        for tag in dev["tags"].as_array().into_iter().flatten() {
            let key = format!("{id}#{}", tag["name"].as_str().unwrap_or_default());
            names.insert(key.clone());
            if !tag["write"].is_null() {
                grants.insert(key, tag["write"].clone());
            }
        }
    }
    (grants, names)
}

/// RFC 0002 §14.2: no route of the API adds, changes or drops a write grant (`writes` of a device, `write` of a tag):
/// they are set in `project.json` on the node. Deleting a device, tag or channel takes its grants with it.
pub(super) fn check_grants_unchanged(old: &Json, new: &Json) -> Result<(), WriteFailure> {
    check_grants_kept(&grants_of(old), new)
}

/// [`check_grants_unchanged`] with the old document's grants taken beforehand (the old document need not be kept).
fn check_grants_kept(old: &Grants, new: &Json) -> Result<(), WriteFailure> {
    let (old_g, (new_g, new_names)) = (&old.0, grants_of(new));
    for (key, grant) in &new_g {
        if old_g.get(key) != Some(grant) {
            return Err(WriteFailure::invalid(
                format!(
                    "{key}: write grants cannot be added or changed through the API; set them in project.json on the node"
                ),
                &["body"],
            ));
        }
    }
    for key in old_g.keys() {
        if !new_g.contains_key(key) && new_names.contains(key) {
            return Err(WriteFailure::invalid(
                format!("{key}: write grants cannot be removed through the API; set them in project.json on the node"),
                &["body"],
            ));
        }
    }
    Ok(())
}

/// The devices document [`ConfigWriter::read_devices`] gives: the project's channels and its exclusions.
fn devices_doc(channels: Option<Json>, rest: &Json) -> Json {
    // built by hand: `json!` copies a `Value` it is given (`to_value(&v)`), all 200,000 tags of a big project
    let mut doc = Map::new();
    doc.insert("version".into(), Json::from(1));
    doc.insert("channels".into(), channels.unwrap_or_else(|| Json::Array(Vec::new())));
    doc.insert("excluded".into(), rest.get("excluded").cloned().unwrap_or_else(|| Json::Array(Vec::new())));
    Json::Object(doc)
}

/// The project as a write last read or wrote it (D-664), with the exact bytes of its file: a write reads the file
/// (a few milliseconds) and parses it only when the bytes differ. Kept [`parsed::KEEP`] after its last use, so the
/// parsed project (about 100 MB at 200,000 tags) is held through an editing session only.
mod parsed {
    use super::Json;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    pub const KEEP: Duration = Duration::from_secs(60);

    struct Kept {
        dir: PathBuf,
        raw: Vec<u8>,
        devices: Json,
        rest: Json,
        used: Instant,
    }

    static KEPT: Mutex<Option<Kept>> = Mutex::new(None);
    static SWEEPER: Mutex<bool> = Mutex::new(false);

    fn kept() -> std::sync::MutexGuard<'static, Option<Kept>> {
        KEPT.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The devices document and the rest of the project, when `raw` is the file they were taken from.
    pub fn get(dir: &Path, raw: &[u8]) -> Option<(Json, Json)> {
        let mut k = kept();
        let hit = k.as_mut().filter(|k| k.dir == dir && k.raw == raw)?;
        hit.used = Instant::now();
        Some((hit.devices.clone(), hit.rest.clone()))
    }

    pub fn put(dir: &Path, raw: Vec<u8>, devices: Json, rest: Json) {
        let old = kept().replace(Kept { dir: dir.to_path_buf(), raw, devices, rest, used: Instant::now() });
        // freeing a project of 200,000 tags takes a tenth of a second: not on the writer's way
        if let Some(old) = old {
            // (when no thread can be made, the refused closure frees it here)
            let _ = std::thread::Builder::new().name("opencap-write-cache".into()).spawn(move || drop(old));
        }
        sweep_later();
    }

    /// One thread drops the kept project once it has not been used for [`KEEP`].
    fn sweep_later() {
        let mut running = SWEEPER.lock().unwrap_or_else(|p| p.into_inner());
        if *running {
            return;
        }
        *running = true;
        let spawned = std::thread::Builder::new().name("opencap-write-cache".into()).spawn(|| loop {
            std::thread::sleep(KEEP / 4);
            let mut k = kept();
            if k.as_ref().is_none_or(|k| k.used.elapsed() >= KEEP) {
                let old = k.take();
                *SWEEPER.lock().unwrap_or_else(|p| p.into_inner()) = false;
                drop(k);
                drop(old);
                return;
            }
        });
        if spawned.is_err() {
            *running = false;
        }
    }
}

impl ConfigWriter {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), lock: Mutex::new(()), tag_check: None, device_check: None }
    }

    /// Tag writes then run the device's driver planner on the tags they touch (422 with its reason).
    pub fn with_tag_check(mut self, check: TagCheck) -> Self {
        self.tag_check = Some(check);
        self
    }

    /// Device writes then refuse a device whose driver does not accept it (422, field `params`).
    pub fn with_device_check(mut self, check: DeviceCheck) -> Self {
        self.device_check = Some(check);
        self
    }

    /// The settings of a device a write makes or changes (`old` = `None`: a new device) must be ones a device can run
    /// with, and its driver must accept it. `at` is where the device is in the request body. Every fault is reported.
    fn check_device(&self, new: &Json, old: Option<&Json>, channel: &str, at: &[String]) -> Result<(), WriteFailure> {
        let mut faults: Vec<(&str, String)> = device_limits::setting_faults(new, old);
        if old.is_none() {
            if let Some(why) = new["name"].as_str().and_then(device_limits::name_fault) {
                faults.insert(0, ("name", why));
            }
        }
        let driver_input_changed =
            old.is_none_or(|o| ["driver", "params", "host", "port"].iter().any(|k| o.get(k) != new.get(k)));
        if faults.is_empty() && driver_input_changed {
            if let Some(check) = &self.device_check {
                let mut dev = new.clone();
                if let Some(o) = dev.as_object_mut() {
                    o.entry("channel").or_insert_with(|| json!(channel));
                    o.entry("tags").or_insert_with(|| json!([]));
                }
                if let Some(why) = check(&dev) {
                    faults.push(("params", why));
                }
            }
        }
        let old_tags = old.and_then(|o| o["tags"].as_array());
        let mut tag_faults: Vec<(String, String)> = Vec::new();
        for tag in new["tags"].as_array().into_iter().flatten() {
            if old_tags.is_some_and(|t| t.contains(tag)) {
                continue;
            }
            if let Some(why) = device_limits::tag_scan_fault(tag) {
                tag_faults.push((tag["name"].as_str().unwrap_or_default().to_string(), why));
            }
        }
        if faults.is_empty() && tag_faults.is_empty() {
            return Ok(());
        }
        let loc =
            |tail: &[&str]| -> Vec<String> { at.iter().cloned().chain(tail.iter().map(|s| s.to_string())).collect() };
        let mut errors: Vec<Json> =
            faults.iter().map(|(f, m)| json!({"loc": loc(&[f]), "msg": m, "type": "value_error"})).collect();
        errors
            .extend(tag_faults.iter().map(|(n, m)| json!({"loc": loc(&["tags", n]), "msg": m, "type": "value_error"})));
        let message = errors.iter().filter_map(|e| e["msg"].as_str()).collect::<Vec<_>>().join("; ");
        Err(WriteFailure { status: 422, message, errors })
    }

    /// `names` of `dev` (a device object of the new document) must plan without `bad_config`.
    fn check_tags(&self, dev: &Json, channel: &str, names: &[String]) -> Result<(), WriteFailure> {
        let Some(check) = &self.tag_check else { return Ok(()) };
        let mut dev = dev.clone();
        if let Some(o) = dev.as_object_mut() {
            o.entry("channel").or_insert_with(|| json!(channel));
        }
        for (name, reason) in check(&dev) {
            if names.contains(&name) {
                return Err(WriteFailure::invalid(format!("tag {name:?}: {reason}"), &["tags", &name]));
            }
        }
        Ok(())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The file the devices document lives in: the project.
    pub(super) fn devices_file(&self) -> &'static str {
        PROJECT_FILE
    }

    /// 409 unless the directory holds a project: an edit has nothing to change otherwise.
    pub(super) fn require_project(&self) -> Result<(), WriteFailure> {
        if is_v2(&self.dir) {
            return Ok(());
        }
        Err(WriteFailure::new(
            409,
            format!(
                "there is no project here ({PROJECT_FILE} is missing): `opencap-engine init --config <dir>` creates one"
            ),
        ))
    }

    /// The text of `project.json` with `dumped` (a validated devices document) in it: the project keeps its other
    /// sections (streams, alarms, ...) and takes the new `channels` and `excluded`.
    /// `project` (the file as read) with the channels and exclusions of `dumped` put in, as text.
    /// The project's text with `dumped` as its devices, and the rest of the project as written (without its channels).
    fn render_devices_keep(&self, mut project: Json, dumped: &Json) -> Result<(String, Json), WriteFailure> {
        if !project.is_object() {
            return Err(WriteFailure::new(409, format!("{PROJECT_FILE} is not an object; fix it by hand first")));
        }
        let excluded = dumped["excluded"].as_array().is_some_and(|e| !e.is_empty());
        let mut rest = project.clone();
        if let Some(o) = rest.as_object_mut() {
            if excluded || o.contains_key("excluded") {
                o.insert("excluded".into(), dumped["excluded"].clone());
            }
        }
        if let Some(o) = project.as_object_mut() {
            o.insert("channels".into(), dumped["channels"].clone());
            if excluded || o.contains_key("excluded") {
                o.insert("excluded".into(), dumped["excluded"].clone());
            }
        }
        Ok((devices_json_text_owned(project), rest))
    }

    /// The devices document of the project: its channels (and the devices the import left out).
    pub(super) fn read_devices(&self) -> Result<Json, WriteFailure> {
        self.read_devices_and_rest().map(|(devices, _)| devices)
    }

    /// The channels and exclusions as [`Self::read_devices`] gives them, and the rest of `project.json` (to render the
    /// changed file from), from one read of the file.
    fn read_devices_and_rest(&self) -> Result<(Json, Json), WriteFailure> {
        self.read_devices_rest_raw().map(|(devices, rest, _)| (devices, rest))
    }

    /// [`Self::read_devices_and_rest`] and the bytes of the file they come from.
    fn read_devices_rest_raw(&self) -> Result<(Json, Json, Vec<u8>), WriteFailure> {
        self.require_project()?;
        let raw = fs::read(self.dir.join(PROJECT_FILE))
            .map_err(|e| WriteFailure::new(503, format!("cannot read {PROJECT_FILE}: {e}")))?;
        if let Some((devices, rest)) = parsed::get(&self.dir, &raw) {
            return Ok((devices, rest, raw));
        }
        let text = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&raw);
        let mut project: Json = serde_json::from_slice(text)
            .map_err(|e| WriteFailure::new(409, format!("{PROJECT_FILE} is invalid; fix it by hand first: {e}")))?;
        let channels = project.as_object_mut().and_then(|o| o.remove("channels"));
        let devices = devices_doc(channels, &project);
        parsed::put(&self.dir, raw.clone(), devices.clone(), project.clone());
        Ok((devices, project, raw))
    }

    /// The new document, validated twice: as the model (names, fields) and by loading the whole
    /// directory with it in place of the old one, as the engine would at start-up.
    /// Returns the model as dumped, the load's warnings and the text that was loaded: the file to write (D-659: rendered
    /// once, from `rest`, the rest of `project.json` as read for this write).
    fn validate(&self, doc: Json, rest: Json) -> Result<(Json, Vec<String>, String, Json), WriteFailure> {
        let file = self.devices_file();
        let model: DevicesFile = from_json(doc).map_err(|e| WriteFailure::invalid(e, &[file]))?;
        let dumped = without_nulls(serde_json::to_value(&model).map_err(|e| WriteFailure::new(500, e.to_string()))?);
        let (text, rest) = self.render_devices_keep(rest, &dumped)?;
        let warnings = self.probe_channels(model.channels, &rest)?;
        Ok((dumped, warnings, text, rest))
    }

    /// [`Self::probe`] of the project made of `rest` and `channels`, from the model instead of the text (D-664): the
    /// same checks and the same messages, without writing the project to a scratch folder and parsing it again.
    fn probe_channels(&self, channels: Vec<super::models::Channel>, rest: &Json) -> Result<Vec<String>, WriteFailure> {
        let shown = Path::new(".").join(PROJECT_FILE);
        let mut data = rest.clone();
        if let Some(o) = data.as_object_mut() {
            o.insert("channels".into(), json!([]));
        }
        let here = self.dir.display().to_string();
        super::loader::load_v2_with(&self.dir, || super::loader::project_from_json(&shown, data, Some(channels)))
            .map(|l| l.warnings)
            .map_err(|e| super::stream_edit::failure_in("channels", e.to_string().replace(&here, "."), ""))
    }

    /// Load the directory as the engine would, with `texts` in place of those files; returns the load's warnings.
    #[cfg(test)]
    pub(super) fn probe(&self, texts: &[(&str, &str)]) -> Result<Vec<String>, WriteFailure> {
        let text = match texts.iter().find(|(n, _)| *n == PROJECT_FILE) {
            Some((_, t)) => (*t).to_string(),
            None => fs::read_to_string(self.dir.join(PROJECT_FILE))
                .map_err(|e| WriteFailure::new(503, format!("cannot read {PROJECT_FILE}: {e}")))?,
        };
        self.probe_project("channels", &text, "")
    }

    fn run(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        action: &str,
        target: &str,
        if_match: Option<&str>,
        apply: impl FnOnce(&mut Json) -> Result<(Json, Json, Json), WriteFailure>,
    ) -> Result<Outcome, WriteFailure> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let current = config_revision(&self.dir);
        check_if_match(if_match, &current)?;
        self.require_project()?;
        // one read of the file: its parse (or the project kept from the last write, D-664) and its bytes
        let (mut doc, rest, old_raw) = self.read_devices_rest_raw()?;
        let old_grants = grants_of(&doc);
        let (before, after, data) = apply(&mut doc)?;
        check_grants_kept(&old_grants, &doc)?;
        let (dumped, warnings, new_text, rest) = self.validate(doc, rest)?;
        let file = self.devices_file();
        if old_raw == new_text.as_bytes() {
            return Ok(Outcome {
                action: action.into(),
                target: target.into(),
                revision: current,
                files: Vec::new(),
                changes: Vec::new(),
                warnings,
                data,
                comments_lost: Vec::new(),
                references_updated: Vec::new(),
            });
        }
        write_files(&self.dir, &[(file, &new_text)])?;
        // the file just written, as the next write would parse it (D-664)
        let channels = match dumped {
            Json::Object(mut o) => o.remove("channels"),
            _ => None,
        };
        let devices = devices_doc(channels, &rest);
        parsed::put(&self.dir, new_text.as_bytes().to_vec(), devices, rest);
        let revision = config_revision(&self.dir);
        let changes = vec![json!({"path": "", "old": before, "new": after})];
        let files = vec![file.to_string()];
        let entry = Change {
            action: action.into(),
            target: target.into(),
            revision: Some(revision.clone()),
            files: Some(files.clone()),
            changes: Some(changes.clone()),
            detail: None,
        };
        if let Err(e) = audit.record(actor, &entry) {
            // an unaudited change is not made: put the old file back
            let _ = write_files(&self.dir, &[(file, &String::from_utf8_lossy(&old_raw))]);
            return Err(WriteFailure::new(
                503,
                format!("the audit log cannot be written, so the change was not made: {e}"),
            ));
        }
        Ok(Outcome {
            action: action.into(),
            target: target.into(),
            revision,
            files,
            changes,
            warnings,
            data,
            comments_lost: Vec::new(),
            references_updated: Vec::new(),
        })
    }

    fn channel_name(doc: &Json, ci: usize) -> String {
        doc["channels"][ci]["name"].as_str().unwrap_or_default().to_string()
    }

    fn channels(doc: &mut Json) -> &mut Vec<Json> {
        if !doc["channels"].is_array() {
            doc["channels"] = json!([]);
        }
        doc["channels"].as_array_mut().expect("channels is an array")
    }

    fn name_of(body: &Map<String, Json>) -> Result<String, WriteFailure> {
        match body.get("name").and_then(Json::as_str) {
            Some(n) if n.contains('/') => Err(WriteFailure::invalid(
                "'/' is not allowed in a channel name (device ids are '<channel>/<device>')",
                &["name"],
            )),
            Some(n) if !n.trim().is_empty() => Ok(n.to_string()),
            _ => Err(WriteFailure::invalid("channel name is required", &["name"])),
        }
    }

    fn find_channel<'a>(doc: &'a mut Json, name: &str) -> Result<&'a mut Json, WriteFailure> {
        Self::channels(doc)
            .iter_mut()
            .find(|c| c["name"] == json!(name))
            .ok_or_else(|| WriteFailure::new(404, format!("unknown channel {name:?}")))
    }

    fn device_name(body: &Map<String, Json>) -> Result<String, WriteFailure> {
        match body.get("name").and_then(Json::as_str) {
            Some(n) if n.contains('/') => Err(WriteFailure::invalid(
                "'/' is not allowed in a device name (device ids are '<channel>/<device>')",
                &["name"],
            )),
            Some(n) if !n.trim().is_empty() => Ok(n.to_string()),
            _ => Err(WriteFailure::invalid("device name is required", &["name"])),
        }
    }

    fn non_empty(body: &Map<String, Json>, key: &str) -> Result<(), WriteFailure> {
        match body.get(key).and_then(Json::as_str) {
            Some(v) if v.trim().is_empty() => Err(WriteFailure::invalid(format!("{key} must not be empty"), &[key])),
            _ => Ok(()),
        }
    }

    /// A replacement device (PUT): the grants the old device had (its `writes`, the `write` of each tag it still names)
    /// are carried over where the body does not mention them. The API cannot add, change or drop a grant, so an
    /// editor that does not know about them does not lose them (and is not refused for it).
    fn keep_grants(old: &Json, body: &Json) -> Json {
        let mut new = body.clone();
        let Some(o) = new.as_object_mut() else { return new };
        if let (false, Some(w)) = (o.contains_key("writes"), old.get("writes").filter(|w| !w.is_null())) {
            o.insert("writes".into(), w.clone());
        }
        let old_tags = old["tags"].as_array().cloned().unwrap_or_default();
        if let Some(tags) = o.get_mut("tags").and_then(Json::as_array_mut) {
            for t in tags {
                let Some(t) = t.as_object_mut() else { continue };
                if t.contains_key("write") {
                    continue;
                }
                let name = t.get("name").cloned().unwrap_or(Json::Null);
                if let Some(w) =
                    old_tags.iter().find(|ot| ot["name"] == name).map(|ot| &ot["write"]).filter(|w| !w.is_null())
                {
                    t.insert("write".into(), w.clone());
                }
            }
        }
        new
    }

    /// RFC 7386: objects merge, `null` removes a key, anything else replaces.
    fn merge_patch(target: &Json, patch: &Json) -> Json {
        let Some(p) = patch.as_object() else { return patch.clone() };
        let mut out = target.as_object().cloned().unwrap_or_default();
        for (k, v) in p {
            if v.is_null() {
                out.remove(k);
            } else {
                let merged = Self::merge_patch(out.get(k).unwrap_or(&Json::Null), v);
                out.insert(k.clone(), merged);
            }
        }
        Json::Object(out)
    }

    pub fn create_device(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        channel: &str,
        body: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let mut dev =
            body.as_object().cloned().ok_or_else(|| WriteFailure::invalid("device must be a JSON object", &[]))?;
        if dev.get("channel").is_some_and(|c| c != &json!(channel)) {
            return Err(WriteFailure::invalid(
                format!("channel comes from the URL: must be {channel:?}"),
                &["channel"],
            ));
        }
        let name = Self::device_name(&dev)?;
        Self::non_empty(&dev, "host")?;
        let id = format!("{channel}/{name}");
        if dev.get("id").is_some_and(|v| v != &json!(id)) {
            return Err(WriteFailure::invalid(format!("the id is derived from channel and name: {id:?}"), &["id"]));
        }
        dev.entry("tags").or_insert_with(|| json!([]));
        dev.insert("id".into(), json!(id));
        dev.insert("channel".into(), json!(channel));
        let dev = Json::Object(dev);
        self.run(audit, actor, "device.create", &id, if_match, |doc| {
            if Self::channels(doc)
                .iter()
                .flat_map(|c| c["devices"].as_array().into_iter().flatten())
                .any(|d| d["id"] == json!(id))
            {
                return Err(WriteFailure::new(409, format!("device {id:?} already exists")));
            }
            let ch = Self::find_channel(doc, channel)?;
            if !ch["devices"].is_array() {
                ch["devices"] = json!([]);
            }
            ch["devices"].as_array_mut().expect("devices is an array").push(dev.clone());
            self.check_device(&dev, None, channel, &[])?;
            // the tags it comes with go through the driver's planner, as a tag write's do (422, field `tags`)
            let names: Vec<String> = dev["tags"]
                .as_array()
                .map(|a| a.iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            self.check_tags(&dev, channel, &names)?;
            Ok((Json::Null, dev.clone(), dev.clone()))
        })
    }

    /// `PUT` (`partial` false: the body replaces the device) or `PATCH` (a merge patch). A change of
    /// name or channel moves the id, so the map and override entries would have to move too: 409 for now.
    pub fn update_device(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        body: &Json,
        partial: bool,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        if !body.is_object() {
            return Err(WriteFailure::invalid("device must be a JSON object", &[]));
        }
        self.run_project(audit, actor, "device.update", id, if_match, |doc| {
            let (ci, di) = Self::channels(doc)
                .iter()
                .enumerate()
                .find_map(|(ci, c)| {
                    c["devices"].as_array()?.iter().position(|d| d["id"] == json!(id)).map(|di| (ci, di))
                })
                .ok_or_else(|| WriteFailure::new(404, format!("unknown device {id:?}")))?;
            let old = Self::channels(doc)[ci]["devices"][di].clone();
            let mut merged = if partial { Self::merge_patch(&old, body) } else { Self::keep_grants(&old, body) };
            let m = merged.as_object_mut().expect("a merged device is an object");
            if m.get("id").is_some_and(|v| v != &json!(id)) {
                return Err(WriteFailure::invalid(format!("the id is derived from channel and name: {id:?}"), &["id"]));
            }
            m.entry("channel").or_insert_with(|| old["channel"].clone());
            m.entry("name").or_insert_with(|| old["name"].clone());
            m.insert("id".into(), json!(id));
            let name = Self::device_name(m)?;
            Self::non_empty(m, "host")?;
            if m["channel"] != old["channel"] || name != old["name"].as_str().unwrap_or_default() {
                return Err(WriteFailure::new(
                    409,
                    "renaming a device or moving it to another channel is not implemented yet: delete the device and create it again",
                ));
            }
            if !m.contains_key("tags") {
                m.insert("tags".into(), json!([]));
            }
            let channel = Self::channel_name(doc, ci);
            self.check_device(&merged, Some(&old), &channel, &[])?;
            Self::channels(doc)[ci]["devices"][di] = merged.clone();
            // a body that leaves a tag out drops it: refused while something names it (D-515)
            let (old_tags, _) = super::references::tags_and_grants(&old);
            let kept = super::references::names(&merged, "tags", "name");
            let omitted: Vec<String> = old_tags.into_iter().filter(|t| !kept.contains(t)).collect();
            let grants = old["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|t| omitted.iter().any(|o| t["name"] == json!(o)) && t.get("write").is_some_and(|w| !w.is_null()))
                .count();
            let lead = format!("device {id:?} cannot be changed so: its new body leaves out {} tag(s)", omitted.len());
            let warnings = super::references::drop_check(doc, &[(id.to_string(), omitted)], true, &lead, grants)?;
            Ok(super::references::Applied {
                before: old,
                after: merged.clone(),
                data: merged,
                warnings,
                references_updated: Vec::new(),
            })
        })
    }

    /// Where a device is: (channel index, device index).
    fn locate(doc: &mut Json, id: &str) -> Result<(usize, usize), WriteFailure> {
        Self::channels(doc)
            .iter()
            .enumerate()
            .find_map(|(ci, c)| c["devices"].as_array()?.iter().position(|d| d["id"] == json!(id)).map(|di| (ci, di)))
            .ok_or_else(|| WriteFailure::new(404, format!("unknown device {id:?}")))
    }

    fn tag_checked(tag: &Json, at: &[String]) -> Result<(), WriteFailure> {
        let loc = |k: &str| -> Vec<String> { at.iter().cloned().chain([k.to_string()]).collect() };
        let fail = |k: &str, msg: String| {
            let l = loc(k);
            let refs: Vec<&str> = l.iter().map(String::as_str).collect();
            WriteFailure::invalid(msg, &refs)
        };
        let obj = tag.as_object().ok_or_else(|| WriteFailure::invalid("a tag must be a JSON object", &[]))?;
        for key in ["name", "address"] {
            match obj.get(key).and_then(Json::as_str) {
                Some(v) if !v.trim().is_empty() => {}
                Some(_) => return Err(fail(key, format!("{key} must not be empty"))),
                None => return Err(fail(key, format!("{key} is required"))),
            }
        }
        Ok(())
    }

    /// A tag's scan rate, when a write sets or changes it (`old` = `None`: a new tag), cannot be negative.
    fn tag_rate_checked(new: &Json, old: Option<&Json>, at: &[String]) -> Result<(), WriteFailure> {
        if old.is_some_and(|o| o.get("scan_ms") == new.get("scan_ms")) {
            return Ok(());
        }
        match device_limits::tag_scan_fault(new) {
            None => Ok(()),
            Some(why) => {
                let loc: Vec<&str> = at.iter().map(String::as_str).chain(["scan_ms"]).collect();
                Err(WriteFailure::invalid(why, &loc))
            }
        }
    }

    /// `POST /devices/{id}/tags`: one tag (an object) or several (a list). A name the device has is 409.
    pub fn create_tags(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        body: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let many = body.is_array();
        let tags: Vec<Json> = match body {
            Json::Array(a) => a.clone(),
            other => vec![other.clone()],
        };
        if tags.is_empty() {
            return Err(WriteFailure::invalid("no tags in the request", &[]));
        }
        for (i, t) in tags.iter().enumerate() {
            let at = if many { vec![i.to_string()] } else { Vec::new() };
            Self::tag_checked(t, &at)?;
            Self::tag_rate_checked(t, None, &at)?;
        }
        let names: Vec<String> = tags.iter().map(|t| t["name"].as_str().unwrap_or_default().to_string()).collect();
        let dupes: Vec<&String> = names.iter().filter(|n| names.iter().filter(|m| m == n).count() > 1).collect();
        if let Some(d) = dupes.first() {
            return Err(WriteFailure::invalid(format!("duplicate tag names in the request: {d:?}"), &["name"]));
        }
        let target =
            if names.len() == 1 { format!("{id}#{}", names[0]) } else { format!("{id} ({} tags)", names.len()) };
        self.run(audit, actor, "tag.create", &target, if_match, |doc| {
            let (ci, di) = Self::locate(doc, id)?;
            let dev = &mut Self::channels(doc)[ci]["devices"][di];
            if !dev["tags"].is_array() {
                dev["tags"] = json!([]);
            }
            let existing = dev["tags"].as_array().expect("tags is an array");
            let clash: Vec<&String> = names.iter().filter(|n| existing.iter().any(|t| t["name"] == json!(n))).collect();
            if !clash.is_empty() {
                return Err(WriteFailure::new(409, format!("device {id:?} already has tag(s) {clash:?}")));
            }
            dev["tags"].as_array_mut().expect("tags is an array").extend(tags.iter().cloned());
            let dev = dev.clone();
            self.check_tags(&dev, &Self::channel_name(doc, ci), &names)?;
            let shown = if many { Json::Array(tags.clone()) } else { tags[0].clone() };
            Ok((Json::Null, shown.clone(), shown))
        })
    }

    /// `PUT` (the body replaces the tag, its name kept unless the body names another) or `PATCH` (merge
    /// patch). A rename carries the rest of the project with it (D-512): an alarm's tag, a derived tag's input, a
    /// column of a log group and a literal `select` entry that name the tag get the new name in the same write (the
    /// answer's `references_updated`); a pattern that reaches the tag is not rewritten and a warning says when the new
    /// name enters or leaves it; a tag with a write grant, or one an interlock reads, is refused (409 with the list).
    #[allow(clippy::too_many_arguments)] // the audit pair, the target, the body and the two flags of one change
    pub fn update_tag(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        tag: &str,
        body: &Json,
        partial: bool,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        if !body.is_object() {
            return Err(WriteFailure::invalid("tag must be a JSON object", &[]));
        }
        let target = format!("{id}#{tag}");
        self.run_project(audit, actor, "tag.update", &target, if_match, |doc| {
            let (ci, di) = Self::locate(doc, id)?;
            let tags = Self::channels(doc)[ci]["devices"][di]["tags"].as_array().cloned().unwrap_or_default();
            let pos = tags
                .iter()
                .position(|t| t["name"] == json!(tag))
                .ok_or_else(|| WriteFailure::new(404, format!("device {id:?} has no tag {tag:?}")))?;
            let old = tags[pos].clone();
            let mut new = if partial {
                Self::merge_patch(&old, body)
            } else {
                let mut b = body.as_object().cloned().unwrap_or_default();
                b.entry("name").or_insert_with(|| json!(tag));
                // the API cannot touch a grant: a replacement that does not mention it keeps it
                if let (false, Some(w)) = (b.contains_key("write"), old.get("write").filter(|w| !w.is_null())) {
                    b.insert("write".into(), w.clone());
                }
                Json::Object(b)
            };
            Self::tag_checked(&new, &[])?;
            Self::tag_rate_checked(&new, Some(&old), &[])?;
            let new_name = new["name"].as_str().unwrap_or_default().to_string();
            if new_name != tag && tags.iter().any(|t| t["name"] == json!(new_name)) {
                return Err(WriteFailure::new(409, format!("device {id:?} already has a tag {new_name:?}")));
            }
            if let Some(o) = new.as_object_mut() {
                o.retain(|_, v| !v.is_null());
            }
            // a rename: what names the tag follows it, or the change is refused with the list
            let followed = if new_name != tag {
                Some(super::references::follow_rename(doc, id, &super::references::Subject::Tag(tag), &new_name)?)
            } else {
                None
            };
            Self::channels(doc)[ci]["devices"][di]["tags"][pos] = new.clone();
            let dev = Self::channels(doc)[ci]["devices"][di].clone();
            self.check_tags(&dev, &Self::channel_name(doc, ci), &[new_name])?;
            let (warnings, references_updated) = followed.map(|f| (f.warnings, f.updated)).unwrap_or_default();
            Ok(super::references::Applied { before: old, after: new.clone(), data: new, warnings, references_updated })
        })
    }

    /// `DELETE /devices/{id}/tags/{tag}`. Refused (409, `detail` lists each) while an alarm, a derived tag, a column
    /// or a literal `select` entry of a stream or log group, or an interlock of a write grant names the tag (D-512):
    /// the same rule as for a tag group, so a reference is never left dangling. A pattern that merely reaches the tag
    /// does not refuse. The tag's own write grant goes with it.
    pub fn delete_tag(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        tag: &str,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let target = format!("{id}#{tag}");
        self.run_project(audit, actor, "tag.delete", &target, if_match, |doc| {
            let (ci, di) = Self::locate(doc, id)?;
            let tags = Self::channels(doc)[ci]["devices"][di]["tags"].as_array().cloned().unwrap_or_default();
            let pos = tags
                .iter()
                .position(|t| t["name"] == json!(tag))
                .ok_or_else(|| WriteFailure::new(404, format!("device {id:?} has no tag {tag:?}")))?;
            let warnings = Self::delete_check(doc, id, &super::references::Subject::Tag(tag), &tags[pos..=pos])?;
            let removed = Self::channels(doc)[ci]["devices"][di]["tags"].as_array_mut().expect("tags").remove(pos);
            Ok(super::references::Applied {
                before: removed,
                after: Json::Null,
                data: Json::Null,
                warnings,
                references_updated: Vec::new(),
            })
        })
    }

    /// What stands in the way of deleting `gone` (the tags of the subject), and the warnings of a delete that goes
    /// ahead: a stream's shape text that mentions a tag, the write grants that went with the tags.
    fn delete_check(
        doc: &Json,
        id: &str,
        subject: &super::references::Subject,
        gone: &[Json],
    ) -> Result<Vec<String>, WriteFailure> {
        if let Some(refusal) = super::references::delete_blockers(doc, id, subject) {
            return Err(refusal);
        }
        let mut warnings = Vec::new();
        super::references::shape_mentions(doc, subject, &mut warnings);
        let grants = gone.iter().filter(|t| t.get("write").is_some_and(|w| !w.is_null())).count();
        if grants > 0 {
            warnings.push(format!("{grants} write grant(s) went with the deleted tags"));
        }
        Ok(warnings)
    }

    /// `DELETE /devices/{id}/tags`, the body a list of tag names: all of them go in one write (and one audit entry),
    /// each with its override. A name the device does not have is 404 and nothing is removed.
    pub fn delete_tags(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        names: &[String],
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        if names.is_empty() {
            return Err(WriteFailure::invalid("no tag names in the request", &[]));
        }
        let mut seen = std::collections::HashSet::new();
        if let Some(d) = names.iter().find(|n| !seen.insert(n.as_str())) {
            return Err(WriteFailure::invalid(format!("duplicate tag names in the request: {d:?}"), &["name"]));
        }
        let target = format!("{id} ({} tags)", names.len());
        self.run_project(audit, actor, "tag.delete", &target, if_match, |doc| {
            let (ci, di) = Self::locate(doc, id)?;
            let tags = Self::channels(doc)[ci]["devices"][di]["tags"].as_array().cloned().unwrap_or_default();
            let missing: Vec<&String> = names.iter().filter(|n| !tags.iter().any(|t| t["name"] == json!(n))).collect();
            if !missing.is_empty() {
                return Err(WriteFailure::new(404, format!("device {id:?} has no tag(s) {missing:?}")));
            }
            let (gone, kept): (Vec<Json>, Vec<Json>) =
                tags.into_iter().partition(|t| names.iter().any(|n| t["name"] == json!(n)));
            let warnings = Self::delete_check(doc, id, &super::references::Subject::Tags(names), &gone)?;
            Self::channels(doc)[ci]["devices"][di]["tags"] = Json::Array(kept);
            Ok(super::references::Applied {
                before: Json::Array(gone),
                after: Json::Null,
                data: Json::Null,
                warnings,
                references_updated: Vec::new(),
            })
        })
    }

    /// `PATCH /devices/{id}/tags`, the body a list of merge patches each naming its tag (`{"name": "T1", "enabled":
    /// false}`): all of them in one write. A tag cannot be renamed here, and a name the device does not have is 404.
    pub fn update_tags(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        patches: &[Json],
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        if patches.is_empty() {
            return Err(WriteFailure::invalid("no tags in the request", &[]));
        }
        let mut names: Vec<String> = Vec::new();
        for (i, p) in patches.iter().enumerate() {
            let name = p.get("name").and_then(Json::as_str).filter(|n| !n.is_empty()).ok_or_else(|| {
                WriteFailure::invalid("every patch names its tag in \"name\"", &[&i.to_string(), "name"])
            })?;
            if names.iter().any(|n| n == name) {
                return Err(WriteFailure::invalid(
                    format!("duplicate tag names in the request: {name:?}"),
                    &[&i.to_string(), "name"],
                ));
            }
            names.push(name.to_string());
        }
        let target = format!("{id} ({} tags)", names.len());
        self.run(audit, actor, "tag.update", &target, if_match, |doc| {
            let (ci, di) = Self::locate(doc, id)?;
            let mut before = Vec::new();
            let mut after = Vec::new();
            for (patch, name) in patches.iter().zip(&names) {
                let tags = Self::channels(doc)[ci]["devices"][di]["tags"].as_array().cloned().unwrap_or_default();
                let pos = tags
                    .iter()
                    .position(|t| t["name"] == json!(name))
                    .ok_or_else(|| WriteFailure::new(404, format!("device {id:?} has no tag {name:?}")))?;
                let mut body = patch.as_object().cloned().unwrap_or_default();
                body.remove("name");
                let mut new = Self::merge_patch(&tags[pos], &Json::Object(body));
                Self::tag_checked(&new, &[])?;
                Self::tag_rate_checked(&new, Some(&tags[pos]), &[])?;
                if let Some(o) = new.as_object_mut() {
                    o.retain(|_, v| !v.is_null());
                }
                before.push(tags[pos].clone());
                after.push(new.clone());
                Self::channels(doc)[ci]["devices"][di]["tags"][pos] = new;
            }
            let dev = Self::channels(doc)[ci]["devices"][di].clone();
            self.check_tags(&dev, &Self::channel_name(doc, ci), &names)?;
            Ok((Json::Array(before), Json::Array(after.clone()), Json::Array(after)))
        })
    }

    /// Sort proposed `tags` against the device `dev` (an object of the devices document): which are new, which
    /// the device has, and which its driver cannot plan or the tag model refuses. Pure; writes nothing.
    fn classify_generated(
        &self,
        dev: &Json,
        channel: &str,
        tags: &[Json],
        on_duplicate: OnDuplicate,
    ) -> Vec<GeneratedRow> {
        let existing: Vec<String> = dev["tags"]
            .as_array()
            .map(|a| a.iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let mut rows: Vec<GeneratedRow> = tags
            .iter()
            .map(|tag| {
                let name = tag["name"].as_str().unwrap_or_default();
                if let Err(e) = Self::tag_checked(tag, &[]) {
                    return GeneratedRow { tag: tag.clone(), status: "invalid", reason: Some(e.message) };
                }
                if let Err(e) = from_json::<super::models::Tag>(tag.clone()) {
                    return GeneratedRow { tag: tag.clone(), status: "invalid", reason: Some(e) };
                }
                if let Some(why) = device_limits::tag_scan_fault(tag) {
                    return GeneratedRow { tag: tag.clone(), status: "invalid", reason: Some(why) };
                }
                let dup = existing.iter().any(|n| n == name);
                let status = match (dup, on_duplicate) {
                    (false, _) => "new",
                    (true, OnDuplicate::Replace) => "replace",
                    (true, _) => "duplicate",
                };
                GeneratedRow { tag: tag.clone(), status, reason: dup.then(|| format!("the device has a tag {name:?}")) }
            })
            .collect();
        // the tags that would be written, planned together with what stays
        let adding: Vec<&GeneratedRow> = rows.iter().filter(|r| r.status == "new" || r.status == "replace").collect();
        if let (Some(_), false) = (&self.tag_check, adding.is_empty()) {
            let replaced: Vec<&str> =
                adding.iter().filter(|r| r.status == "replace").filter_map(|r| r.tag["name"].as_str()).collect();
            let mut candidate = dev.clone();
            let mut all: Vec<Json> = dev["tags"]
                .as_array()
                .map(|a| {
                    a.iter().filter(|t| !replaced.contains(&t["name"].as_str().unwrap_or_default())).cloned().collect()
                })
                .unwrap_or_default();
            all.extend(adding.iter().map(|r| r.tag.clone()));
            let names: Vec<String> = adding.iter().filter_map(|r| r.tag["name"].as_str().map(str::to_string)).collect();
            candidate["tags"] = Json::Array(all);
            if let Some(o) = candidate.as_object_mut() {
                o.entry("channel").or_insert_with(|| json!(channel));
            }
            let bad: std::collections::HashMap<String, String> = self
                .tag_check
                .as_ref()
                .map(|check| check(&candidate).into_iter().filter(|(n, _)| names.contains(n)).collect())
                .unwrap_or_default();
            for row in rows.iter_mut().filter(|r| r.status == "new" || r.status == "replace") {
                if let Some(reason) = row.tag["name"].as_str().and_then(|n| bad.get(n)) {
                    row.status = "invalid";
                    row.reason = Some(reason.clone());
                }
            }
        }
        rows
    }

    /// Tags proposed for a device (from a template or a browse), classified, with the revision a following
    /// `generate_tags` must send in `If-Match`. Writes nothing.
    pub fn preview_generated(
        &self,
        id: &str,
        tags: &[Json],
        on_duplicate: OnDuplicate,
    ) -> Result<GeneratePreview, WriteFailure> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let revision = config_revision(&self.dir);
        let mut doc = self.read_devices()?;
        let (ci, di) = Self::locate(&mut doc, id)?;
        let dev = doc["channels"][ci]["devices"][di].clone();
        let rows = self.classify_generated(&dev, &Self::channel_name(&doc, ci), tags, on_duplicate);
        Ok(GeneratePreview { rows, revision })
    }

    /// `POST /devices/{id}/tags:generate` with `dry_run=false`: add the valid proposed tags in one audited change.
    /// An invalid tag is left out and reported; a duplicate follows `on_duplicate` (`Fail` refuses everything).
    pub fn generate_tags(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        tags: &[Json],
        on_duplicate: OnDuplicate,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        if tags.is_empty() {
            return Err(WriteFailure::invalid("no tags in the request", &[]));
        }
        let names: Vec<&str> = tags.iter().filter_map(|t| t["name"].as_str()).collect();
        if let Some(d) = names.iter().find(|n| names.iter().filter(|m| m == n).count() > 1) {
            return Err(WriteFailure::invalid(format!("duplicate tag names in the request: {d:?}"), &["name"]));
        }
        let target = format!("{id} ({} tags generated)", tags.len());
        self.run(audit, actor, "tag.generate", &target, if_match, |doc| {
            let (ci, di) = Self::locate(doc, id)?;
            let channel = Self::channel_name(doc, ci);
            let dev = doc["channels"][ci]["devices"][di].clone();
            let rows = self.classify_generated(&dev, &channel, tags, on_duplicate);
            let clash: Vec<&str> =
                rows.iter().filter(|r| r.status == "duplicate").filter_map(|r| r.tag["name"].as_str()).collect();
            if on_duplicate == OnDuplicate::Fail && !clash.is_empty() {
                return Err(WriteFailure::new(
                    409,
                    format!("device {id:?} already has tag(s) {clash:?} (on_duplicate: skip or replace changes this)"),
                ));
            }
            let target_tags = &mut Self::channels(doc)[ci]["devices"][di];
            if !target_tags["tags"].is_array() {
                target_tags["tags"] = json!([]);
            }
            let list = target_tags["tags"].as_array_mut().expect("tags is an array");
            let (mut added, mut replaced, mut skipped, mut invalid) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for row in &rows {
                let name = row.tag["name"].as_str().unwrap_or_default().to_string();
                match row.status {
                    "new" => {
                        list.push(row.tag.clone());
                        added.push(name);
                    }
                    "replace" => {
                        if let Some(pos) = list.iter().position(|t| t["name"] == json!(name)) {
                            list[pos] = row.tag.clone();
                        }
                        replaced.push(name);
                    }
                    "duplicate" => skipped.push(name),
                    _ => invalid.push(json!({"name": name, "reason": row.reason})),
                }
            }
            let done: Vec<Json> =
                rows.iter().filter(|r| r.status == "new" || r.status == "replace").map(|r| r.tag.clone()).collect();
            let data = json!({"added": added, "replaced": replaced, "skipped": skipped, "invalid": invalid});
            Ok((Json::Null, Json::Array(done), data))
        })
    }

    /// `DELETE /devices/{id}`. Refused (409, `detail` lists each) while an alarm, a derived tag, a column or a literal
    /// `select` entry of a stream or log group names a tag of the device (D-515): the rule of a single tag's delete
    /// (D-513), over every tag at once. The device's own grants go with it.
    pub fn delete_device(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        self.run_project(audit, actor, "device.delete", id, if_match, |doc| {
            let (ci, di) = Self::locate(doc, id)?;
            let (tags, grants) = super::references::tags_and_grants(&Self::channels(doc)[ci]["devices"][di]);
            let lead = format!("device {id:?} cannot be deleted");
            let warnings = super::references::drop_check(doc, &[(id.to_string(), tags)], false, &lead, grants)?;
            let removed = Self::channels(doc)[ci]["devices"].as_array_mut().expect("devices is an array").remove(di);
            Ok(super::references::Applied {
                before: removed,
                after: Json::Null,
                data: Json::Null,
                warnings,
                references_updated: Vec::new(),
            })
        })
    }

    pub fn create_channel(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        body: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let body = body.as_object().ok_or_else(|| WriteFailure::invalid("channel must be a JSON object", &[]))?;
        let name = Self::name_of(body)?;
        let mut channel = body.clone();
        let devices = channel.remove("devices").unwrap_or_else(|| json!([]));
        let mut out = Vec::new();
        for (i, dev) in devices
            .as_array()
            .ok_or_else(|| WriteFailure::invalid("devices must be a list", &["devices"]))?
            .iter()
            .enumerate()
        {
            let mut dev = dev
                .as_object()
                .cloned()
                .ok_or_else(|| WriteFailure::invalid("a device must be a JSON object", &["devices"]))?;
            let dname = dev.get("name").and_then(Json::as_str).filter(|n| !n.trim().is_empty() && !n.contains('/'));
            let dname = dname
                .ok_or_else(|| {
                    WriteFailure::invalid("device name is required (no '/')", &["devices", &i.to_string(), "name"])
                })?
                .to_string();
            let id = format!("{name}/{dname}");
            if dev.get("id").is_some_and(|v| v != &json!(id)) || dev.get("channel").is_some_and(|v| v != &json!(name)) {
                return Err(WriteFailure::invalid(
                    format!("device id must be {id:?}"),
                    &["devices", &i.to_string(), "id"],
                ));
            }
            dev.entry("tags").or_insert_with(|| json!([]));
            dev.insert("id".into(), json!(id));
            dev.insert("channel".into(), json!(name));
            out.push(Json::Object(dev));
        }
        channel.insert("devices".into(), Json::Array(out));
        let channel = Json::Object(channel);
        self.run(audit, actor, "channel.create", &name, if_match, |doc| {
            let channels = Self::channels(doc);
            if channels.iter().any(|c| c["name"] == json!(name)) {
                return Err(WriteFailure::new(409, format!("channel {name:?} already exists")));
            }
            channels.push(channel.clone());
            for (i, dev) in channel["devices"].as_array().into_iter().flatten().enumerate() {
                self.check_device(dev, None, &name, &["devices".to_string(), i.to_string()])?;
                let names: Vec<String> = dev["tags"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                self.check_tags(dev, &name, &names)?;
            }
            Ok((Json::Null, channel.clone(), channel.clone()))
        })
    }

    pub fn update_channel(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        name: &str,
        patch: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let patch = patch.as_object().ok_or_else(|| WriteFailure::invalid("channel must be a JSON object", &[]))?;
        let unknown: Vec<&String> = patch.keys().filter(|k| !matches!(k.as_str(), "name" | "enabled")).collect();
        if let Some(k) = unknown.first() {
            return Err(WriteFailure::invalid(
                format!("{k}: not a channel setting (use the device endpoints for devices)"),
                &[k.as_str()],
            ));
        }
        if patch.get("name").is_some_and(|n| n != &json!(name)) {
            return Err(WriteFailure::new(
                409,
                "renaming a channel is not implemented yet: delete the device and create it again",
            ));
        }
        let enabled = match patch.get("enabled") {
            None => None,
            Some(Json::Null) => Some(true), // merge patch: null removes the key, the default is enabled
            Some(Json::Bool(b)) => Some(*b),
            Some(_) => return Err(WriteFailure::invalid("Input should be a valid boolean", &["enabled"])),
        };
        self.run(audit, actor, "channel.update", name, if_match, |doc| {
            let ch = Self::channels(doc)
                .iter_mut()
                .find(|c| c["name"] == json!(name))
                .ok_or_else(|| WriteFailure::new(404, format!("unknown channel {name:?}")))?;
            let strip = |c: &Json| {
                let mut c = c.clone();
                if let Some(o) = c.as_object_mut() {
                    o.remove("devices");
                }
                c
            };
            let before = strip(ch);
            if let Some(e) = enabled {
                ch["enabled"] = json!(e);
            }
            let after = strip(ch);
            Ok((before, after.clone(), after))
        })
    }

    /// `DELETE /channels/{name}`: the same refusal as a device's delete, over every tag of every device in it (D-515).
    pub fn delete_channel(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        name: &str,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        self.run_project(audit, actor, "channel.delete", name, if_match, |doc| {
            let channels = Self::channels(doc);
            let i = channels
                .iter()
                .position(|c| c["name"] == json!(name))
                .ok_or_else(|| WriteFailure::new(404, format!("unknown channel {name:?}")))?;
            let (mut dropped, mut grants) = (Vec::new(), 0);
            for dev in channels[i]["devices"].as_array().into_iter().flatten() {
                let (tags, g) = super::references::tags_and_grants(dev);
                grants += g;
                dropped.push((dev["id"].as_str().unwrap_or_default().to_string(), tags));
            }
            let lead = format!("channel {name:?} cannot be deleted");
            let warnings = super::references::drop_check(doc, &dropped, false, &lead, grants)?;
            let removed = Self::channels(doc).remove(i);
            Ok(super::references::Applied {
                before: removed,
                after: Json::Null,
                data: Json::Null,
                warnings,
                references_updated: Vec::new(),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text of `devices_json_text` as it was written before the single pass: one `replacen` per tag.
    fn devices_json_text_reference(doc: &Json) -> String {
        let mut doc = doc.clone();
        let mut lines: Vec<String> = Vec::new();
        let nonce = "@@ref";
        for ch in doc["channels"].as_array_mut().unwrap() {
            for dev in ch["devices"].as_array_mut().unwrap() {
                for tag in dev["tags"].as_array_mut().unwrap() {
                    lines.push(tag.to_string());
                    *tag = Json::String(format!("{nonce}:{}@@", lines.len() - 1));
                }
            }
        }
        let mut text = serde_json::to_string_pretty(&doc).unwrap();
        for (i, line) in lines.iter().enumerate() {
            text = text.replacen(&format!("\"{nonce}:{i}@@\""), line, 1);
        }
        text.push('\n');
        text
    }

    fn plant(channels: usize, devices: usize, tags: usize) -> Json {
        let chans: Vec<Json> = (0..channels)
            .map(|c| {
                let devs: Vec<Json> = (0..devices)
                    .map(|d| {
                        let ts: Vec<Json> = (0..tags)
                            .map(|t| json!({"name": format!("T{t}"), "address": format!("{}", 400001 + t), "dtype": "uint16"}))
                            .collect();
                        json!({"name": format!("D{d}"), "driver": "modbus_tcp", "host": "10.0.0.1", "port": 502, "tags": ts})
                    })
                    .collect();
                json!({"name": format!("C{c}"), "devices": devs})
            })
            .collect();
        json!({"version": 1, "channels": chans, "excluded": []})
    }

    #[test]
    fn devices_json_text_is_the_same_text_as_before_and_does_not_slow_down_with_the_tag_count() {
        // same bytes as the one-replace-per-tag version, including a tag whose name looks like our marker
        let mut small = plant(2, 3, 4);
        small["channels"][0]["devices"][0]["tags"][0]["name"] = json!("@@ref:0@@");
        small["channels"][0]["devices"][1]["tags"] = json!([]);
        let mut expected_doc = small.clone();
        expected_doc["channels"][0]["devices"][0]["tags"][0]["name"] = json!("plain");
        small["channels"][0]["devices"][0]["tags"][0]["name"] = json!("plain");
        assert_eq!(devices_json_text(&small), devices_json_text_reference(&expected_doc));
        // a string of the document that starts like the marker survives
        let mut odd = plant(1, 1, 2);
        odd["note"] = json!("\"@@ x");
        assert!(devices_json_text(&odd).contains("\"@@ x"));
        // 30,000 tags: this took tens of seconds with one `replacen` per tag
        let big = plant(30, 10, 100);
        let t = std::time::Instant::now();
        let text = devices_json_text(&big);
        assert!(t.elapsed() < std::time::Duration::from_secs(5), "took {:?}", t.elapsed());
        assert_eq!(text.matches("\"dtype\":\"uint16\"").count(), 30_000);
        let back: Json = serde_json::from_str(&text).unwrap();
        assert_eq!(back, big);
    }

    fn actor() -> Actor {
        Actor { who: "ops".into(), role: "admin".into(), via: "api".into() }
    }

    fn setup(name: &str) -> (PathBuf, ConfigWriter, AuditLog) {
        let d = std::env::temp_dir().join(format!("opencap-writes-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("node.yaml"), "instance: t\n").unwrap();
        fs::write(
            d.join("project.json"),
            r#"{"version": 2, "revision": 1, "channels": [{"name": "Site 001", "devices": [{"id": "Site 001/PUMP", "channel": "Site 001", "name": "PUMP", "driver": "simulator", "host": "192.0.2.1", "port": 502, "tags": [{"name": "T1", "address": "1", "dtype": "int16"}]}]}]}"#,
        )
        .unwrap();
        let audit = AuditLog::new(Some(d.join("audit.jsonl")));
        (d.clone(), ConfigWriter::new(d), audit)
    }

    fn v2_setup(name: &str, with_grant: bool) -> (PathBuf, ConfigWriter, AuditLog, String) {
        let (d, w, audit) = setup(name);
        let write = if with_grant {
            r#", "write": {"roles": ["operator"], "interfaces": ["rest"], "min": 0, "max": 10}"#
        } else {
            ""
        };
        let project = format!(
            r#"{{"version": 2, "revision": 1, "name": "p", "streams": [], "channels": [{{"name": "Site 001", "devices": [{{"id": "Site 001/PUMP", "channel": "Site 001", "name": "PUMP", "driver": "simulator", "host": "192.0.2.1", "port": 502, "tags": [{{"name": "T1", "address": "1", "dtype": "int16"{write}}}]}}]}}]}}"#
        );
        fs::write(d.join("project.json"), project).unwrap();
        fs::write(d.join("node.yaml"), "instance: t\n").unwrap();
        let rev = config_revision(&d);
        (d, w, audit, rev)
    }

    /// A project v2 is edited through the API (D-228), in `project.json` and with `If-Match`, a `.bak` and an audit line.
    #[test]
    fn a_project_v2_is_edited_in_project_json_with_the_other_sections_kept() {
        let (d, w, audit, rev) = v2_setup("v2edit", false);
        let mut p: Json = serde_json::from_str(&fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
        p["alarms"] = json!([]);
        p["title"] = json!("Plant");
        fs::write(d.join("project.json"), serde_json::to_string_pretty(&p).unwrap()).unwrap();
        let rev = {
            let _ = rev;
            config_revision(&d)
        };
        // a stale revision and a missing one are refused, nothing is written
        assert_eq!(
            w.create_channel(&audit, &actor(), &json!({"name": "B", "devices": []}), Some("stale")).unwrap_err().status,
            412
        );
        assert_eq!(
            w.create_channel(&audit, &actor(), &json!({"name": "B", "devices": []}), None).unwrap_err().status,
            428
        );
        let o = w.create_channel(&audit, &actor(), &json!({"name": "B", "devices": []}), Some(&rev)).unwrap();
        assert_eq!(o.files, ["project.json"]);
        assert!(d.join("project.json.bak").exists());
        let after: Json = serde_json::from_str(&fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
        assert_eq!(after["title"], "Plant");
        assert!(after.get("alarms").is_some());
        assert_eq!(after["channels"].as_array().unwrap().len(), 2);
        // a device and a tag
        let dev = json!({"id": "B/NEW", "channel": "B", "name": "NEW", "driver": "simulator", "host": "h", "port": 1, "tags": []});
        let o = w.create_device(&audit, &actor(), "B", &dev, Some(&o.revision)).unwrap();
        let tag = json!({"name": "X", "address": "2", "dtype": "int16"});
        let o = w.create_tags(&audit, &actor(), "B/NEW", &tag, Some(&o.revision)).unwrap();
        let o = w.delete_device(&audit, &actor(), "B/NEW", Some(&o.revision)).unwrap();
        let after: Json = serde_json::from_str(&fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
        assert!(after["channels"][1]["devices"].as_array().unwrap().is_empty(), "{after}");
        // an invalid change is a 422 and writes nothing
        let before = fs::read_to_string(d.join("project.json")).unwrap();
        let bad = json!({"name": "X", "address": "2", "dtype": "no_such_type"});
        let e = w.create_tags(&audit, &actor(), "Site 001/PUMP", &bad, Some(&o.revision)).unwrap_err();
        assert_eq!(e.status, 422, "{e:?}");
        assert_eq!(fs::read_to_string(d.join("project.json")).unwrap(), before);
        let lines = fs::read_to_string(d.join("audit.jsonl")).unwrap().lines().count();
        assert_eq!(lines, 4, "one audit line per change");
        fs::remove_dir_all(&d).unwrap();
    }

    /// RFC 0002 §14.2: no route can add, change or drop a grant of a project v2, even though the project is editable.
    #[test]
    fn the_api_cannot_add_change_or_drop_a_grant_in_a_project_v2() {
        let (d, w, audit, rev) = v2_setup("v2nogrant", false);
        let dev = json!({"id": "Site 001/NEW", "channel": "Site 001", "name": "NEW", "driver": "simulator", "host": "h", "port": 1,
            "writes": {"enabled": true, "identity": "none"}, "tags": []});
        let grant = json!({"name": "G", "address": "2", "dtype": "int16",
            "write": {"roles": ["operator"], "interfaces": ["rest"], "min": 0, "max": 10}});
        for e in [
            w.create_device(&audit, &actor(), "Site 001", &dev, Some(&rev)).unwrap_err(),
            w.create_tags(&audit, &actor(), "Site 001/PUMP", &grant, Some(&rev)).unwrap_err(),
            w.update_tag(&audit, &actor(), "Site 001/PUMP", "T1", &grant, true, Some(&rev)).unwrap_err(),
        ] {
            assert_eq!(e.status, 422, "{e:?}");
            assert!(e.message.contains("write grants cannot be added or changed"), "{e:?}");
        }
        fs::remove_dir_all(&d).unwrap();

        // a grant that is already there stays when the tag is edited with it, and may not be dropped by an edit
        let (d, w, audit, rev) = v2_setup("v2keepgrant", true);
        let with = json!({"name": "T1", "address": "9", "dtype": "int16",
            "write": {"roles": ["operator"], "interfaces": ["rest"], "min": 0, "max": 10}});
        let o = w.update_tag(&audit, &actor(), "Site 001/PUMP", "T1", &with, true, Some(&rev)).unwrap();
        assert!(fs::read_to_string(d.join("project.json")).unwrap().contains("\"address\":\"9\""));
        let without = json!({"name": "T1", "address": "9", "dtype": "int16"});
        // a PUT that does not mention the grant keeps it (an editor that does not know grants is not refused)
        let put = w
            .update_tag(
                &audit,
                &actor(),
                "Site 001/PUMP",
                "T1",
                &json!({"address": "8", "dtype": "int16"}),
                false,
                Some(&o.revision),
            )
            .unwrap();
        let text = fs::read_to_string(d.join("project.json")).unwrap();
        assert!(text.contains("\"address\":\"8\"") && text.contains("\"write\""), "{text}");
        let dev_put = json!({"id": "Site 001/PUMP", "channel": "Site 001", "name": "PUMP", "driver": "simulator", "host": "192.0.2.2", "port": 502,
            "tags": [{"name": "T1", "address": "8", "dtype": "int16"}]});
        let dp = w.update_device(&audit, &actor(), "Site 001/PUMP", &dev_put, false, Some(&put.revision)).unwrap();
        assert!(
            fs::read_to_string(d.join("project.json")).unwrap().contains("\"write\""),
            "a device PUT keeps the tag grants"
        );
        // a patch that does not mention the grant leaves it alone
        let patched =
            w.update_tag(&audit, &actor(), "Site 001/PUMP", "T1", &without, true, Some(&dp.revision)).unwrap();
        assert!(fs::read_to_string(d.join("project.json")).unwrap().contains("\"write\""));
        // dropping it on purpose is refused
        let dropped = json!({"name": "T1", "address": "9", "dtype": "int16", "write": null});
        let e = w
            .update_tag(&audit, &actor(), "Site 001/PUMP", "T1", &dropped, false, Some(&patched.revision))
            .unwrap_err();
        assert_eq!(e.status, 422, "{e:?}");
        assert!(e.message.contains("cannot be removed"), "{e:?}");
        // deleting the device takes its grants with it
        w.delete_device(&audit, &actor(), "Site 001/PUMP", Some(&patched.revision)).unwrap();
        assert!(!fs::read_to_string(d.join("project.json")).unwrap().contains("\"write\""));
        fs::remove_dir_all(&d).unwrap();
    }
    #[test]
    fn a_tag_the_driver_cannot_plan_is_refused_and_nothing_is_stored() {
        let (d, w, audit) = setup("tagcheck");
        let w = w.with_tag_check(std::sync::Arc::new(|dev: &Json| {
            assert_eq!(dev["channel"], "Site 001", "the checker sees the channel");
            dev["tags"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|t| t["address"] == json!("BAD"))
                .map(|t| (t["name"].as_str().unwrap().to_string(), "cannot parse address".to_string()))
                .collect()
        }));
        let id = "Site 001/PUMP";
        let before = fs::read_to_string(d.join("project.json")).unwrap();
        let rev = config_revision(&d);
        let bad = json!({"name": "B1", "address": "BAD", "dtype": "int16"});
        let e = w.create_tags(&audit, &actor(), id, &bad, Some(&rev)).unwrap_err();
        assert_eq!(e.status, 422);
        assert!(e.message.contains("B1") && e.message.contains("cannot parse address"), "{}", e.message);
        let e = w.create_tags(&audit, &actor(), id, &json!([bad.clone()]), Some(&rev)).unwrap_err();
        assert_eq!(e.status, 422);
        let good = w
            .create_tags(&audit, &actor(), id, &json!({"name": "G1", "address": "2", "dtype": "int16"}), Some(&rev))
            .unwrap();
        let e = w.update_tag(&audit, &actor(), id, "G1", &json!({"address": "BAD"}), true, Some(&good.revision));
        assert_eq!(e.unwrap_err().status, 422);
        assert!(fs::read_to_string(d.join("project.json")).unwrap().contains("G1"));
        assert!(!fs::read_to_string(d.join("project.json")).unwrap().contains("BAD"));
        assert_ne!(before, fs::read_to_string(d.join("project.json")).unwrap(), "only the good tag was stored");
        let lines = audit.tail(20, 0, &Default::default()).len();
        assert_eq!(lines, 1, "refused writes leave no audit line");
        fs::remove_dir_all(&d).unwrap();
    }
    /// What a write keeps (D-664) is what the next write would parse from the file it wrote.
    #[test]
    fn the_kept_project_is_the_file_as_written() {
        let (d, w, _audit) = setup("keptequal");
        let mut p: Json = serde_json::from_str(&fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
        p["excluded"] = json!([]);
        p["alarms"] = json!([]);
        fs::write(d.join("project.json"), p.to_string()).unwrap();
        let (mut devices, rest) = w.read_devices_and_rest().unwrap();
        devices["channels"][0]["devices"][0]["tags"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name": "T2", "address": "2", "dtype": "float32", "scale": null}));
        let (dumped, _, text, rest) = w.validate(devices, rest).unwrap();
        let channels = dumped.get("channels").cloned();
        let kept = (devices_doc(channels, &rest), rest);
        let mut parsed: Json = serde_json::from_str(&text).unwrap();
        let channels = parsed.as_object_mut().unwrap().remove("channels");
        assert_eq!(kept, (devices_doc(channels, &parsed), parsed));
    }

    /// The check from the model (D-664) answers as the check of the text: the same warnings, the same refusal.
    #[test]
    fn the_check_from_the_model_is_the_check_of_the_text() {
        let (d, w, _audit) = setup("probeequal");
        fs::write(d.join("devices.json"), "{}").unwrap(); // a legacy file: a warning
        for (tag, ok) in [("T2", true), ("_T2", false), ("T1", false)] {
            let (mut devices, rest) = w.read_devices_and_rest().unwrap();
            devices["channels"][0]["devices"][0]["tags"]
                .as_array_mut()
                .unwrap()
                .push(json!({"name": tag, "address": "2", "dtype": "int16"}));
            let model: DevicesFile = from_json(devices).unwrap();
            let dumped = without_nulls(serde_json::to_value(&model).unwrap());
            let (text, rest) = w.render_devices_keep(rest, &dumped).unwrap();
            let by_text = w.probe(&[(PROJECT_FILE, &text)]);
            let by_model = w.probe_channels(model.channels, &rest);
            match (by_text, by_model) {
                (Ok(a), Ok(b)) => {
                    assert!(ok, "{tag}");
                    assert_eq!(a, b);
                    assert!(!a.is_empty(), "the legacy file warns");
                }
                (Err(a), Err(b)) => {
                    assert!(!ok, "{tag}: {}", a.message);
                    assert_eq!((a.status, &a.message, &a.errors), (b.status, &b.message, &b.errors));
                }
                (a, b) => panic!("{tag}: {a:?} / {b:?}"),
            }
        }
    }

    #[test]
    fn a_change_made_beside_the_api_is_seen_by_the_next_write() {
        let (d, w, audit) = setup("keptoutside");
        let id = "Site 001/PUMP";
        let t = |n: &str| json!({"name": n, "address": "2", "dtype": "int16"});
        let made = w.create_tags(&audit, &actor(), id, &json!([t("A")]), Some(&config_revision(&d))).unwrap();
        // someone edits the file by hand, keeping its size and modification time
        let path = d.join("project.json");
        let before = fs::metadata(&path).unwrap().modified().unwrap();
        let text = fs::read_to_string(&path).unwrap().replace("\"A\"", "\"Z\"");
        fs::write(&path, &text).unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(before).unwrap();
        let _ = made;
        w.create_tags(&audit, &actor(), id, &json!([t("B")]), Some(&config_revision(&d))).unwrap();
        let doc: Json = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let names: Vec<&str> = doc["channels"][0]["devices"][0]["tags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["T1", "Z", "B"]);
    }

    #[test]
    fn many_tags_are_deleted_or_patched_in_one_write() {
        let (d, w, audit) = setup("bulktags");
        let id = "Site 001/PUMP";
        let t = |n: &str| json!({"name": n, "address": "2", "dtype": "int16"});
        let rev = config_revision(&d);
        let made = w.create_tags(&audit, &actor(), id, &json!([t("A"), t("B"), t("C"), t("D")]), Some(&rev)).unwrap();
        // patch three at once: one revision, one audit entry
        let p = w
            .update_tags(
                &audit,
                &actor(),
                id,
                &[
                    json!({"name": "A", "enabled": false}),
                    json!({"name": "B", "enabled": false}),
                    json!({"name": "C", "scan_ms": 250}),
                ],
                Some(&made.revision),
            )
            .unwrap();
        assert_eq!(p.target, "Site 001/PUMP (3 tags)");
        assert_eq!(p.data[0]["enabled"], json!(false));
        assert_eq!(p.data[2]["scan_ms"], json!(250));
        let doc: Json = serde_json::from_str(&fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
        let tags = doc["channels"][0]["devices"][0]["tags"].as_array().unwrap().clone();
        assert!(tags.iter().any(|x| x["name"] == "B" && x["enabled"] == json!(false)));
        // refusals leave the files alone: a missing tag, a nameless patch, a repeated name, an empty list
        let bad = |patches: Vec<Json>, status: u16| {
            assert_eq!(w.update_tags(&audit, &actor(), id, &patches, Some(&p.revision)).unwrap_err().status, status);
        };
        bad(vec![json!({"name": "A", "enabled": true}), json!({"name": "Z", "enabled": true})], 404);
        bad(vec![json!({"enabled": true})], 422);
        bad(vec![json!({"name": "A"}), json!({"name": "A"})], 422);
        bad(vec![], 422);
        assert_eq!(config_revision(&d), p.revision);
        // delete: all or nothing
        let names = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            w.delete_tags(&audit, &actor(), id, &names(&["A", "Z"]), Some(&p.revision)).unwrap_err().status,
            404
        );
        assert_eq!(
            w.delete_tags(&audit, &actor(), id, &names(&["A", "A"]), Some(&p.revision)).unwrap_err().status,
            422
        );
        assert_eq!(w.delete_tags(&audit, &actor(), id, &[], Some(&p.revision)).unwrap_err().status, 422);
        assert_eq!(config_revision(&d), p.revision);
        let rev = config_revision(&d);
        let del = w.delete_tags(&audit, &actor(), id, &names(&["A", "B"]), Some(&rev)).unwrap();
        assert_eq!(del.target, "Site 001/PUMP (2 tags)");
        assert_eq!(del.files, ["project.json"]);
        let text = fs::read_to_string(d.join("project.json")).unwrap();
        assert!(
            !text.contains("\"A\"") && !text.contains("\"B\"") && text.contains("\"C\"") && text.contains("\"D\""),
            "{text}"
        );
        fs::remove_dir_all(&d).unwrap();
    }

    /// A change that cannot be audited leaves the project as it was; a refused one writes nothing.
    #[test]
    fn a_delete_that_fails_leaves_the_project_as_it_was() {
        let (d, w, _) = setup("delundo");
        let snap = |d: &Path| fs::read_to_string(d.join("project.json")).unwrap();
        let before = snap(&d);
        // the audit log cannot be written: nothing stays changed, and no .bak is left misleading
        let blocked = d.join("a-file");
        fs::write(&blocked, "x").unwrap();
        let broken = AuditLog::new(Some(blocked.join("audit.jsonl")));
        let rev = config_revision(&d);
        let e = w.delete_device(&broken, &actor(), "Site 001/PUMP", Some(&rev)).unwrap_err();
        assert_eq!(e.status, 503);
        assert_eq!(snap(&d), before);
        assert_eq!(config_revision(&d), rev);
        // a precondition that fails, an unknown device: refused, nothing written
        let audit = AuditLog::new(Some(d.join("audit.jsonl")));
        assert_eq!(w.delete_device(&audit, &actor(), "Site 001/PUMP", None).unwrap_err().status, 428);
        assert_eq!(w.delete_device(&audit, &actor(), "Site 001/PUMP", Some("0000")).unwrap_err().status, 412);
        assert_eq!(w.delete_device(&audit, &actor(), "Site 001/NOPE", Some(&rev)).unwrap_err().status, 404);
        assert_eq!(snap(&d), before);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn an_unwritable_audit_log_undoes_the_change() {
        let (d, w, _) = setup("audit");
        let blocked = d.join("a-file");
        fs::write(&blocked, "x").unwrap();
        let audit = AuditLog::new(Some(blocked.join("audit.jsonl"))); // its parent is a file
        let rev = config_revision(&d);
        let before = fs::read_to_string(d.join("project.json")).unwrap();
        let e = w.create_channel(&audit, &actor(), &json!({"name": "B"}), Some(&rev)).unwrap_err();
        assert_eq!(e.status, 503);
        assert_eq!(fs::read_to_string(d.join("project.json")).unwrap(), before);
        fs::remove_dir_all(&d).unwrap();
    }

    fn checked(name: &str) -> (PathBuf, ConfigWriter, AuditLog) {
        let (d, _w, audit) = setup(name);
        // a planner that refuses addresses starting with "bad"
        let check: TagCheck = std::sync::Arc::new(|dev| {
            dev["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|t| t["address"].as_str().is_some_and(|a| a.starts_with("bad")))
                .map(|t| (t["name"].as_str().unwrap_or_default().to_string(), "the driver cannot read it".to_string()))
                .collect()
        });
        (d.clone(), ConfigWriter::new(d).with_tag_check(check), audit)
    }

    fn proposed() -> Vec<Json> {
        vec![
            json!({"name": "T1", "address": "9", "dtype": "int16"}),
            json!({"name": "T2", "address": "2", "dtype": "int16"}),
            json!({"name": "T3", "address": "bad3", "dtype": "int16"}),
            json!({"name": "T4", "address": "4", "dtype": "nope"}),
        ]
    }

    #[test]
    fn a_generate_preview_sorts_new_duplicate_and_invalid_tags_and_writes_nothing() {
        let (d, w, _audit) = checked("genprev");
        let before = fs::read_to_string(d.join("project.json")).unwrap();
        let p = w.preview_generated("Site 001/PUMP", &proposed(), OnDuplicate::Skip).unwrap();
        let st: Vec<&str> = p.rows.iter().map(|r| r.status).collect();
        assert_eq!(st, ["duplicate", "new", "invalid", "invalid"]);
        assert!(p.rows[2].reason.as_deref().unwrap().contains("driver cannot read"));
        assert!(p.rows[3].reason.is_some(), "an unknown dtype is the model's refusal");
        let p = w.preview_generated("Site 001/PUMP", &proposed(), OnDuplicate::Replace).unwrap();
        assert_eq!(p.rows[0].status, "replace");
        assert_eq!(p.revision, config_revision(&d));
        assert_eq!(fs::read_to_string(d.join("project.json")).unwrap(), before);
        assert_eq!(w.preview_generated("Nope/X", &proposed(), OnDuplicate::Skip).unwrap_err().status, 404);
    }

    #[test]
    fn generating_adds_only_the_valid_tags_in_one_audited_change() {
        let (d, w, audit) = checked("genapply");
        let rev = config_revision(&d);
        let out =
            w.generate_tags(&audit, &actor(), "Site 001/PUMP", &proposed(), OnDuplicate::Skip, Some(&rev)).unwrap();
        assert_eq!(out.data["added"], json!(["T2"]));
        assert_eq!(out.data["skipped"], json!(["T1"]));
        assert_eq!(out.data["invalid"].as_array().unwrap().len(), 2);
        let doc: Json = serde_json::from_str(&fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
        let names: Vec<&str> = doc["channels"][0]["devices"][0]["tags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["T1", "T2"]);
        assert_eq!(doc["channels"][0]["devices"][0]["tags"][0]["address"], "1", "skip keeps the existing tag");
        let log = fs::read_to_string(d.join("audit.jsonl")).unwrap();
        assert!(log.contains("tag.generate"), "{log}");
        assert_eq!(log.lines().count(), 1, "one audit line for the whole batch");
    }

    #[test]
    fn replace_keeps_the_position_and_fail_refuses_everything() {
        let (d, w, audit) = checked("genreplace");
        let rev = config_revision(&d);
        let e = w
            .generate_tags(&audit, &actor(), "Site 001/PUMP", &proposed()[..2], OnDuplicate::Fail, Some(&rev))
            .unwrap_err();
        assert_eq!(e.status, 409);
        let doc: Json = serde_json::from_str(&fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
        assert_eq!(doc["channels"][0]["devices"][0]["tags"].as_array().unwrap().len(), 1, "nothing was written");
        let out = w
            .generate_tags(&audit, &actor(), "Site 001/PUMP", &proposed()[..2], OnDuplicate::Replace, Some(&rev))
            .unwrap();
        assert_eq!(out.data["replaced"], json!(["T1"]));
        let doc: Json = serde_json::from_str(&fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
        assert_eq!(doc["channels"][0]["devices"][0]["tags"][0]["address"], "9");
        assert_eq!(doc["channels"][0]["devices"][0]["tags"][1]["name"], "T2");
    }

    #[test]
    fn generating_needs_the_current_revision_and_refuses_repeated_names() {
        let (d, w, audit) = checked("genrev");
        let e = w.generate_tags(&audit, &actor(), "Site 001/PUMP", &proposed(), OnDuplicate::Skip, None).unwrap_err();
        assert_eq!(e.status, 428);
        let e = w
            .generate_tags(&audit, &actor(), "Site 001/PUMP", &proposed(), OnDuplicate::Skip, Some("stale"))
            .unwrap_err();
        assert_eq!(e.status, 412);
        let rev = config_revision(&d);
        let twice = vec![proposed()[1].clone(), proposed()[1].clone()];
        let e = w.generate_tags(&audit, &actor(), "Site 001/PUMP", &twice, OnDuplicate::Skip, Some(&rev)).unwrap_err();
        assert_eq!(e.status, 422);
    }

    #[test]
    fn a_new_device_or_channel_with_a_tag_the_driver_cannot_plan_is_refused_and_nothing_is_stored() {
        let (d, w, audit) = checked("createplan");
        let before = fs::read_to_string(d.join("project.json")).unwrap();
        let dev =
            |tags: Json| json!({"name": "NEW", "driver": "simulator", "host": "192.0.2.9", "port": 1, "tags": tags});
        let rev = config_revision(&d);
        let bad = json!([{"name": "Good", "address": "1", "dtype": "int16"}, {"name": "Bad", "address": "bad9", "dtype": "int16"}]);
        let e = w.create_device(&audit, &actor(), "Site 001", &dev(bad.clone()), Some(&rev)).unwrap_err();
        assert_eq!(e.status, 422);
        assert_eq!(e.errors[0]["loc"], json!(["tags", "Bad"]), "{:?}", e.errors);
        let chan = json!({"name": "C2", "devices": [dev(bad)]});
        assert_eq!(w.create_channel(&audit, &actor(), &chan, Some(&rev)).unwrap_err().status, 422);
        assert_eq!(fs::read_to_string(d.join("project.json")).unwrap(), before, "nothing was written");
        let good = json!({"name": "C2", "devices": [dev(json!([{"name": "Good", "address": "1", "dtype": "int16"}]))]});
        assert!(w.create_channel(&audit, &actor(), &good, Some(&rev)).is_ok());
    }

    fn refusing_params(name: &str) -> (PathBuf, ConfigWriter, AuditLog) {
        let (d, _w, audit) = setup(name);
        // a driver that refuses the parameter `bad`
        let check: DeviceCheck =
            std::sync::Arc::new(|dev| dev["params"].get("bad").map(|_| "param bad: not one".to_string()));
        (d.clone(), ConfigWriter::new(d).with_device_check(check), audit)
    }

    fn locs(e: &WriteFailure) -> Vec<Json> {
        e.errors.iter().map(|x| x["loc"].clone()).collect()
    }

    #[test]
    fn a_new_device_or_channel_with_settings_nothing_can_run_with_is_refused_field_by_field() {
        let (d, w, audit) = refusing_params("limits");
        let before = fs::read_to_string(d.join("project.json")).unwrap();
        let rev = config_revision(&d);
        let dev = json!({"name": "NEW", "driver": "modbus_tcp", "host": "192.0.2.9", "port": 70000, "scan_ms": -5,
                         "timeout_ms": 0, "retries": -1, "tags": [{"name": "T", "address": "400001", "dtype": "int16", "scan_ms": -1}]});
        let e = w.create_device(&audit, &actor(), "Site 001", &dev, Some(&rev)).unwrap_err();
        assert_eq!(e.status, 422);
        assert_eq!(
            locs(&e),
            [json!(["port"]), json!(["scan_ms"]), json!(["timeout_ms"]), json!(["retries"]), json!(["tags", "T"])]
        );
        let chan = json!({"name": "C2", "devices": [dev]});
        let e = w.create_channel(&audit, &actor(), &chan, Some(&rev)).unwrap_err();
        assert_eq!(e.errors[0]["loc"], json!(["devices", "0", "port"]));
        // a name the REST paths use, and parameters the driver does not accept
        let dev = json!({"name": "browse", "driver": "simulator", "host": "h", "port": 0});
        let e = w.create_device(&audit, &actor(), "Site 001", &dev, Some(&rev)).unwrap_err();
        assert_eq!(locs(&e), [json!(["name"])]);
        let dev = json!({"name": "NEW", "driver": "simulator", "host": "h", "port": 0, "params": {"bad": 1}});
        let e = w.create_device(&audit, &actor(), "Site 001", &dev, Some(&rev)).unwrap_err();
        assert_eq!(locs(&e), [json!(["params"])]);
        assert_eq!(fs::read_to_string(d.join("project.json")).unwrap(), before, "nothing was written");
        let good =
            json!({"name": "NEW", "driver": "simulator", "host": "h", "port": 0, "demote_after": 0, "min_scan_ms": 0});
        assert!(w.create_device(&audit, &actor(), "Site 001", &good, Some(&rev)).is_ok());
    }

    #[test]
    fn an_update_cannot_set_such_a_value_but_a_file_that_has_one_can_still_be_changed() {
        let (d, w, audit) = refusing_params("limitsupd");
        // a value already in the file (edited by hand, or imported)
        let text = fs::read_to_string(d.join("project.json"))
            .unwrap()
            .replace("\"port\": 502", "\"port\": 502, \"timeout_ms\": 0");
        fs::write(d.join("project.json"), text).unwrap();
        let rev = config_revision(&d);
        let patch = |body: Json, rev: &str| w.update_device(&audit, &actor(), "Site 001/PUMP", &body, true, Some(rev));
        let e = patch(json!({"retries": -2}), &rev).unwrap_err();
        assert_eq!(locs(&e), [json!(["retries"])]);
        let e = patch(json!({"params": {"bad": true}}), &rev).unwrap_err();
        assert_eq!(locs(&e), [json!(["params"])]);
        let out =
            patch(json!({"host": "192.0.2.77"}), &rev).expect("an unrelated change is not blocked by the old value");
        let out = patch(json!({"timeout_ms": 1500}), &out.revision).expect("and it can be repaired");
        let e = patch(json!({"timeout_ms": 0}), &out.revision).unwrap_err();
        assert_eq!(locs(&e), [json!(["timeout_ms"])]);
        // tag writes
        let e = w
            .update_tag(&audit, &actor(), "Site 001/PUMP", "T1", &json!({"scan_ms": -1}), true, Some(&out.revision))
            .unwrap_err();
        assert_eq!(locs(&e), [json!(["scan_ms"])]);
        let e = w
            .create_tags(
                &audit,
                &actor(),
                "Site 001/PUMP",
                &json!({"name": "T2", "address": "2", "dtype": "int16", "scan_ms": -1}),
                Some(&out.revision),
            )
            .unwrap_err();
        assert_eq!(locs(&e), [json!(["scan_ms"])]);
        let p = w
            .preview_generated(
                "Site 001/PUMP",
                &[json!({"name": "T3", "address": "3", "dtype": "int16", "scan_ms": -1})],
                OnDuplicate::Skip,
            )
            .unwrap();
        assert_eq!(p.rows[0].status, "invalid");
    }
}
