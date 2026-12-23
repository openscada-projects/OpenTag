//! What the tests of a named table (D-684) share between the three databases: a stream with a row per reading and one with a
//! row of all tags, every type of field in them, and what the engine is asked about them.

use serde_json::{json, Value};

use super::{until, Node};

pub const READINGS: &str = "streams_e2e_readings";
pub const SNAPSHOT: &str = "streams_e2e_snapshot";

/// The text the string tag has: quotes, a backslash and letters outside ASCII must arrive as they are.
pub const NAME: &str = "Pump 'A' \\ \u{fc}\u{3a9}";

/// `prefix` is put before the table names (a schema and its dot, or nothing).
pub fn project(prefix: &str) -> Value {
    let tag = |name: &str, address: &str, dtype: &str| json!({"name": name, "address": address, "dtype": dtype});
    json!({"version": 2, "revision": 1, "name": "streams-tables-e2e",
    "channels": [{"name": "Sim", "devices": [{"id": "Sim/S1", "channel": "Sim", "name": "S1", "driver": "simulator",
        "host": "sim", "port": 0, "scan_ms": 200, "min_scan_ms": 200,
        "tags": [tag("N", "COUNTER", "int32"), tag("TEMP", "CONST(100)", "float64"), tag("RUN", "CONST(true)", "bool"),
                 tag("NAME", &format!("CONST(\"{}\")", NAME.replace('\\', "\\\\")), "string")]}]}],
    "streams": [
        {"id": "readings", "select": {"include": ["Sim/S1/N"]}, "trigger": {"kind": "on_change"},
         "shape": {"kind": "fields", "fields": [
            {"name": "ts", "source": "time"}, {"name": "Order", "source": "path"},
            {"name": "value", "source": "value", "type": "number", "convert": {"from": "km", "to": "m"}, "round": 1},
            {"name": "n", "source": "value", "type": "integer"}, {"name": "raw", "source": "value", "type": "text"},
            {"name": "made_ms", "source": "at", "type": "integer"}, {"name": "quality", "source": "quality"},
            {"name": "site", "source": "fixed", "value": "Plant A"}]},
         "sink": {"type": "sql", "connection": "hist", "table": format!("{prefix}{READINGS}"), "key_column": "uid"},
         "delivery": {"retry": {"initial_ms": 100, "max_ms": 500}}},
        {"id": "snapshot", "select": {"include": ["Sim/S1/*"]}, "trigger": {"kind": "interval", "every_ms": 500},
         "shape": {"kind": "fields", "rows": "snapshot", "fields": [
            {"name": "ts", "source": "at"},
            {"name": "n", "source": "value", "tag": "Sim/S1/N", "type": "integer"},
            {"name": "temp_f", "source": "value", "tag": "Sim/S1/TEMP", "type": "number",
             "convert": {"from": "degC", "to": "degF"}, "round": 2},
            {"name": "running", "source": "value", "tag": "Sim/S1/RUN", "type": "boolean"},
            {"name": "name", "source": "value", "tag": "Sim/S1/NAME", "type": "text"},
            // a number is no time: the column gets a null, and the row is written
            {"name": "never", "source": "value", "tag": "Sim/S1/N", "type": "time"}]},
         "sink": {"type": "sql", "connection": "hist", "table": format!("{prefix}{SNAPSHOT}")},
         "delivery": {"retry": {"initial_ms": 100, "max_ms": 500}}}]})
}

/// The statement of a stream as the preview shows it, and the value of each of its parameters for the first message.
pub fn previewed(node: &Node, project: &Value, stream: usize) -> (String, Vec<Option<String>>) {
    let body = json!({"stream": project["streams"][stream]});
    let (status, r) = node.http("POST", "/api/v1/streams/_preview", "ada", Some(&body));
    assert_eq!((status, r["ok"].as_bool()), (200, Some(true)), "{r}");
    let row = r["messages"][0]["row"].as_array().expect("a row").iter();
    (
        r["statement"].as_str().expect("a statement").to_string(),
        row.map(|c| c["value"].as_str().map(str::to_string)).collect(),
    )
}

/// The state of a stream: how many messages did not fit, and the last thing it said.
pub fn state(node: &Node, id: &str) -> Value {
    let all = node.http("GET", "/api/v1/streams/_status", "vera", None).1;
    all["streams"].as_array().unwrap().iter().find(|s| s["id"] == id).cloned().unwrap_or_default()
}

/// Every message the stream has made since the engine started is a row. Which values it has seen is another matter: the
/// devices are polled a moment before the streams run, so a counter need not begin at 1 in the table.
pub fn all_written(node: &Node, id: &str, rows: impl Fn() -> i64) {
    until("a row for every message", 30, || {
        // the rows first: a message made in between must not stand in for one that is missing
        let written = rows();
        state(node, id)["queued"].as_i64() == Some(written)
    });
}

/// Has the engine written since it was started again? Its counter starts at 1 then. The backlog of its first life can be any
/// size, so a number of rows does not say it.
pub fn restarted(values: &[String]) -> bool {
    let values: Vec<i64> = values.iter().filter_map(|v| v.parse().ok()).collect();
    values.windows(2).any(|w| w[1] <= w[0])
}

/// The outbox files of a stopped node are deleted (an operator does this to drop a backlog): its rows count from 1 again.
pub fn delete_outboxes(node: &Node) {
    let dir = node.dir.join("data/outbox");
    assert!(std::fs::read_dir(&dir).is_ok_and(|d| d.count() > 0), "no outbox file in {}", dir.display());
    std::fs::remove_dir_all(&dir).unwrap();
}
