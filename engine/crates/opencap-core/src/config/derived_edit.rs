//! Editing the `derived` tags of a project v2 through the API (docs/spec/derived-tags.md section 9): read the list, create,
//! replace, patch and delete one tag. The same rules as the streams routes (`stream_edit`): the `If-Match` revision
//! (428 / 412), one lock, the new `project.json` validated by loading the whole directory with it in place (so a missing
//! input, a cycle or a virtual device that is a real one is a 422 that names the field), an atomic write that keeps
//! `project.json.bak`, an audit entry (an unaudited change is put back).
//!
//! Like streams, this is a part of a project v2 the API may change; channels, devices and tags keep their refusal, and no
//! derived tag can carry a write grant (the model has no such field).

use std::path::Path;

use serde_json::{json, Value as Json};

use super::audit::{Actor, AuditLog};
use super::config_revision;
use super::derived::DerivedSpec;
use super::loader::{from_json, is_v2};
use super::stream_edit::failure_in;
use super::writes::{ConfigWriter, Outcome, WriteFailure};

const KEY: &str = "derived";

fn stored(project: &Json) -> Result<Vec<DerivedSpec>, WriteFailure> {
    let Some(list) = project.get(KEY) else { return Ok(Vec::new()) };
    from_json::<Vec<DerivedSpec>>(list.clone())
        .map_err(|e| WriteFailure::new(409, format!("project.json: derived: {e}; fix it by hand first")))
}

/// The derived tags as stored, defaults filled in (what the UI edits). `supported` is false for a v1 config.
pub fn read_derived(dir: &Path) -> Result<Json, WriteFailure> {
    let revision = config_revision(dir);
    if !is_v2(dir) {
        return Ok(json!({"revision": revision, "supported": false, "total": 0, "derived": []}));
    }
    let list: Vec<Json> = stored(&*super::cache::project_sections(dir)?)?
        .iter()
        .map(|s| serde_json::to_value(s).unwrap_or(Json::Null))
        .collect();
    Ok(json!({"revision": revision, "supported": true, "total": list.len(), "derived": list}))
}

/// One derived tag, `None` when there is no such id.
pub fn read_derived_one(dir: &Path, id: &str) -> Result<Option<(String, DerivedSpec)>, WriteFailure> {
    let revision = config_revision(dir);
    if !is_v2(dir) {
        return Ok(None);
    }
    Ok(stored(&*super::cache::project_sections(dir)?)?.into_iter().find(|s| s.id == id).map(|s| (revision, s)))
}

/// A body as a validated `DerivedSpec`, in its normalised form.
fn parse_body(body: &Json, path_id: Option<&str>) -> Result<(DerivedSpec, Json), WriteFailure> {
    let mut body = body.clone();
    let Some(obj) = body.as_object_mut() else {
        return Err(WriteFailure::invalid("the body must be a derived tag object", &["body"]));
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
    let spec: DerivedSpec = from_json(body).map_err(|e| {
        let head = e.split(':').next().unwrap_or("");
        let loc: Vec<&str> = std::iter::once("body").chain(head.split('.').filter(|p| !p.is_empty())).collect();
        WriteFailure::invalid(e.clone(), &loc)
    })?;
    spec.validate(&format!("derived[0] ({})", spec.id)).map_err(|e| failure_in(KEY, e, &spec.id))?;
    let json = serde_json::to_value(&spec).map_err(|e| WriteFailure::new(500, e.to_string()))?;
    Ok((spec, json))
}

/// RFC 7386 merge patch.
pub fn merge_patch(target: &mut Json, patch: &Json) {
    match patch {
        Json::Object(p) => {
            if !target.is_object() {
                *target = Json::Object(Default::default());
            }
            let t = target.as_object_mut().expect("made an object above");
            for (k, v) in p {
                if v.is_null() {
                    t.remove(k);
                } else {
                    merge_patch(t.entry(k.clone()).or_insert(Json::Null), v);
                }
            }
        }
        other => *target = other.clone(),
    }
}

fn index_of(list: &[Json], id: &str) -> Option<usize> {
    list.iter().position(|s| s.get("id").and_then(Json::as_str) == Some(id))
}

impl ConfigWriter {
    /// `POST /derived`: add one. 409 when the id exists.
    pub fn create_derived(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        body: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let (spec, new) = parse_body(body, None)?;
        let id = spec.id.clone();
        self.run_list(KEY, audit, actor, "derived.create", &id, if_match, |list| {
            if index_of(list, &id).is_some() {
                return Err(WriteFailure::new(
                    409,
                    format!("a derived tag {id:?} exists; PUT /api/v1/derived/{id} replaces it"),
                ));
            }
            list.push(new.clone());
            Ok((Json::Null, new.clone(), new))
        })
    }

    /// `PUT /derived/{id}`: replace one. 404 when there is none.
    pub fn put_derived(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        body: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let (_, new) = parse_body(body, Some(id))?;
        self.run_list(KEY, audit, actor, "derived.update", id, if_match, |list| {
            let at = index_of(list, id).ok_or_else(|| WriteFailure::new(404, format!("no derived tag {id:?}")))?;
            let old = std::mem::replace(&mut list[at], new.clone());
            Ok((old, new.clone(), new))
        })
    }

    /// `PATCH /derived/{id}`: a JSON merge patch of the stored tag (`null` removes a field).
    pub fn patch_derived(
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
        self.run_list(KEY, audit, actor, "derived.update", id, if_match, |list| {
            let at = index_of(list, id).ok_or_else(|| WriteFailure::new(404, format!("no derived tag {id:?}")))?;
            let mut merged = list[at].clone();
            merge_patch(&mut merged, patch);
            let (_, new) = parse_body(&merged, Some(id))?;
            let old = std::mem::replace(&mut list[at], new.clone());
            Ok((old, new.clone(), new))
        })
    }

    /// `DELETE /derived/{id}`. 409 while another derived tag uses it as an input.
    pub fn delete_derived(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        id: &str,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        self.run_list(KEY, audit, actor, "derived.delete", id, if_match, |list| {
            let at = index_of(list, id).ok_or_else(|| WriteFailure::new(404, format!("no derived tag {id:?}")))?;
            let path = list[at].get("path").and_then(Json::as_str).unwrap_or_default().to_string();
            let users: Vec<&str> = list
                .iter()
                .filter(|s| {
                    s.get("inputs")
                        .and_then(Json::as_object)
                        .is_some_and(|m| m.values().any(|v| v.as_str() == Some(path.as_str())))
                })
                .filter_map(|s| s.get("id").and_then(Json::as_str))
                .collect();
            if !users.is_empty() {
                return Err(WriteFailure::new(
                    409,
                    format!("derived tag {id:?} is an input of {}; delete or change those first", users.join(", ")),
                ));
            }
            let old = list.remove(at);
            Ok((old, Json::Null, Json::Null))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_patch_follows_rfc_7386() {
        let mut t = json!({"a": 1, "b": {"c": 2, "d": 3}, "e": [1]});
        merge_patch(&mut t, &json!({"a": null, "b": {"c": 9}, "e": [2, 3], "f": "x"}));
        assert_eq!(t, json!({"b": {"c": 9, "d": 3}, "e": [2, 3], "f": "x"}));
    }

    #[test]
    fn a_body_that_names_another_id_is_refused() {
        let e = parse_body(&json!({"id": "b", "path": "D/C/T", "dtype": "float64"}), Some("a")).unwrap_err();
        assert_eq!(e.status, 422);
        assert!(e.message.contains("the path names"));
    }

    #[test]
    fn a_body_error_has_a_location() {
        let e = parse_body(
            &json!({"id": "b", "path": "D/C/T", "dtype": "float64", "inputs": {"class": "A/B/C"}, "expression": "1"}),
            None,
        )
        .unwrap_err();
        assert_eq!(e.errors[0]["loc"], json!(["derived", "b", "inputs", "class"]), "{:?}", e.errors);
    }
}
