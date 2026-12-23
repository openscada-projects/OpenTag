//! The routes older than `/api/v1`, kept for the scripts that use them: `/channels`, `/devices/{id}`,
//! `/devices/{id}/values`, `/devices/{id}/read-once`, `/reload`. New ones go under `/api/v1`.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;

use crate::answer::{self, Answer, Problem};
use crate::params::Params;
use crate::state::App;
use crate::view::ReadOnceError;
use crate::work::off_runtime;

use super::devices::{running, unknown};
use super::node;

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/channels", get(channels))
        .route("/devices/{*path}", get(device).post(read_once))
        .route("/reload", post(node::reload))
}

async fn channels(State(app): State<App>) -> Answer {
    off_runtime(move || answer::json(app.view.channels_summary())).await
}

async fn device(State(app): State<App>, Path(path): Path<String>, params: Params) -> Answer {
    if let Some(id) = path.strip_suffix("/values") {
        let values = running::values_of(&app, id, params.flag("include_system"));
        return answer::json(values.ok_or_else(|| unknown(id))?);
    }
    answer::json(app.view.device_detail(&path).ok_or_else(|| unknown(&path))?)
}

async fn read_once(State(app): State<App>, Path(path): Path<String>) -> Answer {
    let Some(id) = path.strip_suffix("/read-once") else {
        return Err(Problem::new(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed"));
    };
    match app.view.read_once(id).await {
        Ok(values) => answer::json(values),
        Err(ReadOnceError::UnknownDevice) => Err(unknown(id)),
        Err(ReadOnceError::Failed(why)) => Err(Problem::new(StatusCode::INTERNAL_SERVER_ERROR, why)),
    }
}
