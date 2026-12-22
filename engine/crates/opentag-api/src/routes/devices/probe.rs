//! What the engine asks a device because somebody wants to know, not to poll it: who it is, what tags it has, whether it
//! answers as expected. Each costs requests to a real device, so each is for an admin (the identity is kept for five
//! minutes, and that answer is for everybody). All of them read.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use serde_json::{json, Value};

use opentag_core::driver::{BrowseRequest, BROWSE_LIMIT, BROWSE_MAX_DEPTH};
use opentag_core::sync::lock;

use crate::answer::{self, Answer, Problem};
use crate::extract::{Caller, JsonBody};
use crate::params::Params;
use crate::state::{App, AppState};
use crate::view::{
    BrowseFailure, BrowseTarget, FieldCheckFailure, FieldCheckRequest, ReadOnceError, FIELD_CHECK_MAX_CYCLES,
};
use crate::work::off_runtime;

use super::{not_polled, unknown};

/// How long the identity of a connected device is kept.
const IDENTITY_TTL: Duration = Duration::from_secs(300);

/// The longest file of expected values a field check takes.
const EXPECT_MAX: usize = 256 * 1024;

/// 422 with a text.
fn wrong(text: impl Into<String>) -> Problem {
    Problem::new(StatusCode::UNPROCESSABLE_ENTITY, text)
}

/// No body is an empty document.
fn optional(body: &[u8]) -> Result<Value, Problem> {
    if body.is_empty() {
        Ok(json!({}))
    } else {
        JsonBody::parse_or_say(body)
    }
}

/// `POST /api/v1/devices/test`: read the device of the body once. Nothing is stored.
pub(super) async fn test(State(app): State<App>, caller: Caller, body: Bytes) -> Answer {
    let device = JsonBody::parse_or_say(&body)?;
    tracing::info!(who = %caller.name, "device.test_requested");
    answer::json(app.view.test_device(device).await.map_err(wrong)?)
}

// ------------------------------------------------------------------------------------------------------ identity

/// What the device says it is, over the open connection. The answer is kept for [`IDENTITY_TTL`]; `refresh` asks again.
pub(super) async fn identity(app: &AppState, caller: &Caller, id: &str, refresh: bool) -> Answer {
    if refresh {
        caller.must_be_admin("refreshing the identity needs the admin role")?;
    }
    let kept = lock(&app.identities).get(id).filter(|(at, _)| !refresh && at.elapsed() < IDENTITY_TTL).cloned();
    if let Some((at, mut identity)) = kept {
        identity["cached"] = json!(true);
        identity["age_s"] = json!(at.elapsed().as_secs());
        return answer::json(identity);
    }
    match app.view.device_identity(id).await {
        Ok(mut identity) => {
            if identity["connected"] == true {
                lock(&app.identities).insert(id.to_string(), (Instant::now(), identity.clone()));
            }
            identity["cached"] = json!(false);
            answer::json(identity)
        }
        Err(ReadOnceError::UnknownDevice) => Err(not_polled(id)),
        // a device that is there and does not say who it is: an answer, not a failure
        Err(ReadOnceError::Failed(why)) => answer::json(json!({"connected": true, "identity": {}, "error": why})),
    }
}

// -------------------------------------------------------------------------------------------------------- browse

/// `/api/v1/devices/{id}/browse`: the nodes of a device below `parent`. `parent`, `depth` and `limit` are in the body
/// of a `POST` or in the query.
pub(super) async fn browse(app: App, caller: &Caller, id: &str, params: &Params, body: &[u8]) -> Answer {
    let body = optional(body)?;
    let request = browse_request(|key| body.get(key).cloned().or_else(|| params.get(key).map(Value::from)))?;
    nodes(app, caller, BrowseTarget::Device(id.into()), request).await
}

/// `POST /api/v1/devices/browse`: the nodes of the `device` of the body, which the wizard has not saved yet.
pub(super) async fn browse_unsaved(State(app): State<App>, caller: Caller, body: Bytes) -> Answer {
    let body = JsonBody::parse_or_say(&body)?;
    let device = body.get("device").filter(|device| device.is_object());
    let device = device.cloned().ok_or_else(|| wrong("the body needs a \"device\" object"))?;
    let request = browse_request(|key| body.get(key).cloned())?;
    nodes(app, &caller, BrowseTarget::Unsaved(device), request).await
}

/// A request from the values `get` finds.
fn browse_request(get: impl Fn(&str) -> Option<Value>) -> Result<BrowseRequest, Problem> {
    let number = |key: &str, default: u64, max: u64| {
        let given = match get(key) {
            None | Some(Value::Null) => return Ok(default),
            Some(Value::Number(n)) => n.as_u64(),
            Some(Value::String(text)) => text.parse().ok(),
            Some(_) => None,
        };
        let given = given.filter(|n| (1..=max).contains(n));
        given.ok_or_else(|| wrong(format!("{key} must be a whole number from 1 to {max}")))
    };
    let parent = match get("parent") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(id).filter(|id| !id.is_empty()),
        Some(_) => return Err(wrong("parent must be a node id (text)")),
    };
    Ok(BrowseRequest {
        parent,
        depth: number("depth", 1, u64::from(BROWSE_MAX_DEPTH))? as u32,
        limit: number("limit", BROWSE_LIMIT as u64, 20_000)? as usize,
    })
}

async fn nodes(app: App, caller: &Caller, target: BrowseTarget, request: BrowseRequest) -> Answer {
    caller.must_be_admin("browsing a device needs the admin role")?;
    let id = match &target {
        BrowseTarget::Device(id) => id.clone(),
        BrowseTarget::Unsaved(_) => String::new(),
    };
    let (parent, depth) = (request.parent.clone(), request.depth);
    tracing::info!(who = %caller.name, device = %id, ?parent, depth, "device.browse_requested");
    let found = app.view.browse_device(target, request).await.map_err(|failure| match failure {
        BrowseFailure::UnknownDevice => unknown(&id),
        BrowseFailure::Unsupported(why) => Problem::new(StatusCode::CONFLICT, why),
        BrowseFailure::Invalid(why) => wrong(why),
        BrowseFailure::Failed(why) => Problem::new(StatusCode::BAD_GATEWAY, why),
    })?;
    off_runtime(move || {
        let mut nodes: Vec<Value> = found.nodes.iter().filter_map(|node| serde_json::to_value(node).ok()).collect();
        if !id.is_empty() {
            mark_present(&app, &id, &mut nodes);
        }
        answer::json(json!({"device": id, "parent": parent, "depth": depth, "nodes": nodes,
                            "truncated": found.truncated, "notes": found.notes}))
    })
    .await
}

/// Mark the nodes that a tag of the device reads already: `present`, and the name of the `tag`.
fn mark_present(app: &AppState, id: &str, nodes: &mut [Value]) {
    let Ok(device) = app.reader().and_then(|reader| Ok(reader.get_device(id)?)) else { return };
    let tags = device["device"]["tags"].as_array().into_iter().flatten();
    let by_address: HashMap<&str, &str> =
        tags.filter_map(|tag| Some((tag["address"].as_str()?, tag["name"].as_str()?))).collect();
    for node in nodes {
        if let Some(tag) = node["address"].as_str().and_then(|address| by_address.get(address)) {
            node["present"] = json!(true);
            node["tag"] = json!(tag);
        }
    }
}

// --------------------------------------------------------------------------------------------------- field check

/// `POST /api/v1/devices/{id}/field-check`, body `{cycles?, expect?, redact_names?}`: the check of the first contact with a
/// device, as `opentag-engine field-check` does it. The answer has the whole report, its Markdown and the lines of its
/// progress.
pub(super) async fn field_check(app: &AppState, caller: &Caller, id: &str, body: &[u8]) -> Answer {
    caller.must_be_admin("running a field check needs the admin role")?;
    let body = optional(body)?;
    let cycles = match &body["cycles"] {
        Value::Null => 10,
        given => match given.as_u64() {
            Some(n) if (1..=u64::from(FIELD_CHECK_MAX_CYCLES)).contains(&n) => n as u32,
            _ => return Err(wrong(format!("cycles must be a whole number from 1 to {FIELD_CHECK_MAX_CYCLES}"))),
        },
    };
    let expect = match &body["expect"] {
        Value::Null => None,
        Value::String(text) if text.trim().is_empty() => None,
        Value::String(text) if text.len() <= EXPECT_MAX => Some(text.clone()),
        Value::String(_) => return Err(wrong("expect is over 256 KiB")),
        _ => return Err(wrong("expect must be the text of an expected-values file")),
    };
    let redact_names = match &body["redact_names"] {
        Value::Null => false,
        Value::Bool(yes) => *yes,
        _ => return Err(wrong("redact_names must be true or false")),
    };
    tracing::info!(who = %caller.name, device = %id, cycles, "device.field_check_requested");
    let report = app.view.field_check(id, FieldCheckRequest { cycles, expect, redact_names }).await;
    answer::json(report.map_err(|failure| match failure {
        FieldCheckFailure::UnknownDevice => unknown(id),
        FieldCheckFailure::Unsupported(why) => Problem::new(StatusCode::CONFLICT, why),
        FieldCheckFailure::Invalid(why) => wrong(why),
    })?)
}
