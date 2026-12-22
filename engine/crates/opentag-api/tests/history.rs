//! `GET /api/v1/history` (docs/spec/history-api.md) over HTTP: which group is read, the checks that make every answer
//! bounded, raw rows, buckets with known data, paging, and the roles. The engine is faked, but the reads go through the
//! real SQLite reader of `opentag-datalogger`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use tower::ServiceExt;

use opentag_api::{
    router_with_audit, Auth, EngineView, HistoryFailure, HistoryRequest, ReadOnceError, Role, TokenSpec,
};
use opentag_datalogger::history::{self, Agg, Error, Query};

struct View;

#[async_trait]
impl EngineView for View {
    fn health(&self) -> Value {
        json!({})
    }
    fn channels_summary(&self) -> Value {
        json!({})
    }
    fn device_detail(&self, _: &str) -> Option<Value> {
        None
    }
    fn device_values(&self, _: &str) -> Option<Value> {
        None
    }
    async fn read_once(&self, _: &str) -> Result<Value, ReadOnceError> {
        Err(ReadOnceError::UnknownDevice)
    }
    async fn reload(&self) -> Result<Value, String> {
        Ok(json!({}))
    }
    fn metrics(&self) -> String {
        String::new()
    }
    fn readiness(&self) -> Value {
        json!({})
    }
    fn about(&self) -> Value {
        json!({})
    }
    fn support(&self) -> Value {
        json!({})
    }
    fn logger_history(&self, r: &HistoryRequest) -> Result<Value, HistoryFailure> {
        let q = Query {
            path: r.path.clone().into(),
            table: r.table.clone(),
            columns: r.columns.clone(),
            tag: r.tag.clone(),
            from: r.from,
            to: r.to,
            interval_s: r.interval_s,
            aggs: r.aggs.iter().filter_map(|a| Agg::parse(a)).collect(),
            limit: r.limit,
            cursor: r.cursor.clone(),
        };
        history::read(&q).map_err(|e| match e {
            Error::BadCursor => HistoryFailure::BadCursor,
            Error::Unavailable(m) => HistoryFailure::Unavailable(m),
            Error::Timeout => HistoryFailure::Timeout,
        })
    }
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("opentag-api-history-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn project() -> Value {
    let group = |id: &str, include: Value, dest: &str, table: &str| {
        json!({"id": id, "select": {"include": include}, "trigger": {"kind": "interval", "every_ms": 1000},
               "destination": dest, "table": table})
    };
    json!({"version": 2, "revision": 1, "channels": [{"name": "Plant A", "devices": [
    {"id": "Plant A/PLC1", "channel": "Plant A", "name": "PLC1", "driver": "simulator", "host": "192.0.2.1", "port": 1,
     "tags": [{"name": "LEVEL", "address": "1", "dtype": "float32"}, {"name": "FLOW", "address": "2", "dtype": "float32"},
              {"name": "TEMP", "address": "3", "dtype": "float32"}, {"name": "PRESS", "address": "4", "dtype": "float32"}]}]}],
    "log_groups": [
        {"id": "tanks", "select": {"include": ["Plant A/PLC1/LEVEL", "Plant A/PLC1/FLOW"]},
         "trigger": {"kind": "interval", "every_ms": 1000}, "destination": "lite", "table": "plant", "retain_days": 30},
        group("flow-copy", json!(["Plant A/PLC1/FLOW"]), "lite2", "flowcopy"),
        {"id": "wide", "select": {"include": ["Plant A/PLC1/TEMP"]}, "layout": "wide",
         "trigger": {"kind": "interval", "every_ms": 1000}, "destination": "lite", "table": "wide_t"},
        group("pg", json!(["Plant A/PLC1/PRESS"]), "historian", "press"),
        {"id": "off", "enabled": false, "select": {"include": ["Plant A/PLC1/TEMP"]},
         "trigger": {"kind": "interval", "every_ms": 1000}, "destination": "lite", "table": "plant"},
    ]})
}

fn node(d: &Path) -> String {
    format!(
        "instance: t
logger:
  destinations:
    lite: {{type: sqlite, path: '{}'}}
    lite2: {{type: sqlite, path: '{}'}}
    historian: {{type: postgres, host: 192.0.2.20, database: plant, user_env: PG_USER, password_env: PG_PASSWORD}}
",
        d.join("h.sqlite").display(),
        d.join("h2.sqlite").display()
    )
}

fn app(d: &Path) -> Router {
    let spec = |name: &str, role, env: &str| TokenSpec { name: name.into(), role, token_env: env.into() };
    let auth = Auth::new(
        None,
        &[spec("boss", Role::Admin, "A"), spec("shift", Role::Operator, "O"), spec("wall", Role::Viewer, "V")],
        |e| {
            Some(
                match e {
                    "A" => "adm",
                    "O" => "ope",
                    _ => "view",
                }
                .to_string(),
            )
        },
    )
    .unwrap();
    router_with_audit(Arc::new(View), auth, Some(d.to_path_buf()), Some(d.join("audit.jsonl")))
}

const TAG: &str = "Plant%20A%2FPLC1%2FLEVEL";

/// LEVEL = 1..=12 every 10 s from 10:00:00 (2026-03-01), FLOW = 100 + n at the same times.
fn setup(name: &str) -> (PathBuf, Router) {
    let d = dir(name);
    std::fs::write(d.join("project.json"), serde_json::to_string_pretty(&project()).unwrap()).unwrap();
    std::fs::write(d.join("node.yaml"), node(&d)).unwrap();
    let db = rusqlite::Connection::open(d.join("h.sqlite")).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=WAL; CREATE TABLE plant (time TEXT, tag TEXT, value REAL, text TEXT, quality TEXT);
         CREATE INDEX ix_plant_time ON plant (time)",
    )
    .unwrap();
    for i in 0..12 {
        let t = format!("2026-03-01T10:{:02}:{:02}.000000Z", i / 6, (i % 6) * 10);
        for (tag, v) in [("Plant A/PLC1/LEVEL", f64::from(i + 1)), ("Plant A/PLC1/FLOW", 101.0 + f64::from(i))] {
            db.execute("INSERT INTO plant VALUES (?, ?, ?, NULL, 'good')", rusqlite::params![t, tag, v]).unwrap();
        }
    }
    db.execute(
        "INSERT INTO plant VALUES ('2026-03-01T10:02:00.000000Z', 'Plant A/PLC1/LEVEL', NULL, 'on', 'good')",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO plant VALUES ('2026-03-01T10:02:10.000000Z', 'Plant A/PLC1/LEVEL', NULL, NULL, 'bad_comm')",
        [],
    )
    .unwrap();
    let a = app(&d);
    (d, a)
}

async fn call(a: &Router, path: &str, token: Option<&str>) -> (StatusCode, Value) {
    let mut req = Request::builder().method("GET").uri(path).header("Host", "127.0.0.1");
    if let Some(t) = token {
        req = req.header("Authorization", format!("Bearer {t}"));
    }
    let resp = a.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn ok(a: &Router, path: &str) -> Value {
    let (s, b) = call(a, path, Some("view")).await;
    assert_eq!(s, StatusCode::OK, "{path}: {b}");
    b
}

async fn refused(a: &Router, path: &str, code: StatusCode, needle: &str) {
    let (s, b) = call(a, path, Some("view")).await;
    assert_eq!(s, code, "{path}: {b}");
    let msg = b["detail"].as_str().unwrap_or_default().to_string();
    assert!(msg.contains(needle), "{path}: {msg:?} does not say {needle:?}");
}

fn range(extra: &str) -> String {
    format!("/api/v1/history?tag={TAG}&from=2026-03-01T10:00:00Z&to=2026-03-01T11:00:00Z{extra}")
}

#[tokio::test]
async fn any_token_reads_and_no_token_does_not() {
    let (d, a) = setup("auth");
    assert_eq!(call(&a, &range(""), None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&a, &range(""), Some("wrong")).await.0, StatusCode::UNAUTHORIZED);
    for token in ["view", "ope", "adm"] {
        assert_eq!(call(&a, &range(""), Some(token)).await.0, StatusCode::OK, "{token}");
    }
    std::fs::remove_dir_all(d).unwrap();
}

#[tokio::test]
async fn raw_rows_carry_value_text_and_quality_and_say_where_they_came_from() {
    let (d, a) = setup("raw");
    let b = ok(&a, &range("")).await;
    assert_eq!((&b["logger"], &b["table"], &b["retain_days"]), (&json!("tanks"), &json!("plant"), &json!(30)));
    assert_eq!(b["tag"], "Plant A/PLC1/LEVEL");
    let rows = b["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 14);
    assert_eq!(rows[0], json!({"time": "2026-03-01T10:00:00.000000Z", "value": 1.0, "text": null, "quality": "good"}));
    assert_eq!(
        rows[12],
        json!({"time": "2026-03-01T10:02:00.000000Z", "value": null, "text": "on", "quality": "good"})
    );
    assert_eq!(rows[13]["quality"], "bad_comm");
    assert_eq!(b["next_cursor"], Value::Null);
    assert_eq!(b["limit"], 1000);
    // the same tag in a range with no rows, and another tag that the group logs
    let none = ok(&a, &format!("/api/v1/history?tag={TAG}&from=2025-01-01T00:00:00Z&to=2025-01-02T00:00:00Z")).await;
    assert_eq!(none["rows"], json!([]));
    let flow = ok(&a, &range("&logger=tanks").replace("LEVEL", "FLOW")).await;
    assert_eq!(flow["rows"].as_array().unwrap().len(), 12);
    // an offset in the time is converted: 12:00+02:00 is 10:00Z
    let off =
        ok(&a, &format!("/api/v1/history?tag={TAG}&from=2026-03-01T12:00:10%2B02:00&to=2026-03-01T12:00:30%2B02:00"))
            .await;
    let v: Vec<f64> = off["rows"].as_array().unwrap().iter().map(|r| r["value"].as_f64().unwrap()).collect();
    assert_eq!(v, [2.0, 3.0]);
    std::fs::remove_dir_all(d).unwrap();
}

#[tokio::test]
async fn raw_rows_page_with_a_cursor() {
    let (d, a) = setup("page");
    let mut cursor: Option<String> = None;
    let mut seen = 0;
    let mut pages = 0;
    loop {
        let extra = match &cursor {
            Some(c) => format!("&limit=5&cursor={}", c.replace('~', "%7E")),
            None => "&limit=5".to_string(),
        };
        let b = ok(&a, &range(&extra)).await;
        pages += 1;
        seen += b["rows"].as_array().unwrap().len();
        match b["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_string()),
            None => break,
        }
    }
    assert_eq!((seen, pages), (14, 3));
    std::fs::remove_dir_all(d).unwrap();
}

#[tokio::test]
async fn buckets_have_the_numbers_of_their_rows() {
    let (d, a) = setup("buckets");
    let b = ok(&a, &range("&interval=1m&agg=min,max,avg,first,last,count")).await;
    assert_eq!(
        (b["interval_s"].clone(), b["agg"].clone()),
        (json!(60), json!(["min", "max", "avg", "first", "last", "count"]))
    );
    let list = b["buckets"].as_array().unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(
        list[0],
        json!({"start": "2026-03-01T10:00:00.000000Z", "min": 1.0, "max": 6.0, "avg": 3.5, "first": 1.0, "last": 6.0,
               "count": 6, "not_good": 0})
    );
    assert_eq!(list[1]["avg"], 9.5);
    // 10:02 has a text row and a bad row: no numbers, one not good
    assert_eq!(list[2]["count"], 0);
    assert_eq!(list[2]["min"], Value::Null);
    assert_eq!(list[2]["not_good"], 1);
    // the default aggregates, and 30 s buckets: 10:00:00 holds 1, 2, 3 and so on
    let d30 = ok(&a, &range("&interval=30s")).await;
    let first = &d30["buckets"][0];
    assert_eq!(
        (first["min"].clone(), first["max"].clone(), first["avg"].clone(), first["count"].clone()),
        (json!(1.0), json!(3.0), json!(2.0), json!(3))
    );
    assert!(first.get("first").is_none());
    // a day long bucket holds all of it
    let day = ok(&a, &range("&interval=1d&agg=count,avg")).await;
    assert_eq!(day["buckets"].as_array().unwrap().len(), 1);
    assert_eq!(day["buckets"][0]["count"], 12);
    assert_eq!(day["buckets"][0]["avg"], 6.5);
    assert_eq!(day["buckets"][0]["start"], "2026-03-01T00:00:00.000000Z");
    std::fs::remove_dir_all(d).unwrap();
}

#[tokio::test]
async fn bucket_pages_follow_next_cursor() {
    let (d, a) = setup("bucket-page");
    let mut cursor: Option<String> = None;
    let mut starts: Vec<String> = Vec::new();
    loop {
        let extra = match &cursor {
            Some(c) => format!("&interval=10s&agg=count&limit=5&cursor={}", c.replace('~', "%7E")),
            None => "&interval=10s&agg=count&limit=5".to_string(),
        };
        let b = ok(&a, &range(&extra)).await;
        assert!(b["buckets"].as_array().unwrap().len() <= 5);
        starts.extend(b["buckets"].as_array().unwrap().iter().map(|x| x["start"].as_str().unwrap().to_string()));
        match b["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_string()),
            None => break,
        }
    }
    // 14 rows at 10 s steps: 14 buckets, the last two without numbers; the range ends an hour later
    assert_eq!(starts.len(), 14);
    assert_eq!(starts[0], "2026-03-01T10:00:00.000000Z");
    assert_eq!(starts[13], "2026-03-01T10:02:10.000000Z");
    std::fs::remove_dir_all(d).unwrap();
}

#[tokio::test]
async fn unbounded_or_malformed_requests_are_a_400_that_says_what_to_change() {
    let (d, a) = setup("limits");
    let bad = StatusCode::BAD_REQUEST;
    let base = format!("/api/v1/history?tag={TAG}");
    let (f, t) = ("from=2026-03-01T10:00:00Z", "to=2026-03-01T11:00:00Z");
    refused(&a, &format!("/api/v1/history?{f}&{t}"), bad, "tag is required").await;
    refused(&a, &format!("{base}&{t}"), bad, "from is required").await;
    refused(&a, &format!("{base}&{f}"), bad, "to is required").await;
    refused(&a, &format!("{base}&from=yesterday&{t}"), bad, "not an RFC 3339 time").await;
    refused(&a, &format!("{base}&{t}&to=2026-03-01T09:00:00Z"), bad, "from is required").await;
    refused(&a, &format!("{base}&from=2026-03-01T11:00:00Z&to=2026-03-01T10:00:00Z"), bad, "earlier than to").await;
    refused(&a, &format!("{base}&from=2026-03-01T10:00:00Z&to=2026-03-01T10:00:00Z"), bad, "earlier than to").await;
    refused(&a, &format!("{base}&from=2024-01-01T00:00:00Z&to=2026-01-01T00:00:00Z"), bad, "at most 366 days").await;
    refused(&a, &range("&interval=0s"), bad, "not a duration").await;
    refused(&a, &range("&interval=1500ms"), bad, "not a duration").await;
    refused(&a, &range("&interval=abc"), bad, "not a duration").await;
    refused(&a, &range("&interval=5"), bad, "not a duration").await;
    refused(&a, &range("&interval=400d"), bad, "at most 366d").await;
    refused(&a, &range("&agg=min"), bad, "give interval too").await;
    refused(&a, &range("&interval=1m&agg=median"), bad, "not one of").await;
    refused(&a, &range("&limit=0"), bad, "between 1 and 10000").await;
    refused(&a, &range("&limit=10001"), bad, "between 1 and 10000").await;
    refused(&a, &range("&limit=x"), bad, "between 1 and 10000").await;
    refused(&a, &range("&interval=1m&limit=5001"), bad, "between 1 and 5000").await;
    refused(&a, &range("&cursor=nonsense"), bad, "cursor").await;
    refused(&a, &range("&interval=1m&cursor=nonsense"), bad, "cursor").await;
    // 100 000 buckets are allowed, more are not: a year at 1 s, and 100 001 s at 1 s
    refused(&a, &format!("{base}&from=2026-01-01T00:00:00Z&to=2026-12-01T00:00:00Z&interval=1s"), bad, "buckets").await;
    refused(
        &a,
        &format!("{base}&from=2026-01-01T00:00:00Z&to=2026-01-02T04:00:00Z&interval=1s"),
        bad,
        "use a longer interval",
    )
    .await;
    ok(&a, &format!("{base}&from=2026-01-01T00:00:00Z&to=2026-01-02T03:00:00Z&interval=1s&limit=5000")).await;
    std::fs::remove_dir_all(d).unwrap();
}

#[tokio::test]
async fn the_group_is_found_or_named_and_only_sqlite_narrow_groups_can_be_read() {
    let (d, a) = setup("pick");
    let nf = StatusCode::NOT_FOUND;
    let bad = StatusCode::BAD_REQUEST;
    // FLOW is logged by two SQLite groups: name one
    let flow = range("").replace("LEVEL", "FLOW");
    refused(&a, &flow, bad, "logger=<id>").await;
    assert_eq!(ok(&a, &format!("{flow}&logger=tanks")).await["rows"].as_array().unwrap().len(), 12);
    // the other group has its own file, with no table yet: an empty answer, not an error
    let other = ok(&a, &format!("{flow}&logger=flow-copy")).await;
    assert_eq!((other["rows"].clone(), other["table"].clone()), (json!([]), json!("flowcopy")));
    // TEMP: a wide group and a disabled group; PRESS: a PostgreSQL group; a tag no group selects
    let temp = range("").replace("LEVEL", "TEMP");
    refused(&a, &temp, nf, "selects").await;
    refused(&a, &format!("{temp}&logger=wide"), bad, "wide layout").await;
    refused(&a, &range("").replace("LEVEL", "PRESS"), nf, "selects").await;
    refused(&a, &format!("{}&logger=pg", range("").replace("LEVEL", "PRESS")), bad, "only SQLite").await;
    refused(&a, &format!("{}&logger=nope", range("")), nf, "no log group").await;
    // a named group is read even when disabled (its rows are still there)
    assert_eq!(ok(&a, &format!("{temp}&logger=off")).await["rows"], json!([]));
    std::fs::remove_dir_all(d).unwrap();
}

#[tokio::test]
async fn an_engine_without_history_says_so() {
    struct Bare;
    #[async_trait]
    impl EngineView for Bare {
        fn health(&self) -> Value {
            json!({})
        }
        fn channels_summary(&self) -> Value {
            json!({})
        }
        fn device_detail(&self, _: &str) -> Option<Value> {
            None
        }
        fn device_values(&self, _: &str) -> Option<Value> {
            None
        }
        async fn read_once(&self, _: &str) -> Result<Value, ReadOnceError> {
            Err(ReadOnceError::UnknownDevice)
        }
        async fn reload(&self) -> Result<Value, String> {
            Ok(json!({}))
        }
        fn metrics(&self) -> String {
            String::new()
        }
        fn readiness(&self) -> Value {
            json!({})
        }
        fn about(&self) -> Value {
            json!({})
        }
        fn support(&self) -> Value {
            json!({})
        }
    }
    let d = dir("bare");
    std::fs::write(d.join("project.json"), serde_json::to_string_pretty(&project()).unwrap()).unwrap();
    std::fs::write(d.join("node.yaml"), node(&d)).unwrap();
    let auth = Auth::new(None, &[TokenSpec { name: "w".into(), role: Role::Viewer, token_env: "V".into() }], |_| {
        Some("view".to_string())
    })
    .unwrap();
    let a = router_with_audit(Arc::new(Bare), auth, Some(d.clone()), None);
    let (s, b) = call(&a, &range(""), Some("view")).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
    std::fs::remove_dir_all(d).unwrap();
}
