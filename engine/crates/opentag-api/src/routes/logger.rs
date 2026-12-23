//! `/api/v1/logger` (docs/spec/data-logger.md section 8): the log groups of the project, the destinations of the node,
//! and how the running logger does. Where data may go is for the node to say (`node.yaml`): no route changes a
//! destination.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

use opentag_core::config::logger::LogGroup;
use opentag_core::config::logger_edit::read_destinations;

use crate::answer::{self, Answer, Problem};
use crate::params::Params;
use crate::state::App;
use crate::work::{blocking, off_runtime};

use super::lists;

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/v1/logger/groups", get(lists::all::<LogGroup>).post(lists::create::<LogGroup>))
        .route(
            "/api/v1/logger/groups/{id}",
            get(lists::one::<LogGroup>).put(lists::replace::<LogGroup>).delete(lists::remove::<LogGroup>),
        )
        .route("/api/v1/logger/status", get(status))
        .route("/api/v1/logger/destinations", get(destinations))
        .route("/api/v1/logger/destinations/{name}/backlog", get(backlog))
}

async fn status(State(app): State<App>) -> Answer {
    answer::json(app.view.logger_status())
}

/// The destinations of the configuration, each with its `status` in the running logger (`null`: it is not `running`).
async fn destinations(State(app): State<App>) -> Answer {
    off_runtime(move || {
        let mut body = read_destinations(app.reader()?.dir())?;
        let status = app.view.logger_status();
        let running = status["destinations"].as_array().into_iter().flatten();
        let running: HashMap<&str, &Value> = running.filter_map(|d| Some((d["name"].as_str()?, d))).collect();
        for destination in body["destinations"].as_array_mut().into_iter().flatten() {
            let status = destination["name"].as_str().and_then(|name| running.get(name));
            let status = status.map(|status| (*status).clone());
            destination["running"] = json!(status.is_some());
            destination["status"] = json!(status);
        }
        answer::revised(body)
    })
    .await
}

/// `?limit=` (at most 500, default 50): the firings that wait to be written to one destination.
async fn backlog(State(app): State<App>, Path(name): Path<String>, params: Params) -> Answer {
    let limit = params.number("limit", 1..=500)?.unwrap_or(50) as usize;
    let none = format!("the running logger has no destination {name:?}");
    let found = blocking("the read of the backlog", move || app.view.logger_backlog(&name, limit)).await?;
    answer::json(found.ok_or_else(|| Problem::new(StatusCode::NOT_FOUND, none))?)
}
