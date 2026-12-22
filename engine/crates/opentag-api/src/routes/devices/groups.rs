//! The tag groups of a device (TAG-15): `/api/v1/devices/{id}/groups` and `/groups/{path}`.
//!
//! A group has no `PUT`: its path is what it is, and its description is the only field, so there is nothing that a
//! replace would do and the patch does not.

use axum::http::{header, Method, StatusCode};

use opentag_core::config::group_edit::{get_group, list_groups, GROUP_SORT};

use crate::answer::{self, Answer, Problem};
use crate::extract::{Edit, JsonBody};
use crate::params::{self, Params};
use crate::state::App;
use crate::work::off_runtime;

/// `<channel>/<device>/groups[/<path>]`: the id of the device and the path of the group (`None`: all of them). No name of
/// a channel or a device has a `/`, so the third part decides: a group called `values` is a group, and a device
/// called `groups` is a device.
pub(super) fn at(path: &str) -> Option<(String, Option<String>)> {
    let mut parts = path.splitn(3, '/');
    let (channel, device, rest) = (parts.next()?, parts.next()?, parts.next()?);
    let id = format!("{channel}/{device}");
    if rest == "groups" {
        return Some((id, None));
    }
    rest.strip_prefix("groups/").filter(|group| !group.is_empty()).map(|group| (id, Some(group.to_string())))
}

pub(super) async fn read(app: App, id: String, group: Option<String>, params: Params) -> Answer {
    off_runtime(move || {
        let reader = app.reader()?;
        if let Some(group) = group {
            return answer::revised(get_group(reader, &id, &group)?);
        }
        let query = params.collection()?;
        let mut found = list_groups(reader, &id)?;
        answer::page("groups", found["groups"].take(), &found["revision"], &query, &GROUP_SORT)
    })
    .await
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
    group: Option<String>,
    params: &Params,
    body: &[u8],
) -> Answer {
    let Some(group) = group else { return Err(takes("GET, POST")) };
    match *method {
        Method::DELETE => {
            let recursive = match params.get("recursive") {
                None | Some("false" | "0") => false,
                Some("true" | "1") => true,
                Some(_) => return Err(params::refused("recursive", "bool_parsing", "Input should be true or false")),
            };
            edit.make(move |writer, audit, actor, if_match| {
                writer.delete_group(audit, actor, &id, &group, recursive, if_match)
            })
            .await
        }
        Method::PATCH => {
            let body = JsonBody::parse(body)?;
            edit.make(move |writer, audit, actor, if_match| {
                writer.update_group(audit, actor, &id, &group, &body, if_match)
            })
            .await
        }
        _ => Err(takes("GET, PATCH, DELETE")),
    }
}

/// 405.
fn takes(methods: &'static str) -> Problem {
    let refused = Problem::new(StatusCode::METHOD_NOT_ALLOWED, format!("a tag group takes {methods}"));
    refused.with_header(header::ALLOW, methods)
}
