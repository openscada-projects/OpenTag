//! The lists of the project ([`ListItem`]): the same handlers for each. A list has them as its routes, with the type of
//! its entries:
//!
//! ```text
//! .route("/api/v1/streams", get(lists::all::<StreamSpec>).post(lists::create::<StreamSpec>))
//! .route("/api/v1/streams/{id}", get(lists::one::<StreamSpec>).put(lists::replace::<StreamSpec>)
//!     .patch(lists::change::<StreamSpec>).delete(lists::remove::<StreamSpec>))
//! ```

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use serde_json::Value;

use opentag_core::config::list_edit::{read_list, read_one, ListItem};

use crate::answer::{self, Answer, Problem};
use crate::extract::{Edit, JsonBody};
use crate::state::{App, AppState};
use crate::work::off_runtime;

/// The entry `id` as it is stored, with the revision it was read at; 404 when there is none.
pub(super) fn find<T: ListItem>(app: &AppState, id: &str) -> Result<(String, T), Problem> {
    let found = read_one::<T>(app.reader()?.dir(), id)?;
    found.ok_or_else(|| Problem::new(StatusCode::NOT_FOUND, format!("no {} {id:?}", T::NOUN)))
}

pub(super) async fn all<T: ListItem>(State(app): State<App>) -> Answer {
    off_runtime(move || answer::revised(read_list::<T>(app.reader()?.dir())?)).await
}

/// An entry is answered as it is, its revision is in the `ETag`.
pub(super) async fn one<T: ListItem>(State(app): State<App>, Path(id): Path<String>) -> Answer {
    off_runtime(move || {
        let (revision, entry) = find::<T>(&app, &id)?;
        answer::at_revision(&revision, entry)
    })
    .await
}

pub(super) async fn create<T: ListItem + 'static>(edit: Edit, JsonBody(body): JsonBody) -> Answer {
    let place = format!("{}/{}", T::PATH, body.get("id").and_then(Value::as_str).unwrap_or_default());
    let created =
        edit.create(move |writer, audit, actor, if_match| writer.create_item::<T>(audit, actor, &body, if_match)).await;
    let mut answer = created?;
    answer::put_header(&mut answer, header::LOCATION, &place);
    Ok(answer)
}

pub(super) async fn replace<T: ListItem + 'static>(
    Path(id): Path<String>,
    edit: Edit,
    JsonBody(body): JsonBody,
) -> Answer {
    edit.make(move |writer, audit, actor, if_match| writer.replace_item::<T>(audit, actor, &id, &body, if_match)).await
}

pub(super) async fn change<T: ListItem + 'static>(
    Path(id): Path<String>,
    edit: Edit,
    JsonBody(patch): JsonBody,
) -> Answer {
    edit.make(move |writer, audit, actor, if_match| writer.patch_item::<T>(audit, actor, &id, &patch, if_match)).await
}

pub(super) async fn remove<T: ListItem + 'static>(Path(id): Path<String>, edit: Edit) -> Answer {
    edit.make(move |writer, audit, actor, if_match| writer.delete_item::<T>(audit, actor, &id, if_match)).await
}
