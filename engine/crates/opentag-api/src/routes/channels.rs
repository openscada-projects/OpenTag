//! `/api/v1/channels`: the channels of the project, the devices of one, and the search for more ([`discover`]).

use axum::extract::{Path, State};
use axum::routing::get;
use axum::Router;

use opentag_core::config::reader::CHANNEL_SORT;

use crate::answer::{self, Answer};
use crate::extract::{Edit, JsonBody};
use crate::params::Params;
use crate::state::App;
use crate::work::off_runtime;

mod discover;

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/v1/channels", get(list).post(create))
        .route("/api/v1/channels/{channel}", get(one).patch(change).delete(remove))
        .route("/api/v1/channels/{channel}/devices", get(devices).post(create_device))
        .route(
            "/api/v1/channels/{channel}/discover",
            get(discover::state).post(discover::start).delete(discover::cancel),
        )
}

async fn list(State(app): State<App>, params: Params) -> Answer {
    off_runtime(move || {
        let reader = app.reader()?;
        let query = params.collection()?;
        let mut found = reader.list_channels()?;
        answer::page("channels", found["channels"].take(), &found["revision"], &query, &CHANNEL_SORT)
    })
    .await
}

async fn one(State(app): State<App>, Path(name): Path<String>) -> Answer {
    off_runtime(move || answer::revised(app.reader()?.get_channel(&name)?)).await
}

async fn create(edit: Edit, JsonBody(body): JsonBody) -> Answer {
    edit.create(move |writer, audit, actor, if_match| writer.create_channel(audit, actor, &body, if_match)).await
}

async fn change(Path(name): Path<String>, edit: Edit, JsonBody(body): JsonBody) -> Answer {
    edit.make(move |writer, audit, actor, if_match| writer.update_channel(audit, actor, &name, &body, if_match)).await
}

async fn remove(Path(name): Path<String>, edit: Edit) -> Answer {
    edit.make(move |writer, audit, actor, if_match| writer.delete_channel(audit, actor, &name, if_match)).await
}

async fn devices(State(app): State<App>, Path(name): Path<String>) -> Answer {
    off_runtime(move || {
        let reader = app.reader()?;
        reader.get_channel(&name)?;
        answer::revised(reader.list_devices(Some(&name))?)
    })
    .await
}

async fn create_device(Path(channel): Path<String>, edit: Edit, JsonBody(body): JsonBody) -> Answer {
    edit.create(move |writer, audit, actor, if_match| writer.create_device(audit, actor, &channel, &body, if_match))
        .await
}
