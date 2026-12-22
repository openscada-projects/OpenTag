//! The write routes (RFC 0002 phase 1, `writes` feature only): `/api/v1/writes`. The routes exist in a build with
//! the feature; whether they do anything is the node's `writes.enabled`, the kill switch, the device and tag
//! grants and the roles, all decided by the pipeline in `opentag-core::writes`. There is **no route that turns
//! writes on** (RFC 0002 §13): `POST /api/v1/writes/off` is the kill switch, and only the node can undo it.
//!
//! Roles: an `operator` or an `admin` token may request, confirm, cancel and list; the second person of a
//! two-person write is any other principal with a write role for the tag; maintenance windows are admin only. A
//! `viewer` may read `GET /api/v1/writes/status`, nothing else. Request bodies are JSON; a request carries an
//! `Idempotency-Key` and a `Date` header (RFC 9110 date, within 60 s of the node).

#![allow(clippy::result_large_err)] // the Err is the response itself, built once per request

use std::sync::Arc;

use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use opentag_core::writes::service::{NewRequest, Principal as WriteWho, WriteService};
use opentag_core::writes::{Code, Refusal};
use serde_json::{json, Value};
use std::collections::HashMap;

use crate::{role_name, Principal, Role};

/// The address the guard saw the request come from.
#[derive(Debug, Clone)]
pub struct ClientAddr(pub String);

type Svc = Extension<Arc<WriteService>>;

pub fn routes(svc: Arc<WriteService>) -> Router {
    Router::new()
        .route("/api/v1/writes", get(list))
        .route("/api/v1/writes/status", get(status))
        .route("/api/v1/writes/request", post(request))
        .route("/api/v1/writes/off", post(off))
        .route("/api/v1/writes/maintenance", post(maintenance_open))
        .route("/api/v1/writes/maintenance/close", post(maintenance_close))
        .route("/api/v1/writes/{id}", get(one))
        .route("/api/v1/writes/{id}/confirm", post(confirm))
        .route("/api/v1/writes/{id}/approve", post(approve))
        .route("/api/v1/writes/{id}/cancel", post(cancel))
        .layer(Extension(svc))
}

/// True for the paths an `operator` token may POST to (the guard asks).
pub fn is_write_path(path: &str) -> bool {
    path == "/api/v1/writes" || path.starts_with("/api/v1/writes/")
}

fn refusal(r: Refusal) -> Response {
    let status = StatusCode::from_u16(r.code.http_status()).unwrap_or(StatusCode::UNPROCESSABLE_ENTITY);
    (status, Json(json!({"detail": r.message, "reason": r.code.as_str()}))).into_response()
}

fn detail(code: StatusCode, text: impl Into<String>) -> Response {
    (code, Json(json!({"detail": text.into()}))).into_response()
}

fn who(p: &Option<Extension<Principal>>, client: &Option<Extension<ClientAddr>>) -> Option<WriteWho> {
    let Extension(p) = p.as_ref()?;
    Some(WriteWho {
        name: p.name.clone(),
        role: role_name(p.role).to_string(),
        client: client.as_ref().map_or_else(|| "unknown".into(), |Extension(c)| c.0.clone()),
    })
}

fn writer(p: &Option<Extension<Principal>>) -> Result<(), Response> {
    match p.as_ref().map(|Extension(p)| p.role) {
        Some(Role::Operator | Role::Admin) => Ok(()),
        _ => Err(refusal(Refusal::new(Code::Role, "this route needs an operator or admin token"))),
    }
}

fn json_body(body: &[u8]) -> Result<Value, Response> {
    serde_json::from_slice(body).map_err(|e| detail(StatusCode::UNPROCESSABLE_ENTITY, format!("invalid JSON: {e}")))
}

fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str, Response> {
    v.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| detail(StatusCode::UNPROCESSABLE_ENTITY, format!("`{key}` is required (a string)")))
}

async fn status(Extension(svc): Svc) -> Response {
    Json(svc.status()).into_response()
}

async fn list(
    Extension(svc): Svc,
    p: Option<Extension<Principal>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = writer(&p) {
        return r;
    }
    Json(json!({"items": svc.list(q.get("state").map(String::as_str))})).into_response()
}

async fn one(Extension(svc): Svc, p: Option<Extension<Principal>>, Path(id): Path<String>) -> Response {
    if let Err(r) = writer(&p) {
        return r;
    }
    match svc.get(&id) {
        Some(v) => Json(v).into_response(),
        None => detail(StatusCode::NOT_FOUND, format!("unknown write request {id:?}")),
    }
}

fn ok(v: Value) -> Response {
    let status = if v["state"] == "pending" { StatusCode::ACCEPTED } else { StatusCode::OK };
    (status, Json(v)).into_response()
}

async fn request(
    Extension(svc): Svc,
    p: Option<Extension<Principal>>,
    c: Option<Extension<ClientAddr>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = writer(&p) {
        return r;
    }
    let Some(who) = who(&p, &c) else { return refusal(Refusal::new(Code::Role, "no principal")) };
    let v = match json_body(&body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let (device, tag) = match (text(&v, "device"), text(&v, "tag")) {
        (Ok(d), Ok(t)) => (d.to_string(), t.to_string()),
        (Err(r), _) | (_, Err(r)) => return r,
    };
    let Some(value) = v.get("value").cloned() else {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, "`value` is required");
    };
    let header = |name: &str| headers.get(name).and_then(|h| h.to_str().ok()).map(str::trim).unwrap_or("");
    let client_time = match client_time(&headers) {
        Ok(t) => t,
        Err(r) => return refusal(r),
    };
    let req = NewRequest { device, tag, value, idempotency_key: header("idempotency-key").to_string(), client_time };
    match svc.request(&who, req).await {
        Ok(v) => ok(v),
        Err(r) => refusal(r),
    }
}

/// The request's own time, for the replay window: the `Date` header, or `X-Request-Date` when a client cannot set `Date`
/// (a browser drops it: `Date` is a forbidden header name for `fetch`). Same format (RFC 9110). If both are present they
/// must be the same instant; the node still refuses a time more than 60 s from its own.
fn client_time(headers: &HeaderMap) -> Result<DateTime<Utc>, Refusal> {
    let parse = |name: &str| -> Result<Option<DateTime<Utc>>, Refusal> {
        let Some(v) = headers.get(name).and_then(|h| h.to_str().ok()).map(str::trim).filter(|v| !v.is_empty()) else {
            return Ok(None);
        };
        DateTime::parse_from_rfc2822(v).map(|t| Some(t.with_timezone(&Utc))).map_err(|_| {
            Refusal::new(
                Code::BadRequest,
                format!("the {name} header is not an RFC 9110 date, for example `Tue, 01 Dec 2026 10:00:00 GMT`"),
            )
        })
    };
    match (parse("date")?, parse("x-request-date")?) {
        (Some(a), Some(b)) if a != b => {
            Err(Refusal::new(Code::BadRequest, "the Date and X-Request-Date headers are different times; send one of them"))
        }
        (Some(t), _) | (None, Some(t)) => Ok(t),
        (None, None) => Err(Refusal::new(
            Code::BadRequest,
            "the Date header (or X-Request-Date, for a browser) is required (RFC 9110, for example `Date: Tue, 01 Dec 2026 10:00:00 GMT`)",
        )),
    }
}

async fn confirm(
    Extension(svc): Svc,
    p: Option<Extension<Principal>>,
    c: Option<Extension<ClientAddr>>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = writer(&p) {
        return r;
    }
    let Some(who) = who(&p, &c) else { return refusal(Refusal::new(Code::Role, "no principal")) };
    let v = match json_body(&body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let token = match text(&v, "token") {
        Ok(t) => t.to_string(),
        Err(r) => return r,
    };
    let Some(value) = v.get("value") else {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, "`value` is required (typed again)");
    };
    match svc.confirm(&who, &id, &token, value).await {
        Ok(v) => ok(v),
        Err(r) => refusal(r),
    }
}

async fn approve(
    Extension(svc): Svc,
    p: Option<Extension<Principal>>,
    c: Option<Extension<ClientAddr>>,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = writer(&p) {
        return r;
    }
    let Some(who) = who(&p, &c) else { return refusal(Refusal::new(Code::Role, "no principal")) };
    match svc.approve(&who, &id).await {
        Ok(v) => ok(v),
        Err(r) => refusal(r),
    }
}

async fn cancel(
    Extension(svc): Svc,
    p: Option<Extension<Principal>>,
    c: Option<Extension<ClientAddr>>,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = writer(&p) {
        return r;
    }
    let Some(who) = who(&p, &c) else { return refusal(Refusal::new(Code::Role, "no principal")) };
    match svc.cancel(&who, &id) {
        Ok(v) => Json(v).into_response(),
        Err(r) => refusal(r),
    }
}

/// The kill switch: any principal that can write, or an admin.
async fn off(
    Extension(svc): Svc,
    p: Option<Extension<Principal>>,
    c: Option<Extension<ClientAddr>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = writer(&p) {
        return r;
    }
    let Some(who) = who(&p, &c) else { return refusal(Refusal::new(Code::Role, "no principal")) };
    let reason = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v.get("reason").and_then(Value::as_str).map(str::to_string))
        .filter(|r| !r.trim().is_empty())
        .unwrap_or_else(|| "kill switch through the API".into());
    match svc.kill(&who, &reason) {
        Ok(v) => Json(v).into_response(),
        Err(r) => refusal(r),
    }
}

async fn maintenance_open(
    Extension(svc): Svc,
    p: Option<Extension<Principal>>,
    c: Option<Extension<ClientAddr>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = writer(&p) {
        return r;
    }
    let Some(who) = who(&p, &c) else { return refusal(Refusal::new(Code::Role, "no principal")) };
    let v = match json_body(&body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let (device, reason) = match (text(&v, "device"), text(&v, "reason")) {
        (Ok(d), Ok(r)) => (d.to_string(), r.to_string()),
        (Err(r), _) | (_, Err(r)) => return r,
    };
    let Some(hours) = v.get("hours").and_then(Value::as_f64) else {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, "`hours` is required (a number, at most 8)");
    };
    match svc.open_window(&who, &device, hours, &reason) {
        Ok(v) => Json(v).into_response(),
        Err(r) => refusal(r),
    }
}

async fn maintenance_close(
    Extension(svc): Svc,
    p: Option<Extension<Principal>>,
    c: Option<Extension<ClientAddr>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = writer(&p) {
        return r;
    }
    let Some(who) = who(&p, &c) else { return refusal(Refusal::new(Code::Role, "no principal")) };
    let v = match json_body(&body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let device = match text(&v, "device") {
        Ok(d) => d.to_string(),
        Err(r) => return r,
    };
    match svc.close_window(&who, &device) {
        Ok(v) => Json(v).into_response(),
        Err(r) => refusal(r),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
        }
        m
    }

    #[test]
    fn the_request_time_comes_from_date_or_x_request_date() {
        let a = "Tue, 01 Dec 2026 10:00:00 GMT";
        let want = DateTime::parse_from_rfc2822(a).unwrap().with_timezone(&Utc);
        assert_eq!(client_time(&h(&[("date", a)])).unwrap(), want);
        assert_eq!(client_time(&h(&[("x-request-date", a)])).unwrap(), want, "a browser cannot set Date");
        assert_eq!(client_time(&h(&[("date", a), ("x-request-date", a)])).unwrap(), want);
        // another spelling of the same instant agrees
        assert!(client_time(&h(&[("date", a), ("x-request-date", "Tue, 01 Dec 2026 11:00:00 +0100")])).is_ok());
        assert_eq!(
            client_time(&h(&[("date", a), ("x-request-date", "Tue, 01 Dec 2026 10:00:01 GMT")])).unwrap_err().code,
            Code::BadRequest
        );
        for none in [h(&[]), h(&[("date", "")]), h(&[("x-request-date", "  ")])] {
            let e = client_time(&none).unwrap_err();
            assert_eq!(e.code, Code::BadRequest);
            assert!(e.message.contains("X-Request-Date"), "{}", e.message);
        }
        assert_eq!(client_time(&h(&[("x-request-date", "yesterday")])).unwrap_err().code, Code::BadRequest);
        assert_eq!(client_time(&h(&[("date", a), ("x-request-date", "nonsense")])).unwrap_err().code, Code::BadRequest);
    }
}
