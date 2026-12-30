//! `/api/v1/connections` (RFC 0006 section 10.3): where the streams of the node can send. They are settings of the node
//! (`node.yaml`), so a standby changes its own. No name of a connection has a `_`, so `_test` is free.
//!
//! A secret goes in and never comes out: an answer says whether there is one and who keeps it. The rest is for every role, as
//! everything that can be read is (D-746).

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use serde_json::Value;

use opentag_core::config::connection_edit::{read_connection, read_connections, read_trial};

use crate::answer::{self, Answer, Problem};
use crate::extract::{Caller, Edit, JsonBody};
use crate::state::App;
use crate::work::{blocking, off_runtime};

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/v1/connections", get(all).post(create))
        .route("/api/v1/connections/{name}", get(one).put(replace).delete(remove))
        .route("/api/v1/connections/_test", post(test))
}

async fn all(State(app): State<App>) -> Answer {
    off_runtime(move || {
        let mut found = read_connections(app.reader()?.dir())?;
        found["types"] = app.view.connection_types().into();
        answer::revised(found)
    })
    .await
}

async fn one(State(app): State<App>, Path(name): Path<String>) -> Answer {
    off_runtime(move || {
        let found = read_connection(app.reader()?.dir(), &name)?;
        answer::revised(found.ok_or_else(|| Problem::new(StatusCode::NOT_FOUND, format!("no connection {name:?}")))?)
    })
    .await
}

async fn create(edit: Edit, JsonBody(body): JsonBody) -> Answer {
    let place = format!("/api/v1/connections/{}", body.get("name").and_then(Value::as_str).unwrap_or_default());
    let created =
        edit.create(move |writer, audit, actor, if_match| writer.create_connection(audit, actor, &body, if_match));
    let mut answer = created.await?;
    answer::put_header(&mut answer, header::LOCATION, &place);
    Ok(answer)
}

async fn replace(Path(name): Path<String>, edit: Edit, JsonBody(body): JsonBody) -> Answer {
    edit.make(move |writer, audit, actor, if_match| writer.replace_connection(audit, actor, &name, &body, if_match))
        .await
}

async fn remove(Path(name): Path<String>, edit: Edit) -> Answer {
    edit.make(move |writer, audit, actor, if_match| writer.delete_connection(audit, actor, &name, if_match)).await
}

/// Try the settings of the body. That a connection does not work is an answer (200 with `ok: false`) and no error.
async fn test(State(app): State<App>, caller: Caller, JsonBody(body): JsonBody) -> Answer {
    let reader = app.clone();
    let trial = move || Ok::<_, Problem>(read_trial(reader.reader()?.dir(), &body)?);
    let trial = blocking("the test of a connection", trial).await??;
    tracing::info!(who = %caller.name, kind = trial.connection.kind(), "connection.test_requested");
    let tried = app.view.test_connection(trial).await;
    answer::json(tried.map_err(|why| Problem::new(StatusCode::CONFLICT, why))?)
}
