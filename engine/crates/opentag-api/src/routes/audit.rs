//! `/api/v1/audit`: who changed what, the newest first.

use axum::extract::State;
use axum::routing::get;
use axum::Router;
use serde_json::json;

use opentag_core::config::audit::AuditFilter;

use crate::answer::{self, Answer};
use crate::params::Params;
use crate::state::App;
use crate::work::blocking;

pub(crate) fn routes() -> Router<App> {
    Router::new().route("/api/v1/audit", get(list))
}

/// `?limit=&offset=&action=&who=&target=`.
async fn list(State(app): State<App>, params: Params) -> Answer {
    let limit = params.int("limit", 1..=1000)?.unwrap_or(100);
    let offset = params.int("offset", 0..=usize::MAX)?.unwrap_or(0);
    let of = |name| params.text(name).map(str::to_string);
    let filter = AuditFilter { action: of("action"), who: of("who"), target: of("target"), hidden: &[] };
    let entries = blocking("the read of the audit log", move || app.audit.tail(limit, offset, &filter)).await?;
    answer::json(json!({"entries": entries, "limit": limit, "offset": offset}))
}
