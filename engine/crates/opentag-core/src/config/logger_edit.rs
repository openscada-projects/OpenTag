//! Editing the `log_groups` of a project v2 through the API (docs/spec/data-logger.md section 8): read the list, create,
//! replace and delete one group, under the rules of the other list edits ([`ConfigWriter::run_list`]): the `If-Match`
//! revision, the new `project.json` validated by loading the directory with it (so a group naming a destination the
//! node does not have is refused), an atomic write that keeps `project.json.bak`, an audit entry. The destinations
//! themselves are node settings and are only read here: no route can make the node write anywhere new.

use std::path::Path;

use serde_json::{json, Value as Json};

use super::audit::{Actor, AuditLog};
use super::config_revision;
use super::loader::{from_json, is_v2, load_node, NODE_FILE, POLLER_FILE, PROJECT_FILE};
use super::logger::LogGroup;
use super::stream_edit::failure_in;
use super::writes::{ConfigWriter, Outcome, WriteFailure};

const KEY: &str = "log_groups";

fn stored(project: &Json) -> Result<Vec<LogGroup>, WriteFailure> {
    let Some(list) = project.get(KEY) else { return Ok(Vec::new()) };
    from_json::<Vec<LogGroup>>(list.clone())
        .map_err(|e| WriteFailure::new(409, format!("{PROJECT_FILE}: {KEY}: {e}; fix it by hand first")))
}

/// `{revision, supported, total, groups}`; `supported` is false for a v1 config.
pub fn read_groups(dir: &Path) -> Result<Json, WriteFailure> {
    let revision = config_revision(dir);
    if !is_v2(dir) {
        return Ok(json!({"revision": revision, "supported": false, "total": 0, "groups": []}));
    }
    let groups = stored(&*super::cache::project_sections(dir)?)?;
    let list: Vec<Json> = groups.iter().map(|g| serde_json::to_value(g).unwrap_or(Json::Null)).collect();
    Ok(json!({"revision": revision, "supported": true, "total": list.len(), "groups": list}))
}

/// One group with the revision it was read at, `None` when there is no such id.
pub fn read_group(dir: &Path, id: &str) -> Result<Option<(String, Json)>, WriteFailure> {
    let revision = config_revision(dir);
    if !is_v2(dir) {
        return Ok(None);
    }
    let groups = stored(&*super::cache::project_sections(dir)?)?;
    Ok(groups.iter().find(|g| g.id == id).map(|g| (revision, serde_json::to_value(g).unwrap_or(Json::Null))))
}

/// A log group with what the history route needs of its destination.
#[derive(Debug, Clone)]
pub struct HistorySource {
    pub group: LogGroup,
    /// `postgres`, `sqlite`, `csv` or `odbc`.
    pub kind: &'static str,
    /// The file of a SQLite destination.
    pub path: Option<String>,
}

/// Every log group of the project with the type (and, for SQLite, the file) of its destination, in project order.
/// Empty for a v1 configuration.
pub fn history_sources(dir: &Path) -> Result<Vec<HistorySource>, WriteFailure> {
    if !is_v2(dir) {
        return Ok(Vec::new());
    }
    let node_path = [NODE_FILE, POLLER_FILE].iter().map(|n| dir.join(n)).find(|p| p.exists());
    let node = match node_path {
        Some(p) => load_node(&p).map_err(|e| WriteFailure::new(409, e.to_string()))?,
        None => Default::default(),
    };
    let groups = stored(&*super::cache::project_sections(dir)?)?;
    Ok(groups
        .into_iter()
        .filter_map(|g| {
            let d = node.logger.destinations.get(&g.destination)?;
            let path = match d {
                super::logger::DestinationCfg::Sqlite { path } => Some(path.clone()),
                _ => None,
            };
            Some(HistorySource { kind: d.kind(), path, group: g })
        })
        .collect())
}

/// The node's destinations: name, type, where (no environment value, no secret) and the groups that use each.
pub fn read_destinations(dir: &Path) -> Result<Json, WriteFailure> {
    let revision = config_revision(dir);
    let node_path = [NODE_FILE, POLLER_FILE].iter().map(|n| dir.join(n)).find(|p| p.exists());
    let node = match node_path {
        Some(p) => load_node(&p).map_err(|e| WriteFailure::new(409, e.to_string()))?,
        None => Default::default(),
    };
    let used: Vec<LogGroup> = if is_v2(dir) { stored(&*super::cache::project_sections(dir)?)? } else { Vec::new() };
    let items: Vec<Json> = node
        .logger
        .destinations
        .iter()
        .map(|(name, d)| {
            let by: Vec<&str> = used.iter().filter(|g| &g.destination == name).map(|g| g.id.as_str()).collect();
            json!({"name": name, "type": d.kind(), "target": d.target(), "used_by": by})
        })
        .collect();
    Ok(json!({"revision": revision, "destinations": items}))
}

/// A body as a validated group, in its normalised form.
fn parse_body(body: &Json, path_id: Option<&str>) -> Result<(LogGroup, Json), WriteFailure> {
    let mut body = body.clone();
    let Some(obj) = body.as_object_mut() else {
        return Err(WriteFailure::invalid("the body must be a log group object", &["body"]));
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
    let spec: LogGroup = from_json(body).map_err(|e| {
        let head = e.split(':').next().unwrap_or("");
        let loc: Vec<&str> = std::iter::once("body").chain(head.split('.').filter(|p| !p.is_empty())).collect();
        WriteFailure::invalid(e.clone(), &loc)
    })?;
    spec.validate("log_groups[0]").map_err(|e| failure_in(KEY, e, &spec.id))?;
    let json = serde_json::to_value(&spec).map_err(|e| WriteFailure::new(500, e.to_string()))?;
    Ok((spec, json))
}

impl ConfigWriter {
    /// `POST /logger/groups`: add one. 409 when the id exists.
    pub fn create_log_group(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        body: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let (spec, new) = parse_body(body, None)?;
        let id = spec.id;
        self.run_list(KEY, audit, actor, "logger.group.create", &id, if_match, |groups| {
            if groups.iter().any(|g| g.get("id").and_then(Json::as_str) == Some(id.as_str())) {
                return Err(WriteFailure::new(
                    409,
                    format!("a log group {id:?} exists; PUT /api/v1/logger/groups/{id} replaces it"),
                ));
            }
            groups.push(new.clone());
            Ok((Json::Null, new.clone(), new))
        })
    }

    /// `PUT /logger/groups/{id}`: replace one. 404 when there is none.
    pub fn put_log_group(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        body: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let (_, new) = parse_body(body, Some(id))?;
        self.run_list(KEY, audit, actor, "logger.group.update", id, if_match, |groups| {
            let at = groups
                .iter()
                .position(|g| g.get("id").and_then(Json::as_str) == Some(id))
                .ok_or_else(|| WriteFailure::new(404, format!("no log group {id:?}")))?;
            let old = std::mem::replace(&mut groups[at], new.clone());
            Ok((old, new.clone(), new))
        })
    }

    /// `DELETE /logger/groups/{id}`.
    pub fn delete_log_group(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        self.run_list(KEY, audit, actor, "logger.group.delete", id, if_match, |groups| {
            let at = groups
                .iter()
                .position(|g| g.get("id").and_then(Json::as_str) == Some(id))
                .ok_or_else(|| WriteFailure::new(404, format!("no log group {id:?}")))?;
            let old = groups.remove(at);
            Ok((old, Json::Null, Json::Null))
        })
    }
}
