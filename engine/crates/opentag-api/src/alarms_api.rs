//! `/api/v1/alarms` (docs/spec/alarms.md section 8): the standing alarms, the history, acknowledgement, and the
//! definitions of a project v2. Reading takes any token, acknowledging an operator or admin token, changing
//! definitions an admin token with `If-Match`. An acknowledgement is audited before it is applied, and it stays in
//! opentag: no route here, and nothing behind it, can reach a device.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use opentag_alarms::{
    AckFailure, ActiveQuery, AlarmState, Event, Filter, HistoryQuery, Now, Record, Service, Sort, MAX_HISTORY_PAGE,
};
use opentag_core::config::alarms::AlarmSpec;
use opentag_core::config::audit::{Actor, AuditLog, Change};
use opentag_core::config::list_edit::read_one;
use opentag_core::config::reader::MAX_LIMIT;
use opentag_core::value::iso_utc;

use crate::config_api::{detail, json_body, reader, run_write, with_rev, write_failure, PreviewView, Reader, Writes};
use crate::{Caller, Principal};

const MAX_COMMENT: usize = 500;

/// The requests an `operator` token may POST besides the reads: acknowledging.
pub fn is_ack_path(method: &Method, path: &str) -> bool {
    if *method != Method::POST {
        return false;
    }
    let Some(rest) = path.strip_prefix("/api/v1/alarms/") else { return false };
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["ack-all"] => true,
        [key, "ack"] => !key.is_empty() && *key != "definitions",
        _ => false,
    }
}

type Params = Query<HashMap<String, String>>;

#[allow(clippy::result_large_err)] // the Err is the response itself, built once per request
fn service(view: &PreviewView) -> Result<Arc<Service>, Response> {
    view.0.alarms().map_err(|e| detail(StatusCode::SERVICE_UNAVAILABLE, e))
}

fn bad(loc: &[&str], msg: impl Into<String>) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail": [{"loc": loc, "msg": msg.into(), "type": "value_error"}]})),
    )
        .into_response()
}

fn text<'a>(p: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    p.get(name).map(String::as_str).filter(|v| !v.is_empty())
}

#[allow(clippy::result_large_err)]
fn number(p: &HashMap<String, String>, name: &str, lo: i64, hi: i64) -> Result<Option<i64>, Response> {
    let Some(v) = text(p, name) else { return Ok(None) };
    match v.parse::<i64>() {
        Ok(n) if (lo..=hi).contains(&n) => Ok(Some(n)),
        _ => Err(bad(&["query", name], format!("Input should be a whole number between {lo} and {hi}"))),
    }
}

#[allow(clippy::result_large_err)]
fn list<T>(p: &HashMap<String, String>, name: &str, parse: fn(&str) -> Option<T>) -> Result<Vec<T>, Response> {
    text(p, name)
        .into_iter()
        .flat_map(|v| v.split(','))
        .map(|v| parse(v.trim()).ok_or_else(|| bad(&["query", name], format!("unknown value {v:?}"))))
        .collect()
}

#[allow(clippy::result_large_err)]
fn time(p: &HashMap<String, String>, name: &str) -> Result<Option<String>, Response> {
    let Some(v) = text(p, name) else { return Ok(None) };
    DateTime::parse_from_rfc3339(v)
        .map(|t| Some(iso_utc(t.with_timezone(&Utc))))
        .map_err(|_| bad(&["query", name], "Input should be an RFC 3339 time"))
}

#[allow(clippy::result_large_err)]
fn active_query(p: &HashMap<String, String>) -> Result<ActiveQuery, Response> {
    let sort = match text(p, "sort") {
        None | Some("severity") => Sort::Severity,
        Some("since") => Sort::Since,
        Some("tag") => Sort::Tag,
        Some("state") => Sort::State,
        Some(_) => return Err(bad(&["query", "sort"], "Input should be severity, since, tag or state")),
    };
    let descending = match text(p, "order") {
        None => None,
        Some("asc") => Some(false),
        Some("desc") => Some(true),
        Some(_) => return Err(bad(&["query", "order"], "Input should be 'asc' or 'desc'")),
    };
    Ok(ActiveQuery {
        filter: Filter {
            states: list(p, "state", AlarmState::parse)?,
            min_severity: number(p, "min_severity", 1, 1000)?,
            alarm: text(p, "alarm").map(str::to_string),
            tag: text(p, "tag").map(str::to_string),
        },
        sort,
        descending,
        limit: number(p, "limit", 1, MAX_LIMIT as i64)?.map(|n| n as usize),
        offset: number(p, "offset", 0, i64::MAX)?.unwrap_or(0) as usize,
    })
}

async fn active(State(r): State<Reader>, Extension(view): Extension<PreviewView>, Query(p): Params) -> Response {
    crate::off_runtime(move || {
        let (s, q) = match (service(&view), active_query(&p)) {
            (Ok(s), Ok(q)) => (s, q),
            (Err(e), _) | (_, Err(e)) => return e,
        };
        let page = s.active(&q);
        // a v1 project has no alarm definitions
        let supported = r.as_deref().is_none_or(|rd| opentag_core::config::is_v2(rd.dir()));
        let items: Vec<Value> = page.items.iter().map(Record::to_json).collect();
        let m = &page.summary;
        Json(json!({
            "supported": supported,
            "total": page.total,
            "limit": q.limit,
            "offset": q.offset,
            "items": items,
            "summary": {
                "active": m.active,
                "acknowledged": m.acknowledged,
                "unacked_cleared": m.unacked_cleared,
                "unacknowledged": m.unacknowledged(),
                "highest_severity": m.highest_severity,
            },
        }))
        .into_response()
    })
    .await
}

#[allow(clippy::result_large_err)]
fn history_query(p: &HashMap<String, String>) -> Result<HistoryQuery, Response> {
    Ok(HistoryQuery {
        from: time(p, "from")?,
        to: time(p, "to")?,
        alarm: text(p, "alarm").map(str::to_string),
        key: text(p, "key").map(str::to_string),
        tag: text(p, "tag").map(str::to_string),
        events: list(p, "event", Event::parse)?,
        min_severity: number(p, "min_severity", 1, 1000)?,
        limit: number(p, "limit", 1, MAX_HISTORY_PAGE as i64)?.unwrap_or(100) as usize,
        before: number(p, "before", 0, i64::MAX)?,
    })
}

async fn history(Extension(view): Extension<PreviewView>, Query(p): Params) -> Response {
    let (s, q) = match (service(&view), history_query(&p)) {
        (Ok(s), Ok(q)) => (s, q),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    let limit = q.limit;
    match tokio::task::spawn_blocking(move || s.history(&q)).await {
        Ok(Ok((rows, next))) => {
            let items: Vec<Value> = rows.iter().map(opentag_alarms::HistoryRow::to_json).collect();
            Json(json!({"items": items, "next_before": next, "limit": limit})).into_response()
        }
        Ok(Err(e)) => detail(StatusCode::INTERNAL_SERVER_ERROR, format!("the alarm history cannot be read: {e}")),
        Err(e) => detail(StatusCode::INTERNAL_SERVER_ERROR, format!("the alarm history cannot be read: {e}")),
    }
}

/// The body of an acknowledgement: an object (or nothing) with only the `allowed` keys; `comment` bounded.
#[allow(clippy::result_large_err)]
fn ack_body(body: &Bytes, allowed: &[&str]) -> Result<serde_json::Map<String, Value>, Response> {
    if body.is_empty() {
        return Ok(serde_json::Map::new());
    }
    let Value::Object(map) = json_body(body)? else { return Err(bad(&["body"], "the body must be an object")) };
    if let Some(k) = map.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(bad(&["body", k], "Extra inputs are not permitted"));
    }
    match map.get("comment") {
        None | Some(Value::Null) => {}
        Some(Value::String(c)) if c.chars().count() <= MAX_COMMENT => {}
        Some(_) => return Err(bad(&["body", "comment"], format!("a text of at most {MAX_COMMENT} characters"))),
    }
    Ok(map)
}

fn actor(principal: Option<Extension<Principal>>, caller: Option<Extension<Caller>>) -> Actor {
    let (who, role) =
        principal.map_or(("unknown".to_string(), "viewer"), |Extension(p)| (p.name, crate::role_name(p.role)));
    let via = caller.map_or("api", |Extension(c)| c.via);
    Actor { who, role: role.into(), via: via.into() }
}

fn ack_failure(f: AckFailure) -> Response {
    let code = match f {
        AckFailure::NotFound(_) => StatusCode::NOT_FOUND,
        AckFailure::Refused(_) => StatusCode::CONFLICT,
        AckFailure::Audit(_) => StatusCode::SERVICE_UNAVAILABLE,
        AckFailure::Store(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    detail(code, f.to_string())
}

fn record_audit(log: &AuditLog, actor: &Actor, action: &str, target: &str, what: Value) -> Result<(), String> {
    let entry = Change { action: action.into(), target: target.into(), detail: Some(what), ..Default::default() };
    log.record(actor, &entry).map(drop).map_err(|e| e.to_string())
}

/// `POST /api/v1/alarms/{key}/ack`, body `{"comment"?, "occurrence"?}`.
async fn ack(
    Extension(view): Extension<PreviewView>,
    Extension(audit): Extension<Arc<AuditLog>>,
    principal: Option<Extension<Principal>>,
    caller: Option<Extension<Caller>>,
    Path(key): Path<String>,
    body: Bytes,
) -> Response {
    let s = match service(&view) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let map = match ack_body(&body, &["comment", "occurrence"]) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let occurrence = match map.get("occurrence") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_u64() {
            Some(n) => Some(n),
            None => return bad(&["body", "occurrence"], "Input should be a whole number"),
        },
    };
    let comment = map.get("comment").and_then(Value::as_str).map(str::to_string);
    let actor = actor(principal, caller);
    let done = tokio::task::spawn_blocking(move || {
        s.ack(&key, occurrence, &actor.who, comment.as_deref(), Now::real(), |r| {
            let what = json!({"tag": r.tag, "state": r.state.as_str(), "occurrence": r.occurrence,
                              "severity": r.severity, "comment": comment});
            record_audit(&audit, &actor, "alarm.ack", &r.key, what)
        })
    })
    .await;
    match done {
        Ok(Ok(r)) => Json(r.to_json()).into_response(),
        Ok(Err(f)) => ack_failure(f),
        Err(e) => detail(StatusCode::INTERNAL_SERVER_ERROR, format!("the acknowledgement failed: {e}")),
    }
}

/// `POST /api/v1/alarms/ack-all`, body `{"comment"?, "min_severity"?, "alarm"?, "tag"?}`.
async fn ack_all(
    Extension(view): Extension<PreviewView>,
    Extension(audit): Extension<Arc<AuditLog>>,
    principal: Option<Extension<Principal>>,
    caller: Option<Extension<Caller>>,
    body: Bytes,
) -> Response {
    let s = match service(&view) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let map = match ack_body(&body, &["comment", "min_severity", "alarm", "tag"]) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let min_severity = match map.get("min_severity") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_i64().filter(|n| (1..=1000).contains(n)) {
            Some(n) => Some(n),
            None => return bad(&["body", "min_severity"], "Input should be a whole number between 1 and 1000"),
        },
    };
    let mut strings = [None, None];
    for (slot, name) in strings.iter_mut().zip(["alarm", "tag"]) {
        *slot = match map.get(name) {
            None | Some(Value::Null) => None,
            Some(Value::String(v)) => Some(v.clone()).filter(|v| !v.is_empty()),
            Some(_) => return bad(&["body", name], "Input should be a text"),
        };
    }
    let [alarm, tag] = strings;
    let filter = Filter { states: Vec::new(), min_severity, alarm, tag };
    let comment = map.get("comment").and_then(Value::as_str).map(str::to_string);
    let actor = actor(principal, caller);
    let done = tokio::task::spawn_blocking(move || {
        s.ack_all(&filter, &actor.who, comment.as_deref(), Now::real(), |records| {
            let alarms: Vec<Value> =
                records.iter().map(|r| json!({"key": r.key, "occurrence": r.occurrence})).collect();
            let what = json!({"alarms": alarms, "comment": comment, "min_severity": filter.min_severity,
                              "alarm": filter.alarm, "tag": filter.tag});
            record_audit(&audit, &actor, "alarm.ack_all", "*", what)
        })
    })
    .await;
    match done {
        Ok(Ok(records)) => {
            let keys: Vec<&str> = records.iter().map(|r| r.key.as_str()).collect();
            Json(json!({"acknowledged": keys.len(), "keys": keys})).into_response()
        }
        Ok(Err(f)) => ack_failure(f),
        Err(e) => detail(StatusCode::INTERNAL_SERVER_ERROR, format!("the acknowledgement failed: {e}")),
    }
}

// ------------------------------------------------------------------------------------------------- definitions

async fn definitions(State(r): State<Reader>) -> Response {
    crate::off_runtime(move || match reader(&r) {
        Ok(rd) => opentag_core::config::alarm_edit::read_alarms(rd.dir()).map_or_else(write_failure, with_rev),
        Err(e) => e,
    })
    .await
}

async fn definition(State(r): State<Reader>, Path(id): Path<String>) -> Response {
    crate::off_runtime(move || {
        let rd = match reader(&r) {
            Ok(rd) => rd,
            Err(e) => return e,
        };
        match read_one::<AlarmSpec>(rd.dir(), &id) {
            Ok(Some((revision, alarm))) => {
                let mut resp = Json(alarm).into_response();
                if let Ok(v) = HeaderValue::from_str(&format!("\"{revision}\"")) {
                    resp.headers_mut().insert(header::ETAG, v);
                }
                resp
            }
            Ok(None) => detail(StatusCode::NOT_FOUND, format!("no alarm {id:?}")),
            Err(f) => write_failure(f),
        }
    })
    .await
}

async fn create(
    Extension(w): Extension<Writes>,
    Extension(audit): Extension<Arc<AuditLog>>,
    principal: Option<Extension<Principal>>,
    caller: Option<Extension<Caller>>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Response {
    let body = match json_body(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let id = body.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
    let mut resp = run_write(&w, audit, principal, caller, &headers, StatusCode::CREATED, move |w, a, who, im| {
        w.create_item::<AlarmSpec>(a, who, &body, im)
    })
    .await;
    if resp.status() == StatusCode::CREATED {
        if let Ok(v) = HeaderValue::from_str(&format!("/api/v1/alarms/definitions/{id}")) {
            resp.headers_mut().insert(header::LOCATION, v);
        }
    }
    resp
}

async fn replace(
    Extension(w): Extension<Writes>,
    Extension(audit): Extension<Arc<AuditLog>>,
    principal: Option<Extension<Principal>>,
    caller: Option<Extension<Caller>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let body = match json_body(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    run_write(&w, audit, principal, caller, &headers, StatusCode::OK, move |w, a, who, im| {
        w.replace_item::<AlarmSpec>(a, who, &id, &body, im)
    })
    .await
}

async fn remove(
    Extension(w): Extension<Writes>,
    Extension(audit): Extension<Arc<AuditLog>>,
    principal: Option<Extension<Principal>>,
    caller: Option<Extension<Caller>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Response {
    run_write(&w, audit, principal, caller, &headers, StatusCode::OK, move |w, a, who, im| {
        w.delete_item::<AlarmSpec>(a, who, &id, im)
    })
    .await
}

pub fn routes(reader: Reader) -> Router {
    Router::new()
        .route("/api/v1/alarms", get(active))
        .route("/api/v1/alarms/history", get(history))
        .route("/api/v1/alarms/ack-all", post(ack_all))
        .route("/api/v1/alarms/{key}/ack", post(ack))
        .route("/api/v1/alarms/definitions", get(definitions).post(create))
        .route("/api/v1/alarms/definitions/{id}", get(definition).put(replace).delete(remove))
        .with_state(reader)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_acknowledgement_posts_are_open_to_an_operator() {
        for path in ["/api/v1/alarms/ack-all", "/api/v1/alarms/level:hi/ack"] {
            assert!(is_ack_path(&Method::POST, path), "{path}");
            assert!(!is_ack_path(&Method::DELETE, path), "{path}");
        }
        for path in [
            "/api/v1/alarms",
            "/api/v1/alarms/definitions",
            "/api/v1/alarms/definitions/ack",
            "/api/v1/alarms/definitions/x/ack",
            "/api/v1/alarms//ack",
            "/api/v1/streams/x/ack",
            "/api/v1/reload",
        ] {
            assert!(!is_ack_path(&Method::POST, path), "{path}");
        }
    }
}
