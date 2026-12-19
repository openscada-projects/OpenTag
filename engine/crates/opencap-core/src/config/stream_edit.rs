//! Editing the `streams` of a project v2 through the API (RFC 0006, D-215): read the list, create, replace and delete
//! one stream. This is the **only** part of a project v2 the API may change: channels, devices and tags keep their
//! refusal (`read_devices` in `writes.rs`), so no route here can add a write grant (RFC 0002 section 14.2).
//!
//! Every change follows the rules of the other config writes: the `If-Match` revision (428 / 412), one lock, the new
//! `project.json` validated by loading the whole directory with it in place (so the node's connections and limits are
//! checked too), an atomic write that keeps `project.json.bak`, an audit entry (an unaudited change is put back).

use std::fs;
use std::path::Path;

use serde_json::{json, Value as Json};

use super::audit::{Actor, AuditLog, Change};
use super::config_revision;
use super::loader::{
    from_json, is_v2, load_config, load_node, DEVICES_FILE, MAP_FILE, NODE_FILE, OVERRIDES_FILE, POLLER_FILE,
    PROJECT_FILE,
};
use super::streams::StreamSpec;
use super::writer::{check_if_match, write_files};
use super::writes::{devices_json_text, ConfigWriter, Outcome, WriteFailure};

pub(crate) fn read_project(dir: &Path) -> Result<Json, WriteFailure> {
    let raw = fs::read(dir.join(PROJECT_FILE))
        .map_err(|e| WriteFailure::new(503, format!("cannot read {PROJECT_FILE}: {e}")))?;
    let raw = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&raw);
    serde_json::from_slice(raw)
        .map_err(|e| WriteFailure::new(409, format!("{PROJECT_FILE} is invalid; fix it by hand first: {e}")))
}

/// The streams as stored, with the defaults filled in (what the UI edits). `supported` is false for a v1 config.
pub fn read_streams(dir: &Path) -> Result<Json, WriteFailure> {
    let revision = config_revision(dir);
    if !is_v2(dir) {
        return Ok(json!({"revision": revision, "supported": false, "total": 0, "streams": []}));
    }
    let streams = stored_streams(&*super::cache::project_sections(dir)?)?;
    let list: Vec<Json> = streams.iter().map(|s| serde_json::to_value(s).unwrap_or(Json::Null)).collect();
    Ok(json!({"revision": revision, "supported": true, "total": list.len(), "streams": list}))
}

/// One stream, `None` when there is no such id.
pub fn read_stream(dir: &Path, id: &str) -> Result<Option<(String, Json)>, WriteFailure> {
    let revision = config_revision(dir);
    if !is_v2(dir) {
        return Ok(None);
    }
    let streams = stored_streams(&*super::cache::project_sections(dir)?)?;
    Ok(streams.iter().find(|s| s.id == id).map(|s| (revision, serde_json::to_value(s).unwrap_or(Json::Null))))
}

fn stored_streams(project: &Json) -> Result<Vec<StreamSpec>, WriteFailure> {
    let Some(list) = project.get("streams") else { return Ok(Vec::new()) };
    from_json::<Vec<StreamSpec>>(list.clone())
        .map_err(|e| WriteFailure::new(409, format!("{PROJECT_FILE}: streams: {e}; fix it by hand first")))
}

/// The node's connections: name, type and the streams that use each (no host, no secret).
pub fn read_connections(dir: &Path) -> Result<Json, WriteFailure> {
    let revision = config_revision(dir);
    let node_path = [NODE_FILE, POLLER_FILE].iter().map(|n| dir.join(n)).find(|p| p.exists());
    let node = match node_path {
        Some(p) => load_node(&p).map_err(|e| WriteFailure::new(409, e.to_string()))?,
        None => Default::default(),
    };
    let used: Vec<StreamSpec> =
        if is_v2(dir) { stored_streams(&*super::cache::project_sections(dir)?)? } else { Vec::new() };
    let items: Vec<Json> = node
        .connections
        .iter()
        .map(|(name, c)| {
            let by: Vec<&str> = used.iter().filter(|s| s.sink.connection() == name).map(|s| s.id.as_str()).collect();
            json!({"name": name, "type": c.kind(), "used_by": by})
        })
        .collect();
    Ok(json!({"revision": revision, "connections": items}))
}

/// `streams[1] (id).select.include[0]: msg` -> the `loc` of a 422 entry: `["streams", "id", "select", "include", 0]`.
/// The same for the list `key` (`streams`, `derived`): `derived[0] (id).inputs.x: msg` -> `["derived", "id", "inputs", "x"]`.
pub(crate) fn loc_in(key: &str, message: &str, id: &str) -> Vec<Json> {
    let mut loc: Vec<Json> = vec![json!(key), json!(id)];
    let Some(start) = message.find(&format!("{key}[")) else { return loc };
    let rest = &message[start..];
    let Some(close) = rest.find(')') else { return loc };
    let path = rest[close + 1..].split(':').next().unwrap_or("");
    // `select.include[0]` -> "select", "include", 0
    let mut word = String::new();
    let flush = |word: &mut String, loc: &mut Vec<Json>| {
        if !word.is_empty() {
            loc.push(json!(std::mem::take(word)));
        }
    };
    let mut chars = path.chars();
    while let Some(c) = chars.next() {
        match c {
            '.' => flush(&mut word, &mut loc),
            '[' => {
                flush(&mut word, &mut loc);
                let idx: String = chars.by_ref().take_while(|c| *c != ']').collect();
                loc.push(idx.parse::<u64>().map(|n| json!(n)).unwrap_or_else(|_| json!(idx)));
            }
            c => word.push(c),
        }
    }
    flush(&mut word, &mut loc);
    loc
}

fn failure(message: String, id: &str) -> WriteFailure {
    failure_in("streams", message, id)
}

pub(crate) fn failure_in(key: &str, message: String, id: &str) -> WriteFailure {
    let loc = loc_in(key, &message, id);
    WriteFailure { status: 422, errors: vec![json!({"loc": loc, "msg": message, "type": "value_error"})], message }
}

/// A body as a validated `StreamSpec`, in its normalised form.
fn parse_body(body: &Json, path_id: Option<&str>) -> Result<(StreamSpec, Json), WriteFailure> {
    let mut body = body.clone();
    let Some(obj) = body.as_object_mut() else {
        return Err(WriteFailure::invalid("the body must be a stream object", &["body"]));
    };
    if let Some(id) = path_id {
        match obj.get("id") {
            None => {
                obj.insert("id".into(), json!(id));
            }
            Some(Json::String(s)) if s == id => {}
            Some(other) => {
                return Err(WriteFailure::invalid(
                    format!("id: the body names {other} but the path names {id:?}"),
                    &["body", "id"],
                ));
            }
        }
    }
    let spec: StreamSpec = from_json(body).map_err(|e| {
        let head = e.split(':').next().unwrap_or("");
        let loc: Vec<&str> = std::iter::once("body").chain(head.split('.').filter(|p| !p.is_empty())).collect();
        WriteFailure::invalid(e.clone(), &loc)
    })?;
    spec.validate("streams[0]").map_err(|e| failure(e, &spec.id))?;
    let json = serde_json::to_value(&spec).map_err(|e| WriteFailure::new(500, e.to_string()))?;
    Ok((spec, json))
}

impl ConfigWriter {
    /// Load the directory as the engine would with `text` as `project.json`; returns the load's warnings.
    pub(crate) fn probe_project(&self, key: &str, text: &str, id: &str) -> Result<Vec<String>, WriteFailure> {
        let probe = super::writer::scratch_dir("opencap-probe-streams");
        let result = (|| {
            fs::create_dir_all(&probe).map_err(|e| WriteFailure::new(500, e.to_string()))?;
            for name in [POLLER_FILE, NODE_FILE, DEVICES_FILE, MAP_FILE, OVERRIDES_FILE] {
                let from = self.dir.join(name);
                if from.exists() {
                    fs::copy(&from, probe.join(name)).map_err(|e| WriteFailure::new(500, e.to_string()))?;
                }
            }
            fs::write(probe.join(PROJECT_FILE), text).map_err(|e| WriteFailure::new(500, e.to_string()))?;
            load_config(&probe)
                .map_err(|e| failure_in(key, e.to_string().replace(&probe.display().to_string(), "."), id))
        })();
        let _ = fs::remove_dir_all(&probe);
        Ok(result?.warnings)
    }

    /// One change to the streams list: `apply` edits it and returns `(before, after, data)` for the audit entry.
    fn run_streams(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        action: &str,
        target: &str,
        if_match: Option<&str>,
        apply: impl FnOnce(&mut Vec<Json>) -> Result<(Json, Json, Json), WriteFailure>,
    ) -> Result<Outcome, WriteFailure> {
        self.run_list("streams", audit, actor, action, target, if_match, apply)
    }

    /// One change to the list `key` of `project.json` (`streams`, `derived`) under the rules of the config writes.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_list(
        &self,
        key: &str,
        audit: &AuditLog,
        actor: &Actor,
        action: &str,
        target: &str,
        if_match: Option<&str>,
        apply: impl FnOnce(&mut Vec<Json>) -> Result<(Json, Json, Json), WriteFailure>,
    ) -> Result<Outcome, WriteFailure> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let current = config_revision(&self.dir);
        check_if_match(if_match, &current)?;
        if !is_v2(&self.dir) {
            return Err(WriteFailure::new(
                409,
                format!("{key} need a project v2 (project.json); this directory is a v1 config"),
            ));
        }
        let old_doc = read_project(&self.dir)?;
        let mut streams: Vec<Json> = old_doc.get(key).and_then(Json::as_array).cloned().unwrap_or_default();
        let (before, after, data) = apply(&mut streams)?;
        let mut doc = old_doc.clone();
        match doc.as_object_mut() {
            Some(o) if streams.is_empty() => {
                o.remove(key);
            }
            Some(o) => {
                o.insert(key.into(), Json::Array(streams));
            }
            None => {
                return Err(WriteFailure::new(409, format!("{PROJECT_FILE} is not an object; fix it by hand first")))
            }
        }
        let new_text = devices_json_text(&doc);
        let warnings = self.probe_project(key, &new_text, target)?;
        let old_text = fs::read_to_string(self.dir.join(PROJECT_FILE)).ok();
        if old_text.as_deref() == Some(new_text.as_str()) {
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
        write_files(&self.dir, &[(PROJECT_FILE, &new_text)])?;
        let revision = config_revision(&self.dir);
        let changes = vec![json!({"path": format!("{key}[{target}]"), "old": before, "new": after})];
        let files = vec![PROJECT_FILE.to_string()];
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
            let restore = old_text.unwrap_or_else(|| devices_json_text(&old_doc));
            let _ = write_files(&self.dir, &[(PROJECT_FILE, &restore)]);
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

    /// `POST /streams`: add one. 409 when the id exists.
    pub fn create_stream(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        body: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let (spec, new) = parse_body(body, None)?;
        let id = spec.id.clone();
        self.run_streams(audit, actor, "stream.create", &id, if_match, |streams| {
            if streams.iter().any(|s| s.get("id").and_then(Json::as_str) == Some(id.as_str())) {
                return Err(WriteFailure::new(
                    409,
                    format!("a stream {id:?} exists; PUT /api/v1/streams/{id} replaces it"),
                ));
            }
            streams.push(new.clone());
            Ok((Json::Null, new.clone(), new))
        })
    }

    /// `PUT /streams/{id}`: replace one. 404 when there is none.
    pub fn put_stream(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        body: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let (_, new) = parse_body(body, Some(id))?;
        self.run_streams(audit, actor, "stream.update", id, if_match, |streams| {
            let at = streams
                .iter()
                .position(|s| s.get("id").and_then(Json::as_str) == Some(id))
                .ok_or_else(|| WriteFailure::new(404, format!("no stream {id:?}")))?;
            let old = std::mem::replace(&mut streams[at], new.clone());
            Ok((old, new.clone(), new))
        })
    }

    /// `PATCH /streams/{id}`: a JSON merge patch (RFC 7386) of the stored stream; `null` removes a field.
    pub fn patch_stream(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        patch: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        if !patch.is_object() {
            return Err(WriteFailure::invalid("the body must be a merge patch object", &["body"]));
        }
        if let Some(other) = patch.get("id").filter(|v| v.as_str() != Some(id)) {
            return Err(WriteFailure::invalid(
                format!("id: the patch names {other} but the path names {id:?}"),
                &["body", "id"],
            ));
        }
        self.run_streams(audit, actor, "stream.update", id, if_match, |streams| {
            let at = streams
                .iter()
                .position(|s| s.get("id").and_then(Json::as_str) == Some(id))
                .ok_or_else(|| WriteFailure::new(404, format!("no stream {id:?}")))?;
            // the patch applies to the stored stream with its defaults filled in, as `GET` shows it
            let stored: StreamSpec = from_json(streams[at].clone())
                .map_err(|e| WriteFailure::new(409, format!("the stored stream {id:?} does not parse: {e}")))?;
            let mut merged = serde_json::to_value(&stored).map_err(|e| WriteFailure::new(500, e.to_string()))?;
            super::derived_edit::merge_patch(&mut merged, patch);
            let (_, new) = parse_body(&merged, Some(id))?;
            let old = std::mem::replace(&mut streams[at], new.clone());
            Ok((old, new.clone(), new))
        })
    }

    /// `DELETE /streams/{id}`.
    pub fn delete_stream(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        self.run_streams(audit, actor, "stream.delete", id, if_match, |streams| {
            let at = streams
                .iter()
                .position(|s| s.get("id").and_then(Json::as_str) == Some(id))
                .ok_or_else(|| WriteFailure::new(404, format!("no stream {id:?}")))?;
            let old = streams.remove(at);
            Ok((old, Json::Null, Json::Null))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locations_of_loader_messages() {
        let loc = |m: &str| loc_in("streams", m, "s1");
        assert_eq!(
            loc("streams[0] (s1).select.include[2]: is empty"),
            [json!("streams"), json!("s1"), json!("select"), json!("include"), json!(2)]
        );
        assert_eq!(
            loc("project.json: streams[3] (s1).sink.connection: no connection named \"x\" in node.yaml (known: a)"),
            [json!("streams"), json!("s1"), json!("sink"), json!("connection")]
        );
        assert_eq!(
            loc("streams[0] (s1).trigger.triggers[1].every_ms: 10 ms is below the floor"),
            [json!("streams"), json!("s1"), json!("trigger"), json!("triggers"), json!(1), json!("every_ms")]
        );
        assert_eq!(loc("something else"), [json!("streams"), json!("s1")]);
    }
}
