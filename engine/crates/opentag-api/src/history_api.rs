//! `GET /api/v1/history` (docs/spec/history-api.md): what a log group wrote to a SQLite destination, read back for one
//! tag and a time range, raw or downsampled in SQL. Any token reads, as for the rest of `/api/v1/logger`. Every answer is
//! bounded: a range, a bucket count and a page size are checked before anything is read, and a refusal is a 400 that says
//! which limit and what to change.

#![allow(clippy::result_large_err)] // the Err is the response itself, built once per request

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::json;

use opentag_core::config::logger::Layout;
use opentag_core::config::logger_edit::{history_sources, HistorySource};
use opentag_core::config::streams::path_pattern_matches;

use crate::config_api::{detail, reader, write_failure, PreviewView, Reader};
use crate::{HistoryFailure, HistoryRequest};

/// Rows a raw page holds, by default and at most.
const DEFAULT_ROWS: usize = 1_000;
const MAX_ROWS: usize = 10_000;
/// Buckets a downsampled page holds, by default and at most.
const DEFAULT_BUCKETS: usize = 1_000;
const MAX_BUCKETS: usize = 5_000;
/// The longest `to - from`, in days.
const MAX_RANGE_DAYS: i64 = 366;
/// The most buckets one request may span over all its pages.
const MAX_BUCKETS_IN_RANGE: i64 = 100_000;
/// The longest bucket, in seconds (a year).
const MAX_INTERVAL_S: i64 = 366 * 86_400;
const MAX_TAG_CHARS: usize = 500;
const DEFAULT_AGGS: [&str; 4] = ["min", "max", "avg", "count"];
const ALL_AGGS: [&str; 6] = ["min", "max", "avg", "first", "last", "count"];

fn bad(msg: impl Into<String>) -> Response {
    detail(StatusCode::BAD_REQUEST, msg)
}

fn time_param(p: &HashMap<String, String>, name: &str) -> Result<DateTime<Utc>, Response> {
    let Some(v) = p.get(name).filter(|v| !v.is_empty()) else {
        return Err(bad(format!("{name} is required: an RFC 3339 time such as 2026-01-01T00:00:00Z")));
    };
    DateTime::parse_from_rfc3339(v)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|_| bad(format!("{name}: {v:?} is not an RFC 3339 time such as 2026-01-01T00:00:00Z")))
}

/// `30s`, `5m`, `1h`, `1d`: whole seconds, 1 second to a year.
fn interval_param(v: &str) -> Result<i64, Response> {
    let wrong =
        || bad(format!("interval: {v:?} is not a duration such as 30s, 5m, 1h or 1d (whole seconds, at least 1s)"));
    let (n, unit) = v.split_at(v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len()));
    let n: i64 = n.parse().map_err(|_| wrong())?;
    let seconds = n.checked_mul(match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3_600,
        "d" => 86_400,
        _ => return Err(wrong()),
    });
    match seconds {
        Some(s) if s >= 1 => {
            if s > MAX_INTERVAL_S {
                Err(bad("interval: at most 366d"))
            } else {
                Ok(s)
            }
        }
        _ => Err(wrong()),
    }
}

fn limit_param(p: &HashMap<String, String>, default: usize, max: usize) -> Result<usize, Response> {
    match p.get("limit").filter(|v| !v.is_empty()) {
        None => Ok(default),
        Some(v) => match v.parse::<usize>() {
            Ok(n) if (1..=max).contains(&n) => Ok(n),
            _ => {
                Err(bad(format!("limit: {v:?} is not a whole number between 1 and {max}; follow next_cursor for more")))
            }
        },
    }
}

/// The group that holds the tag: the named one, or the only enabled SQLite group in the narrow layout that selects it.
fn pick(sources: Vec<HistorySource>, logger: Option<&str>, tag: &str) -> Result<HistorySource, Response> {
    if let Some(id) = logger {
        let Some(s) = sources.into_iter().find(|s| s.group.id == id) else {
            return Err(detail(
                StatusCode::NOT_FOUND,
                format!("no log group {id:?} (or its destination is not defined)"),
            ));
        };
        if s.kind != "sqlite" {
            return Err(bad(format!(
                "logger {id:?} writes to a {} destination; only SQLite destinations can be read back (docs/spec/history-api.md)",
                s.kind
            )));
        }
        if s.group.layout != Layout::Narrow {
            return Err(bad(format!(
                "logger {id:?} uses the wide layout; only narrow groups (one row per tag and firing) can be read back"
            )));
        }
        return Ok(s);
    }
    let mut found: Vec<HistorySource> = sources
        .into_iter()
        .filter(|s| s.kind == "sqlite" && s.group.enabled && s.group.layout == Layout::Narrow)
        .filter(|s| {
            let sel = &s.group.select;
            sel.include.iter().any(|p| path_pattern_matches(p, tag))
                && !sel.exclude.iter().any(|p| path_pattern_matches(p, tag))
        })
        .collect();
    match found.len() {
        0 => Err(detail(
            StatusCode::NOT_FOUND,
            format!("no enabled narrow log group on a SQLite destination selects {tag:?}; history reads only those"),
        )),
        1 => Ok(found.remove(0)),
        _ => {
            let ids: Vec<&str> = found.iter().map(|s| s.group.id.as_str()).collect();
            Err(bad(format!(
                "{} log groups log {tag:?} to SQLite ({}); name one with logger=<id>",
                found.len(),
                ids.join(", ")
            )))
        }
    }
}

async fn history(
    State(r): State<Reader>,
    Extension(view): Extension<PreviewView>,
    Query(p): Query<HashMap<String, String>>,
) -> Response {
    let tag = p.get("tag").map(String::as_str).unwrap_or("");
    if tag.is_empty() || tag.chars().count() > MAX_TAG_CHARS {
        return bad(format!("tag is required: a tag path Channel/Device/Tag of at most {MAX_TAG_CHARS} characters"));
    }
    let (from, to) = match (time_param(&p, "from"), time_param(&p, "to")) {
        (Ok(f), Ok(t)) => (f, t),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    if from >= to {
        return bad("from must be earlier than to");
    }
    if to - from > Duration::days(MAX_RANGE_DAYS) {
        return bad(format!("the range from..to is at most {MAX_RANGE_DAYS} days; ask for a shorter range"));
    }
    let interval_s = match p.get("interval").filter(|v| !v.is_empty()) {
        None => None,
        Some(v) => match interval_param(v) {
            Ok(i) => Some(i),
            Err(e) => return e,
        },
    };
    let aggs: Vec<String> = match (p.get("agg").filter(|v| !v.is_empty()), interval_s) {
        (Some(_), None) => return bad("agg is for downsampling: give interval too (without it rows come back raw)"),
        (None, _) => DEFAULT_AGGS.iter().map(ToString::to_string).collect(),
        (Some(list), Some(_)) => {
            let mut out: Vec<String> = Vec::new();
            for a in list.split(',').map(str::trim) {
                if !ALL_AGGS.contains(&a) {
                    return bad(format!("agg: {a:?} is not one of {}", ALL_AGGS.join(", ")));
                }
                if !out.iter().any(|x| x == a) {
                    out.push(a.to_string());
                }
            }
            out
        }
    };
    if let Some(i) = interval_s {
        let span = (to - from).num_seconds() + 1;
        let n = span / i + 1;
        if n > MAX_BUCKETS_IN_RANGE {
            return bad(format!(
                "from..to at interval={i}s is about {n} buckets; at most {MAX_BUCKETS_IN_RANGE} are allowed: use a longer interval or a shorter range"
            ));
        }
    }
    let limit = match interval_s {
        None => limit_param(&p, DEFAULT_ROWS, MAX_ROWS),
        Some(_) => limit_param(&p, DEFAULT_BUCKETS, MAX_BUCKETS),
    };
    let limit = match limit {
        Ok(l) => l,
        Err(e) => return e,
    };
    let cursor = p.get("cursor").filter(|v| !v.is_empty()).cloned();
    let logger = p.get("logger").filter(|v| !v.is_empty()).cloned();
    let tag = tag.to_string();
    let r = r.clone();
    let view = view.0;
    crate::off_runtime(move || {
        let rd = match reader(&r) {
            Ok(rd) => rd,
            Err(e) => return e,
        };
        let sources = match history_sources(rd.dir()) {
            Ok(s) => s,
            Err(f) => return write_failure(f),
        };
        let source = match pick(sources, logger.as_deref(), &tag) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let Some(path) = source.path.clone() else {
            return detail(StatusCode::INTERNAL_SERVER_ERROR, "the SQLite destination has no file");
        };
        let req = HistoryRequest {
            path,
            table: source.group.table.clone(),
            columns: source.group.narrow_columns(),
            tag: tag.clone(),
            from,
            to,
            interval_s,
            aggs: aggs.clone(),
            limit,
            cursor,
        };
        match view.logger_history(&req) {
            Ok(mut page) => {
                let meta = json!({
                    "tag": tag, "logger": source.group.id, "table": source.group.table,
                    "from": from.to_rfc3339_opts(SecondsFormat::Micros, true),
                    "to": to.to_rfc3339_opts(SecondsFormat::Micros, true),
                    "interval_s": interval_s, "agg": interval_s.map(|_| &aggs), "limit": limit,
                    "retain_days": source.group.retain_days,
                });
                if let (Some(o), Some(m)) = (page.as_object_mut(), meta.as_object()) {
                    for (k, v) in m {
                        o.insert(k.clone(), v.clone());
                    }
                }
                Json(page).into_response()
            }
            Err(HistoryFailure::BadCursor) => {
                bad("cursor: not one this route returned for these parameters; start again without it")
            }
            Err(HistoryFailure::Timeout) => detail(
                StatusCode::SERVICE_UNAVAILABLE,
                "the read took too long and was stopped; ask for a shorter range or a longer interval",
            ),
            Err(HistoryFailure::Unavailable(m)) => {
                detail(StatusCode::SERVICE_UNAVAILABLE, format!("the history cannot be read: {m}"))
            }
        }
    })
    .await
}

pub fn routes(reader: Reader) -> Router {
    Router::new().route("/api/v1/history", get(history)).with_state(reader)
}
