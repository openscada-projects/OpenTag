//! Editing the `alarms` of a project v2 through the API (docs/spec/alarms.md section 8): read the list, create,
//! replace and delete one definition, under the rules of the other list edits ([`ConfigWriter::run_list`]): the
//! `If-Match` revision, the new `project.json` validated by loading the directory with it, an atomic write that keeps
//! `project.json.bak`, an audit entry. A new or changed definition must name a tag that exists and fits its type.

use std::path::Path;

use serde_json::{json, Value as Json};

use super::alarms::{tag_problem, AlarmSpec};
use super::audit::{Actor, AuditLog};
use super::config_revision;
use super::loader::{from_json, is_v2, load_config, PROJECT_FILE};
use super::stream_edit::failure_in;
use super::writes::{ConfigWriter, Outcome, WriteFailure};

const KEY: &str = "alarms";

fn stored(project: &Json) -> Result<Vec<AlarmSpec>, WriteFailure> {
    let Some(list) = project.get(KEY) else { return Ok(Vec::new()) };
    from_json::<Vec<AlarmSpec>>(list.clone())
        .map_err(|e| WriteFailure::new(409, format!("{PROJECT_FILE}: {KEY}: {e}; fix it by hand first")))
}

/// `{revision, supported, total, definitions, problems: [{id, message}]}`; `supported` is false for a v1 config.
pub fn read_alarms(dir: &Path) -> Result<Json, WriteFailure> {
    let revision = config_revision(dir);
    if !is_v2(dir) {
        return Ok(json!({"revision": revision, "supported": false, "total": 0, "definitions": [], "problems": []}));
    }
    let alarms = stored(&*super::cache::project_sections(dir)?)?;
    // the problems come from the alarms of the same files, so they are kept with them (D-655)
    static PROBLEMS: std::sync::OnceLock<super::cache::DirCache<Result<Vec<Json>, String>>> =
        std::sync::OnceLock::new();
    let problems: Vec<Json> = match super::cache::from_loaded(PROBLEMS.get_or_init(Default::default), dir, |loaded| {
        let channels = loaded.tag_channels();
        alarms.iter().filter_map(|a| tag_problem(a, &channels).map(|p| json!({"id": a.id, "message": p}))).collect()
    }) {
        Ok(p) => p,
        Err(e) => vec![json!({"id": null, "message": format!("the configuration does not load: {e}")})],
    };
    let list: Vec<Json> = alarms.iter().map(|a| serde_json::to_value(a).unwrap_or(Json::Null)).collect();
    Ok(json!({"revision": revision, "supported": true, "total": list.len(), "definitions": list, "problems": problems}))
}

/// One definition with the revision it was read at, `None` when there is no such id.
pub fn read_alarm(dir: &Path, id: &str) -> Result<Option<(String, Json)>, WriteFailure> {
    let revision = config_revision(dir);
    if !is_v2(dir) {
        return Ok(None);
    }
    let alarms = stored(&*super::cache::project_sections(dir)?)?;
    Ok(alarms.iter().find(|a| a.id == id).map(|a| (revision, serde_json::to_value(a).unwrap_or(Json::Null))))
}

/// A body as a validated definition, in its normalised form.
fn parse_body(body: &Json, path_id: Option<&str>) -> Result<(AlarmSpec, Json), WriteFailure> {
    let mut body = body.clone();
    let Some(obj) = body.as_object_mut() else {
        return Err(WriteFailure::invalid("the body must be an alarm definition object", &["body"]));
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
    let spec: AlarmSpec = from_json(body).map_err(|e| {
        let head = e.split(':').next().unwrap_or("");
        let loc: Vec<&str> = std::iter::once("body").chain(head.split('.').filter(|p| !p.is_empty())).collect();
        WriteFailure::invalid(e.clone(), &loc)
    })?;
    spec.validate("alarms[0]").map_err(|e| failure_in(KEY, e, &spec.id))?;
    let json = serde_json::to_value(&spec).map_err(|e| WriteFailure::new(500, e.to_string()))?;
    Ok((spec, json))
}

impl ConfigWriter {
    /// 422 when the definition's tag is not there or does not fit. A directory that does not load is left to the
    /// edit itself to report.
    fn check_alarm_tag(&self, spec: &AlarmSpec) -> Result<(), WriteFailure> {
        if !is_v2(&self.dir) {
            return Ok(()); // the edit refuses a v1 config
        }
        let Ok(loaded) = load_config(&self.dir) else { return Ok(()) };
        match tag_problem(spec, &loaded.tag_channels()) {
            Some(p) => Err(failure_in(KEY, format!("alarms[0] ({}).tag: {p}", spec.id), &spec.id)),
            None => Ok(()),
        }
    }

    /// `POST /alarms/definitions`: add one. 409 when the id exists.
    pub fn create_alarm(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        body: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let (spec, new) = parse_body(body, None)?;
        self.check_alarm_tag(&spec)?;
        let id = spec.id.clone();
        self.run_list(KEY, audit, actor, "alarm.create", &id, if_match, |alarms| {
            if alarms.iter().any(|a| a.get("id").and_then(Json::as_str) == Some(id.as_str())) {
                return Err(WriteFailure::new(
                    409,
                    format!("an alarm {id:?} exists; PUT /api/v1/alarms/definitions/{id} replaces it"),
                ));
            }
            alarms.push(new.clone());
            Ok((Json::Null, new.clone(), new))
        })
    }

    /// `PUT /alarms/definitions/{id}`: replace one. 404 when there is none.
    pub fn put_alarm(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        body: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let (spec, new) = parse_body(body, Some(id))?;
        self.check_alarm_tag(&spec)?;
        self.run_list(KEY, audit, actor, "alarm.update", id, if_match, |alarms| {
            let at = alarms
                .iter()
                .position(|a| a.get("id").and_then(Json::as_str) == Some(id))
                .ok_or_else(|| WriteFailure::new(404, format!("no alarm {id:?}")))?;
            let old = std::mem::replace(&mut alarms[at], new.clone());
            Ok((old, new.clone(), new))
        })
    }

    /// `DELETE /alarms/definitions/{id}`.
    pub fn delete_alarm(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        self.run_list(KEY, audit, actor, "alarm.delete", id, if_match, |alarms| {
            let at = alarms
                .iter()
                .position(|a| a.get("id").and_then(Json::as_str) == Some(id))
                .ok_or_else(|| WriteFailure::new(404, format!("no alarm {id:?}")))?;
            let old = alarms.remove(at);
            Ok((old, Json::Null, Json::Null))
        })
    }
}
