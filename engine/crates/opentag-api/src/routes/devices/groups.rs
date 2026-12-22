//! The tag groups of a device (TAG-15): `/api/v1/devices/{id}/groups` and `/groups/{path}`.
//!
//! A group has no `PUT`: its path is what it is, and its description is the only field, so there is nothing that a
//! replace would do and the patch does not.

use axum::http::Method;

use opentag_core::config::group_edit::{get_group, list_groups, GROUP_SORT};

use crate::answer::{self, Answer};
use crate::extract::{Edit, JsonBody};
use crate::params::{self, Params};
use crate::state::App;
use crate::work::off_runtime;

pub(super) async fn page(app: App, id: String, params: Params) -> Answer {
    off_runtime(move || {
        let reader = app.reader()?;
        let query = params.collection()?;
        let mut found = list_groups(reader, &id)?;
        answer::page("groups", found["groups"].take(), &found["revision"], &query, &GROUP_SORT)
    })
    .await
}

pub(super) async fn read(app: App, id: String, group: String) -> Answer {
    off_runtime(move || answer::revised(get_group(app.reader()?, &id, &group)?)).await
}

/// A new, empty group.
pub(super) async fn create(edit: Edit, id: String, body: &[u8]) -> Answer {
    let body = JsonBody::parse(body)?;
    edit.create(move |writer, audit, actor, if_match| writer.create_group(audit, actor, &id, &body, if_match)).await
}

/// `PATCH` changes the description, the name or the parent of a group; `DELETE` removes it, with what is in it only with
/// `?recursive=true`.
pub(super) async fn change(
    edit: Edit,
    method: &Method,
    id: String,
    group: String,
    params: &Params,
    body: &[u8],
) -> Answer {
    if *method == Method::DELETE {
        let recursive = match params.get("recursive") {
            None | Some("false" | "0") => false,
            Some("true" | "1") => true,
            Some(_) => return Err(params::refused("recursive", "bool_parsing", "Input should be true or false")),
        };
        return edit
            .make(move |writer, audit, actor, if_match| {
                writer.delete_group(audit, actor, &id, &group, recursive, if_match)
            })
            .await;
    }
    let body = JsonBody::parse(body)?;
    edit.make(move |writer, audit, actor, if_match| writer.update_group(audit, actor, &id, &group, &body, if_match))
        .await
}
