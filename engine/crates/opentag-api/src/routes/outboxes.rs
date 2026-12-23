//! The outboxes in which the agents of the north side keep what is not delivered yet (plan 11, SAF-14, SAF-16):
//! `/api/v1/outboxes`, and one of them at `/api/v1/north/{agent}/outbox`.
//!
//! An outbox says how much waits (messages, bytes, the oldest), how much fits, what was dropped, and its `state`: `ok`,
//! `paused`, `disk_low` or `degraded`. Paused, it keeps what comes and sends nothing, until a resume or a restart.

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use serde_json::json;

use crate::answer::{self, Answer, Problem};
use crate::extract::{not_recorded, Act};
use crate::state::App;
use crate::view::{OutboxFailure, OutboxOp};
use crate::work::blocking;

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/v1/outboxes", get(list))
        .route("/api/v1/north/{agent}/outbox", get(one))
        .route("/api/v1/north/{agent}/outbox/pause", post(pause))
        .route("/api/v1/north/{agent}/outbox/resume", post(resume))
        .route("/api/v1/north/{agent}/outbox/purge", post(purge))
}

async fn list(State(app): State<App>) -> Answer {
    answer::json(blocking("the read of the outboxes", move || app.view.outboxes()).await?)
}

async fn one(State(app): State<App>, Path(agent): Path<String>) -> Answer {
    let none = Problem::new(StatusCode::NOT_FOUND, format!("no outbox for the agent {agent:?}"));
    let found = blocking("the read of the outbox", move || app.view.outbox(&agent)).await?;
    answer::json(found.ok_or(none)?)
}

impl From<OutboxFailure> for Problem {
    fn from(failure: OutboxFailure) -> Self {
        match failure {
            OutboxFailure::NotFound => Self::new(StatusCode::NOT_FOUND, "no such outbox"),
            OutboxFailure::Changed { current } => {
                let text = format!("the outbox holds {current} messages now, not the number you saw: look again");
                Self::with_body(StatusCode::PRECONDITION_FAILED, json!({"detail": text, "messages": current}))
            }
            OutboxFailure::Unavailable(why) => Self::new(StatusCode::CONFLICT, why),
            OutboxFailure::Audit(why) => not_recorded(&why),
            OutboxFailure::Failed(why) => Self::new(StatusCode::INTERNAL_SERVER_ERROR, why),
        }
    }
}

async fn control(act: Act, agent: String, op: OutboxOp) -> Answer {
    let action = format!("outbox.{}", op.name());
    act.run("the outbox action", action, agent, move |engine, agent, record| engine.outbox_control(agent, &op, record))
        .await
}

async fn pause(Path(agent): Path<String>, act: Act) -> Answer {
    control(act, agent, OutboxOp::Pause).await
}

async fn resume(Path(agent): Path<String>, act: Act) -> Answer {
    control(act, agent, OutboxOp::Resume).await
}

/// Delete what waits. `If-Match` is how many messages the caller has seen waiting: 412 when it is another number now, so
/// nobody deletes what they have not seen.
async fn purge(Path(agent): Path<String>, headers: HeaderMap, act: Act) -> Answer {
    let expect = messages_seen(&headers)?;
    control(act, agent, OutboxOp::Purge { expect }).await
}

/// The number in `If-Match`: `"12"`, `12` or `W/"12"`.
fn messages_seen(headers: &HeaderMap) -> Result<u64, Problem> {
    let Some(value) = headers.get(header::IF_MATCH) else {
        return Err(Problem::new(
            StatusCode::PRECONDITION_REQUIRED,
            "a purge needs If-Match: the number of queued messages you saw (GET /api/v1/north/{agent}/outbox)",
        ));
    };
    let text = value.to_str().unwrap_or("").trim();
    let text = text.strip_prefix("W/").unwrap_or(text).trim_matches('"');
    text.parse().map_err(|_| {
        let text = format!("If-Match must be the number of queued messages, not {text:?}");
        Problem::new(StatusCode::UNPROCESSABLE_ENTITY, text)
    })
}
