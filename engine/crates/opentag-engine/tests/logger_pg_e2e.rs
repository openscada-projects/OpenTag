//! The acceptance test of the data logger (docs/spec/data-logger.md section 5) against a **real** `opentag-engine run`
//! and a real PostgreSQL: the database is stopped while the engine logs a simulator counter, the engine is killed and
//! started again while it is still down, the database is started again, and every row is there, in order, once.
//!
//! Ignored in the ordinary test run because it needs a server; the CI job `data logger against PostgreSQL` runs it
//! with `-- --ignored` against its service container.

#![cfg(unix)]

use opentag_core::time::{Digits, Timestamp};
use std::time::Duration;

use serde_json::json;

mod common;
use common::{until, Node};

#[path = "../../../north/datalogger/tests/pg/mod.rs"]
mod pg;
use pg::Pg;

/// Both tests stop the server: one at a time, whatever the test harness does with threads.
static SERVER: std::sync::Mutex<()> = std::sync::Mutex::new(());

const COUNTS: &str = "logger_e2e_counts";
const ROWS: &str = "logger_e2e_rows";

fn project() -> serde_json::Value {
    let tags = json!([
        // 1, 2, 3, ... one per read, from 1 again after a restart
        {"name": "N", "address": "COUNTER", "dtype": "int32"},
        {"name": "LEVEL", "address": "CONST(12.5)", "dtype": "float64"},
    ]);
    json!({"version": 2, "revision": 1, "name": "logger-e2e",
    "channels": [{"name": "Sim", "devices": [{"id": "Sim/S1", "channel": "Sim", "name": "S1", "driver": "simulator",
        "host": "sim", "port": 0, "scan_ms": 200, "min_scan_ms": 200, "tags": tags}]}],
    "log_groups": [
        // every value of the counter, into a table whose serial column records the order of insertion
        {"id": "counts", "select": {"include": ["Sim/S1/N"]}, "trigger": {"kind": "on_change"}, "destination": "plant",
         "table": COUNTS, "layout": "wide", "create_table": false},
        // more often than the device is read, so that its first row shows what the logger found when it started
        {"id": "rows", "select": {"include": ["Sim/S1/*"]}, "trigger": {"kind": "interval", "every_ms": 100},
         "destination": "plant", "table": ROWS},
    ]})
}

fn number(pg: &Pg, sql: &str) -> i64 {
    pg.query(sql)[0].parse().unwrap()
}

/// What a running engine says its logger made of one group since it started: so many rows, the last of them at `last`
/// (the status counts a row and notes its time in one step, once the row is in the outbox).
#[derive(Debug)]
struct Made {
    rows: i64,
    last: String,
}

/// `None` while the group has no row.
fn made(node: &Node, group: &str) -> Option<Made> {
    let status = node.get("/api/v1/logger/status");
    let group = status["groups"].as_array()?.iter().find(|g| g["id"] == group)?;
    Some(Made { rows: group["rows"].as_i64()?, last: group["last_row"].as_str()?.to_string() })
}

/// One life of the engine: from when it was started, and what its logger had made of the group `counts` at some moment
/// before it was killed. The rows of a life are told by their time: when the logger sees its first value, and which one
/// that is, depends on the machine (a group logs from the start of the logger, which comes after that of the polling).
struct Life {
    from: Timestamp,
    counts: Made,
}

/// The condition for the times of the life `i`; the first and the last are open, so that every row belongs to one.
fn within(lives: &[Life], i: usize) -> String {
    let at = |life: &Life| format!("'{}'", life.from.rfc3339(Digits::Micros));
    let from = if i == 0 { "'-infinity'".into() } else { at(&lives[i]) };
    let to = lives.get(i + 1).map_or("'infinity'".into(), at);
    format!("time >= {from} AND time < {to}")
}

/// Every row that the engine says it made is in the table. A row more can be there, one of the same millisecond as `last`.
fn assert_arrived(pg: &Pg, table: &str, within: &str, made: &Made) {
    let there = number(
        pg,
        &format!("SELECT count(*) FROM {table} WHERE {within} AND date_trunc('milliseconds', time) <= '{}'", made.last),
    );
    assert!(there >= made.rows, "{table}: the engine made {} rows until {}, {there} are there", made.rows, made.last);
}

/// The counter in the order of insertion, one list per life: all that the engine made is there, without a gap or a
/// repeat, and the times only move forward.
fn assert_counts(pg: &Pg, table: &str, lives: &[Life]) -> Vec<Vec<i64>> {
    let mut runs = Vec::new();
    for (i, life) in lives.iter().enumerate() {
        let within = within(lives, i);
        let run: Vec<i64> = pg
            .query(&format!("SELECT n FROM {table} WHERE {within} ORDER BY seq"))
            .iter()
            .map(|v| v.parse().unwrap())
            .collect();
        assert_arrived(pg, table, &within, &life.counts);
        assert!(run.windows(2).all(|w| w[1] == w[0] + 1), "life {i}: a value is missing or repeated: {run:?}");
        runs.push(run);
    }
    let back = format!("SELECT time < lag(time) OVER (ORDER BY seq) AS back FROM {table}");
    assert_eq!(number(pg, &format!("SELECT count(*) FROM ({back}) t WHERE back")), 0, "times only move forward");
    runs
}

#[test]
#[ignore = "needs a PostgreSQL server (CI job: data logger against PostgreSQL)"]
fn no_row_is_lost_and_order_is_kept_across_a_database_outage_and_a_killed_engine() {
    let _one = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let mut server = Pg::from_env_or_local("e2e");
    for t in [COUNTS, ROWS, "opentag_logger_state"] {
        server.query(&format!("DROP TABLE IF EXISTS {t}"));
    }
    server.query(&format!("CREATE TABLE {COUNTS} (seq bigserial, time timestamptz NOT NULL, n bigint)"));
    // the engine takes the credentials from its environment, which it inherits
    std::env::set_var("E2E_PG_USER", &server.user);
    let password = match &server.password {
        Some(p) => {
            std::env::set_var("E2E_PG_PASSWORD", p);
            ", password_env: E2E_PG_PASSWORD"
        }
        None => "",
    };
    let mut node = Node::prepare("logger-pg", project(), false);
    node.add_yaml(&format!(
        "logger:\n  destinations:\n    plant: {{type: postgres, host: '{}', port: {}, database: '{}', user_env: E2E_PG_USER{password}, tls: false}}\n",
        server.host, server.port, server.database
    ));
    let first = Timestamp::now();
    node.start();

    until("rows in the database", 60, || number(&server, &format!("SELECT count(*) FROM {COUNTS}")) >= 10);

    // the database goes away; the engine goes on
    let before = number(&server, &format!("SELECT count(*) FROM {COUNTS}"));
    server.stop();
    let down = Timestamp::now();
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(node.http("GET", "/health", "vera", None).0, 200, "polling goes on without the database");
    // and the engine is killed during the outage: what was queued is on disk
    let mut rows_made = vec![made(&node, "rows").expect("rows")];
    let mut lives = vec![Life { from: first, counts: made(&node, "counts").expect("rows") }];
    node.stop();
    let second = Timestamp::now();
    node.start();
    std::thread::sleep(Duration::from_secs(4));
    until("the second life to log", 60, || made(&node, "counts").is_some_and(|m| m.rows >= 5));
    rows_made.push(made(&node, "rows").expect("rows"));
    lives.push(Life { from: second, counts: made(&node, "counts").expect("rows") });
    let up = Timestamp::now();
    server.start();

    until("the backlog to be written", 60, || {
        number(&server, &format!("SELECT count(*) FROM {COUNTS} WHERE time > '{}'", up.rfc3339(Digits::Micros))) >= 5
    });
    node.stop();

    let runs = assert_counts(&server, COUNTS, &lives);
    for (i, run) in runs.iter().enumerate() {
        let within = within(&lives, i);
        assert_arrived(&server, ROWS, &within, &rows_made[i]);
        // the engine counts a row once it is queued. That none was lost before that, at the start of the logger, shows
        // the other group: both start together, so the counter's rows begin no later than at the first value it saw
        let seen = format!("SELECT value FROM {ROWS} WHERE tag = 'Sim/S1/N' AND value IS NOT NULL AND {within}");
        let seen = number(&server, &format!("{seen} ORDER BY time LIMIT 1"));
        assert!(run[0] <= seen, "life {i}: the logger saw {seen} and logged from {} on: {run:?}", run[0]);
    }
    // the first life made rows through the whole outage until it was killed: far more than were in before
    assert!(runs[0].len() as i64 >= before + 15, "{before} before the outage, {} in the first run", runs[0].len());

    // the interval group: rows from during the outage arrived, none twice
    let during = number(
        &server,
        &format!(
            "SELECT count(*) FROM {ROWS} WHERE time > '{}' AND time < '{}'",
            down.rfc3339(Digits::Micros),
            up.rfc3339(Digits::Micros)
        ),
    );
    assert!(during >= 40, "rows made while the database was down: {during}");
    assert_eq!(
        number(&server, &format!("SELECT count(*) - count(DISTINCT (time, tag)) FROM {ROWS}")),
        0,
        "no row twice"
    );
    assert_eq!(server.query(&format!("SELECT DISTINCT value FROM {ROWS} WHERE tag = 'Sim/S1/LEVEL'")), ["12.5"]);
}

/// Crash consistency against a real server: the connection is cut, the server crashes (no clean shutdown, recovery at
/// the next start) and the engine is killed, in turn and repeatedly, while the logger writes a counter. In the order of
/// insertion each life of the engine's counter runs without a gap or a repeat and holds every row the engine says it
/// made: nothing is lost or written twice, however the batch in flight ended (the rows and the logger's position are one
/// transaction).
#[test]
#[ignore = "needs a PostgreSQL server (CI job: data logger against PostgreSQL)"]
fn connection_resets_server_crashes_and_engine_kills_lose_and_repeat_no_row() {
    let _one = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let mut server = Pg::from_env_or_local("crash");
    let table = "logger_crash_counts";
    for t in [table, "opentag_logger_state"] {
        server.query(&format!("DROP TABLE IF EXISTS {t}"));
    }
    server.query(&format!("CREATE TABLE {table} (seq bigserial, time timestamptz NOT NULL, n bigint)"));
    std::env::set_var("E2E_PG_USER", &server.user);
    let password = match &server.password {
        Some(p) => {
            std::env::set_var("E2E_PG_PASSWORD", p);
            ", password_env: E2E_PG_PASSWORD"
        }
        None => "",
    };
    let mut p = project();
    p["log_groups"] = json!([{"id": "counts", "select": {"include": ["Sim/S1/N"]}, "trigger": {"kind": "on_change"},
        "destination": "plant", "table": table, "layout": "wide", "create_table": false}]);
    let mut node = Node::prepare("logger-pg-crash", p, false);
    node.add_yaml(&format!(
        "logger:\n  destinations:\n    plant: {{type: postgres, host: '{}', port: {}, database: '{}', user_env: E2E_PG_USER{password}, tls: false}}\n",
        server.host, server.port, server.database
    ));

    // rows are written in the order they were made: with one made from now on, all before it are in the table
    let written_up_to_now = |server: &Pg| {
        let newer = format!("SELECT count(*) FROM {table} WHERE time > '{}'", Timestamp::now().rfc3339(Digits::Micros));
        until("the logger to write again", 60, || number(server, &newer) > 0);
    };
    let mut lives = Vec::new();
    let mut from = Timestamp::now();
    node.start();
    until("rows in the database", 60, || number(&server, &format!("SELECT count(*) FROM {table}")) >= 5);
    for cycle in 0..6u64 {
        std::thread::sleep(Duration::from_millis(700 + (cycle * 397) % 900));
        match cycle % 3 {
            0 => server.kill_connections(),
            1 => {
                server.crash();
                std::thread::sleep(Duration::from_secs(2));
                server.start();
            }
            _ => {
                lives.push(Life { from, counts: made(&node, "counts").expect("rows") });
                node.stop();
                from = Timestamp::now();
                node.start();
            }
        }
        written_up_to_now(&server);
    }
    lives.push(Life { from, counts: made(&node, "counts").expect("rows") });
    written_up_to_now(&server);
    node.stop();

    assert_counts(&server, table, &lives);
}
