//! `/api/v1/logger` (docs/spec/data-logger.md section 8): the log groups of a project v2 (read with any token, changed
//! with an admin token and `If-Match`, as the alarm definitions are), the node's destinations (read only: where data
//! may go is a node setting that no route can change), the status of the running logger and the backlog of a
//! destination. Nothing here reaches a device: the logger reads the tag store.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde_json::{json, Value};

use opentag_core::config::audit::AuditLog;
use opentag_core::config::list_edit::{read_list, read_one};
use opentag_core::config::logger::LogGroup;

use crate::config_api::{detail, json_body, reader, run_write, with_rev, write_failure, PreviewView, Reader, Writes};
use crate::{Caller, Principal};

/// The most firings one backlog answer lists.
const MAX_BACKLOG: usize = 500;
const DEFAULT_BACKLOG: usize = 50;

async fn status(Extension(view): Extension<PreviewView>) -> Response {
    Json(view.0.logger_status()).into_response()
}

async fn destinations(State(r): State<Reader>, Extension(view): Extension<PreviewView>) -> Response {
    crate::off_runtime(move || {
        let rd = match reader(&r) {
            Ok(rd) => rd,
            Err(e) => return e,
        };
        let mut body = match opentag_core::config::logger_edit::read_destinations(rd.dir()) {
            Ok(b) => b,
            Err(f) => return write_failure(f),
        };
        // join the running state (connected, queued) to the configured destinations
        let running = view.0.logger_status();
        let live: HashMap<&str, &Value> = running["destinations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| Some((d["name"].as_str()?, d)))
            .collect();
        if let Some(items) = body["destinations"].as_array_mut() {
            for item in items {
                let state = item["name"].as_str().and_then(|n| live.get(n)).map(|d| (*d).clone());
                item["running"] = json!(state.is_some());
                item["status"] = state.unwrap_or(Value::Null);
            }
        }
        with_rev(body)
    })
    .await
}

async fn backlog(
    Extension(view): Extension<PreviewView>,
    Path(name): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> Response {
    let limit = match p.get("limit").filter(|v| !v.is_empty()) {
        None => DEFAULT_BACKLOG,
        Some(v) => match v.parse::<usize>() {
            Ok(n) if (1..=MAX_BACKLOG).contains(&n) => n,
            _ => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({"detail": [{"loc": ["query", "limit"], "type": "value_error",
                                             "msg": format!("Input should be a whole number between 1 and {MAX_BACKLOG}")}]})),
                )
                    .into_response()
            }
        },
    };
    let view = view.0;
    let found = tokio::task::spawn_blocking(move || view.logger_backlog(&name, limit).ok_or(name)).await;
    match found {
        Ok(Ok(body)) => Json(body).into_response(),
        Ok(Err(name)) => detail(StatusCode::NOT_FOUND, format!("the running logger has no destination {name:?}")),
        Err(e) => detail(StatusCode::INTERNAL_SERVER_ERROR, format!("the backlog cannot be read: {e}")),
    }
}

// ------------------------------------------------------------------------------------------------------ groups

async fn groups(State(r): State<Reader>) -> Response {
    crate::off_runtime(move || match reader(&r) {
        Ok(rd) => read_list::<LogGroup>(rd.dir()).map_or_else(write_failure, with_rev),
        Err(e) => e,
    })
    .await
}

async fn group(State(r): State<Reader>, Path(id): Path<String>) -> Response {
    crate::off_runtime(move || {
        let rd = match reader(&r) {
            Ok(rd) => rd,
            Err(e) => return e,
        };
        match read_one::<LogGroup>(rd.dir(), &id) {
            Ok(Some((revision, group))) => {
                let mut resp = Json(group).into_response();
                if let Ok(v) = HeaderValue::from_str(&format!("\"{revision}\"")) {
                    resp.headers_mut().insert(header::ETAG, v);
                }
                resp
            }
            Ok(None) => detail(StatusCode::NOT_FOUND, format!("no log group {id:?}")),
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
        w.create_item::<LogGroup>(a, who, &body, im)
    })
    .await;
    if resp.status() == StatusCode::CREATED {
        if let Ok(v) = HeaderValue::from_str(&format!("/api/v1/logger/groups/{id}")) {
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
        w.replace_item::<LogGroup>(a, who, &id, &body, im)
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
        w.delete_item::<LogGroup>(a, who, &id, im)
    })
    .await
}

pub fn routes(reader: Reader) -> Router {
    Router::new()
        .route("/api/v1/logger/status", get(status))
        .route("/api/v1/logger/destinations", get(destinations))
        .route("/api/v1/logger/destinations/{name}/backlog", get(backlog))
        .route("/api/v1/logger/groups", get(groups).post(create))
        .route("/api/v1/logger/groups/{id}", get(group).put(replace).delete(remove))
        .with_state(reader)
}
