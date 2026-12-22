//! `/api/v1/devices`: a device in the project and as it runs.
//!
//! The id of a device is `<channel>/<device>`, so nothing below a device can have a route of its own. The handlers of
//! `/api/v1/devices/{*path}` look at the end of the path and hand over:
//!
//! - [`running`]: what the engine has of the device now (`/status`, `/values`, `/plan`, `/dynamic-tags`, `/read-once`);
//! - [`probe`]: what is asked of the device itself (`/identity`, `/browse`, `/field-check`, and a test read);
//! - [`tags`] and [`groups`]: its tags and their groups in the project.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{Method, StatusCode};
use axum::routing::{get, post};
use axum::Router;

use opentag_core::config::reader::DEVICE_SORT;

use crate::answer::{self, quoted, Answer, Problem};
use crate::extract::{Caller, Edit, JsonBody};
use crate::params::Params;
use crate::state::App;
use crate::work::off_runtime;

use super::not_yet;

mod groups;
mod probe;
pub(super) mod running;
mod tags;

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/v1/devices", get(list))
        .route("/api/v1/devices/test", post(probe::test))
        .route("/api/v1/devices/browse", post(probe::browse_unsaved))
        .route("/api/v1/devices/{*path}", get(read).post(act).put(change).patch(change).delete(change))
}

/// 404 for a device the project does not have.
pub(super) fn unknown(id: &str) -> Problem {
    Problem::new(StatusCode::NOT_FOUND, format!("unknown device {}", quoted(id)))
}

/// 404 for a device the engine does not poll.
fn not_polled(id: &str) -> Problem {
    Problem::new(StatusCode::NOT_FOUND, format!("device {} is not polled", quoted(id)))
}

/// `?channel=` and the parameters of a list.
async fn list(State(app): State<App>, params: Params) -> Answer {
    off_runtime(move || {
        let reader = app.reader()?;
        let query = params.collection()?;
        let mut found = reader.list_devices(params.get("channel"))?;
        answer::page("devices", found["devices"].take(), &found["revision"], &query, &DEVICE_SORT)
    })
    .await
}

async fn read(State(app): State<App>, Path(path): Path<String>, params: Params, caller: Caller) -> Answer {
    // first of all: a group may have the name of anything below
    if let Some((id, group)) = groups::at(&path) {
        return groups::read(app, id, group, params).await;
    }
    if let Some(id) = path.strip_suffix("/status") {
        return running::status(&app, id);
    }
    if let Some(id) = path.strip_suffix("/values") {
        return running::values(&app, id, &params);
    }
    if let Some(id) = path.strip_suffix("/plan") {
        return running::plan(&app, id);
    }
    if let Some(id) = path.strip_suffix("/dynamic-tags") {
        return running::dynamic_tags(&app, id);
    }
    if let Some(id) = path.strip_suffix("/browse") {
        return probe::browse(app, &caller, id, &params, &[]).await;
    }
    if let Some(id) = path.strip_suffix("/identity") {
        return probe::identity(&app, &caller, id, params.flag("refresh")).await;
    }
    off_runtime(move || {
        let reader = app.reader()?;
        if let Some((id, tag)) = path.rsplit_once("/tags/") {
            return answer::revised(reader.get_tag(id, tag)?);
        }
        if let Some(id) = path.strip_suffix("/tags") {
            return tags::page(reader, id, &params);
        }
        answer::revised(reader.get_device(&path)?)
    })
    .await
}

async fn act(
    State(app): State<App>,
    Path(path): Path<String>,
    params: Params,
    caller: Caller,
    edit: Edit,
    body: Bytes,
) -> Answer {
    match groups::at(&path) {
        Some((id, None)) => return groups::create(edit, id, &body).await,
        Some((_, Some(_))) => {
            return Err(Problem::new(StatusCode::METHOD_NOT_ALLOWED, "a tag group takes GET, PATCH, DELETE"))
        }
        None => {}
    }
    if let Some(id) = path.strip_suffix("/tags") {
        return tags::create(edit, id.into(), &body).await;
    }
    if let Some(id) = path.strip_suffix("/tags:generate") {
        return tags::generate(edit, id.into(), &params, &body).await;
    }
    if let Some(id) = path.strip_suffix("/browse") {
        return probe::browse(app, &caller, id, &params, &body).await;
    }
    if let Some(id) = path.strip_suffix("/field-check") {
        return probe::field_check(&app, &caller, id, &body).await;
    }
    if let Some(id) = path.strip_suffix("/read-once") {
        return running::read_once(&app, id).await;
    }
    Err(not_yet())
}

/// `PUT` replaces, `PATCH` changes some fields, `DELETE` removes.
async fn change(Path(path): Path<String>, method: Method, params: Params, edit: Edit, body: Bytes) -> Answer {
    if let Some((id, group)) = groups::at(&path) {
        return groups::change(edit, &method, id, group, &params, &body).await;
    }
    if let Some(id) = path.strip_suffix("/tags") {
        return tags::change_many(edit, &method, id.into(), &body).await;
    }
    if path.ends_with("/plan") || path.ends_with("/identity") {
        return Err(not_yet());
    }
    if let Some((id, tag)) = path.rsplit_once("/tags/") {
        return tags::change_one(edit, &method, id.into(), tag.into(), &body).await;
    }
    if method == Method::DELETE {
        return edit
            .make(move |writer, audit, actor, if_match| writer.delete_device(audit, actor, &path, if_match))
            .await;
    }
    let (body, some_fields) = (JsonBody::parse(&body)?, method == Method::PATCH);
    edit.make(move |writer, audit, actor, if_match| {
        writer.update_device(audit, actor, &path, &body, some_fields, if_match)
    })
    .await
}
