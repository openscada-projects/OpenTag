//! The store-and-forward outboxes (plan 11, SAF-14 and SAF-16): what every durable agent's outbox holds, and the
//! admin actions on it.
//!
//! - `GET /api/v1/outboxes` (any token): one entry per agent: backlog (messages, bytes, oldest age), capacity, the
//!   disk reserve, drops, and `state` (`ok`, `paused`, `disk_low`, `degraded`).
//! - `GET /api/v1/north/{agent}/outbox` (any token): one of them.
//! - `POST /api/v1/north/{agent}/outbox/pause` and `/resume` (admin, audited): hold back forwarding, or let it go on;
//!   the outbox keeps queueing. A pause lasts until a resume or a restart.
//! - `POST /api/v1/north/{agent}/outbox/purge` (admin, audited): delete the queue. The caller says how many messages
//!   it saw in `If-Match` (428 without it, 412 when the count has changed), so a purge cannot take messages the
//!   operator never looked at. The audit record is written first; if it cannot be, nothing is deleted.
//!
//! Admin only is the one rule of every non-GET route (an operator or viewer token gets 403 before the handler runs).

use std::sync::Arc;

use axum::extract::Path;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde_json::{json, Value};

use opentag_core::config::audit::{Actor, AuditLog, Change};

use crate::config_api::{detail, PreviewView};
use crate::{Caller, OutboxFailure, OutboxOp, Principal};

async fn list(Extension(view): Extension<PreviewView>) -> Response {
    Json(view.0.outboxes()).into_response()
}

async fn one(Extension(view): Extension<PreviewView>, Path(agent): Path<String>) -> Response {
    match view.0.outbox(&agent) {
        Some(body) => Json(body).into_response(),
        None => detail(StatusCode::NOT_FOUND, format!("no outbox for the agent {agent:?}")),
    }
}

/// The count of an `If-Match` header: `"12"`, `12` or `W/"12"`.
fn if_match_count(headers: &HeaderMap) -> Result<u64, Box<Response>> {
    let Some(v) = headers.get(header::IF_MATCH) else {
        return Err(Box::new(detail(
            StatusCode::PRECONDITION_REQUIRED,
            "a purge needs If-Match: the number of queued messages you saw (GET /api/v1/north/{agent}/outbox)",
        )));
    };
    let text = v.to_str().unwrap_or("").trim();
    let text = text.strip_prefix("W/").unwrap_or(text).trim_matches('"');
    text.parse::<u64>().map_err(|_| {
        Box::new(detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("If-Match must be the number of queued messages, not {text:?}"),
        ))
    })
}

fn actor(principal: Option<Extension<Principal>>, caller: Option<Extension<Caller>>) -> Actor {
    let (who, role) =
        principal.map_or(("unknown".to_string(), "viewer"), |Extension(p)| (p.name, crate::role_name(p.role)));
    let via = caller.map_or("api", |Extension(c)| c.via);
    Actor { who, role: role.into(), via: via.into() }
}

fn failure(f: OutboxFailure) -> Response {
    match f {
        OutboxFailure::NotFound => detail(StatusCode::NOT_FOUND, "no such outbox"),
        OutboxFailure::Changed { current } => (
            StatusCode::PRECONDITION_FAILED,
            Json(
                json!({"detail": format!("the outbox holds {current} messages now, not the number you saw: look again"),
                        "messages": current}),
            ),
        )
            .into_response(),
        OutboxFailure::Unavailable(why) => detail(StatusCode::CONFLICT, why),
        OutboxFailure::Audit(why) => {
            detail(StatusCode::SERVICE_UNAVAILABLE, format!("the audit log cannot be written, nothing was done: {why}"))
        }
        OutboxFailure::Failed(why) => detail(StatusCode::INTERNAL_SERVER_ERROR, why),
    }
}

async fn act(
    view: Arc<dyn crate::EngineView>,
    audit: Arc<AuditLog>,
    who: Actor,
    agent: String,
    op: OutboxOp,
) -> Response {
    let done = tokio::task::spawn_blocking(move || {
        let target = agent.clone();
        let action = format!("outbox.{}", op.name());
        let mut record = |what: &Value| -> Result<(), String> {
            let entry = Change {
                action: action.clone(),
                target: target.clone(),
                detail: Some(what.clone()),
                ..Default::default()
            };
            audit.record(&who, &entry).map(drop).map_err(|e| e.to_string())
        };
        view.outbox_control(&agent, &op, &mut record)
    })
    .await;
    match done {
        Ok(Ok(body)) => Json(body).into_response(),
        Ok(Err(f)) => failure(f),
        Err(e) => detail(StatusCode::INTERNAL_SERVER_ERROR, format!("the outbox action failed: {e}")),
    }
}

async fn pause(
    Extension(view): Extension<PreviewView>,
    Extension(audit): Extension<Arc<AuditLog>>,
    principal: Option<Extension<Principal>>,
    caller: Option<Extension<Caller>>,
    Path(agent): Path<String>,
) -> Response {
    act(view.0, audit, actor(principal, caller), agent, OutboxOp::Pause).await
}

async fn resume(
    Extension(view): Extension<PreviewView>,
    Extension(audit): Extension<Arc<AuditLog>>,
    principal: Option<Extension<Principal>>,
    caller: Option<Extension<Caller>>,
    Path(agent): Path<String>,
) -> Response {
    act(view.0, audit, actor(principal, caller), agent, OutboxOp::Resume).await
}

async fn purge(
    Extension(view): Extension<PreviewView>,
    Extension(audit): Extension<Arc<AuditLog>>,
    principal: Option<Extension<Principal>>,
    caller: Option<Extension<Caller>>,
    headers: HeaderMap,
    Path(agent): Path<String>,
) -> Response {
    let expect = match if_match_count(&headers) {
        Ok(n) => n,
        Err(r) => return *r,
    };
    act(view.0, audit, actor(principal, caller), agent, OutboxOp::Purge { expect }).await
}

pub fn routes() -> Router {
    Router::new()
        .route("/api/v1/outboxes", get(list))
        .route("/api/v1/north/{agent}/outbox", get(one))
        .route("/api/v1/north/{agent}/outbox/pause", post(pause))
        .route("/api/v1/north/{agent}/outbox/resume", post(resume))
        .route("/api/v1/north/{agent}/outbox/purge", post(purge))
}
