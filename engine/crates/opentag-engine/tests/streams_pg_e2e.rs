//! The SQL sink of the output streams against a **real** `opentag-engine run` and a real PostgreSQL: a stream writes a
//! simulator counter with `INSERT ... ON CONFLICT (key) DO NOTHING` keyed by the message's stable key, while the
//! database is stopped, crashed and the engine is killed. Every value is there once and in order, and a value the
//! database refuses (a CHECK) becomes a dead letter without stopping the stream.
//!
//! A second test is about a **named table** (D-684): the INSERT that OpenTag writes, with every type of field.
//!
//! A third is about a server that knows its users by their certificates (D-825).
//!
//! Ignored in the ordinary test run because it needs a server (see `logger_pg_e2e.rs` for how CI provides one).

#![cfg(unix)]

use std::time::Duration;

use opentag_testkit::pki::Authority;
use serde_json::json;

mod common;
use common::{stream_tables, until, Node};

#[path = "../../../north/datalogger/tests/pg/mod.rs"]
mod pg;
use pg::Pg;

const TABLE: &str = "streams_e2e_counts";
const LATE: &str = "streams_e2e_late";

/// The first test stops the server that both may share: one at a time.
static SERVER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn number(pg: &Pg, sql: &str) -> i64 {
    pg.query(sql)[0].parse().unwrap()
}

fn project() -> serde_json::Value {
    json!({"version": 2, "revision": 1, "name": "streams-pg-e2e",
    "channels": [{"name": "Sim", "devices": [{"id": "Sim/S1", "channel": "Sim", "name": "S1", "driver": "simulator",
        "host": "sim", "port": 0, "scan_ms": 200, "min_scan_ms": 200,
        "tags": [{"name": "N", "address": "COUNTER", "dtype": "int32"}]}]}],
    "streams": [{"id": "to-db", "select": {"include": ["Sim/S1/N"]}, "trigger": {"kind": "on_change"},
        "shape": {"kind": "template", "content_type": "json", "template": "{\"ts\":\"{{at | iso}}\",\"value\":{{value | json}}}"},
        "sink": {"type": "sql", "connection": "hist",
                 "statement": format!("INSERT INTO {TABLE} (key, ts, value) VALUES ($1, $2::timestamptz, $3::bigint) ON CONFLICT (key) DO NOTHING"),
                 "params": ["_key", "ts", "value"]},
        "delivery": {"retry": {"initial_ms": 100, "max_ms": 500}}}]})
}

#[test]
#[ignore = "needs the PostgreSQL server programs (CI job: data logger against PostgreSQL)"]
fn a_stream_logs_in_with_a_certificate() {
    let (ca, other) = (Authority::new(), Authority::new());
    let server = Pg::with_certificates("streams-mtls", &ca);
    server.query(&format!("CREATE TABLE {TABLE} (seq bigserial, key text PRIMARY KEY, ts timestamptz, value bigint)"));
    let connection = |own: Option<opentag_testkit::pki::Signed>| {
        let own = own.map(|own| (own.certificate, own.private_key)).unzip();
        json!({"type": "postgres", "host": server.host, "port": server.port, "database": server.database,
               "user_env": "E2E_PG_CERT_USER", "ca_file": ca.ca_file, "certificate": own.0, "private_key": own.1})
    };
    let mut node = Node::prepare("streams-pg-mtls", project(), false);
    node.set_env("E2E_PG_CERT_USER", "postgres");
    let connections = json!({"hist": connection(Some(ca.sign("postgres"))), "no-certificate": connection(None),
                             "stranger": connection(Some(other.sign("postgres")))});
    node.add_yaml(&format!("connections: {connections}\n"));
    node.start();
    until("rows in the database", 60, || number(&server, &format!("SELECT count(*) FROM {TABLE}")) >= 5);
    assert!(node.try_connection("hist").0);
    for name in ["no-certificate", "stranger"] {
        let (works, why) = node.try_connection(name);
        eprintln!("{name}: {why}");
        assert!(!works && why.contains("certificate"), "{name}: {why}");
    }
    node.stop();
}

/// A node with that project and a connection `hist` to the server, not started.
fn node_for(server: &Pg, name: &str, project: serde_json::Value) -> Node {
    std::env::set_var("E2E_PG_USER", &server.user);
    let password = match &server.password {
        Some(p) => {
            std::env::set_var("E2E_PG_PASSWORD", p);
            ", password_env: E2E_PG_PASSWORD"
        }
        None => "",
    };
    let node = Node::prepare(name, project, false);
    node.add_yaml(&format!(
        "connections:\n  hist: {{type: postgres, host: '{}', port: {}, database: '{}', user_env: E2E_PG_USER{password}, tls: false}}\n",
        server.host, server.port, server.database
    ));
    node
}

#[test]
#[ignore = "needs a PostgreSQL server (CI job: data logger against PostgreSQL)"]
fn a_stream_writes_every_message_once_through_outages_crashes_and_a_refused_row() {
    let _one = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let mut server = Pg::from_env_or_local("streams");
    server.query(&format!("DROP TABLE IF EXISTS {TABLE}"));
    // the database refuses the value 5: that message is a dead letter, the others go on
    server.query(&format!(
        "CREATE TABLE {TABLE} (seq bigserial, key text PRIMARY KEY, ts timestamptz NOT NULL, value bigint CHECK (value <> 5))"
    ));
    let mut node = node_for(&server, "streams-pg", project());
    node.start();
    let (works, found) = node.try_connection("hist");
    assert!(works, "{found}");

    until("rows in the database", 90, || number(&server, &format!("SELECT count(*) FROM {TABLE}")) >= 10);
    let status = node.http("GET", "/api/v1/north/streams-hist/outbox", "vera", None).1;
    assert_eq!(status["kind"], "streams", "{status}");

    // the database is gone; the stream goes on and its messages wait; the engine is killed meanwhile
    server.stop();
    std::thread::sleep(Duration::from_secs(4));
    node.stop();
    node.start();
    std::thread::sleep(Duration::from_secs(3));
    // the server dies without a clean shutdown, and comes back
    server.start();
    until("the backlog to be written", 90, || {
        number(&server, &format!("SELECT count(*) FROM {TABLE} WHERE value > 12")) >= 5
    });
    server.crash();
    std::thread::sleep(Duration::from_secs(2));
    server.start();
    until("rows after the crash", 90, || {
        let n = number(&server, &format!("SELECT max(seq) FROM {TABLE}"));
        std::thread::sleep(Duration::from_millis(1500));
        number(&server, &format!("SELECT max(seq) FROM {TABLE}")) > n
    });
    until("the restarted engine to write its own rows", 90, || {
        stream_tables::restarted(&server.query(&format!("SELECT value FROM {TABLE} ORDER BY seq")))
    });
    // the stream's own account of it: the refused messages are dead letters, with the database's reason
    let dead = node.http("GET", "/api/v1/streams/to-db/dead", "vera", None).1;
    assert!(dead.to_string().contains("23514"), "a CHECK violation (SQLSTATE 23514) is the reason: {dead}");
    node.stop();

    let values: Vec<i64> =
        server.query(&format!("SELECT value FROM {TABLE} ORDER BY seq")).iter().map(|v| v.parse().unwrap()).collect();
    // the counter runs from 1 in each life of the engine; the refused 5 is missing from each life
    let mut runs: Vec<Vec<i64>> = vec![Vec::new()];
    for v in &values {
        if runs.last().unwrap().last().is_some_and(|last| v <= last) {
            runs.push(Vec::new());
        }
        runs.last_mut().unwrap().push(*v);
    }
    assert_eq!(runs.len(), 2, "one run per life of the engine, nothing written twice: {values:?}");
    for run in &runs {
        for w in run.windows(2) {
            let gap_is_the_refused_five = w[0] == 4 && w[1] == 6;
            assert!(w[1] == w[0] + 1 || gap_is_the_refused_five, "a value is missing: {values:?}");
        }
    }
    assert!(!values.contains(&5), "the refused value was written: {values:?}");
    assert_eq!(number(&server, &format!("SELECT count(*) - count(DISTINCT key) FROM {TABLE}")), 0);
}

/// Two streams share the connection, and the table of the second is missing: its messages wait and are tried again, and what
/// came before them in the same batch is written meanwhile, once (D-727).
#[test]
#[ignore = "needs a PostgreSQL server (CI job: data logger against PostgreSQL)"]
fn a_stream_writes_what_came_before_a_statement_that_waits() {
    let _one = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let mut server = Pg::from_env_or_local("streams-late");
    let columns = "(seq bigserial, key text NOT NULL, ts timestamptz NOT NULL, value bigint)";
    server.query(&format!("DROP TABLE IF EXISTS {TABLE}, {LATE}"));
    server.query(&format!("CREATE TABLE {TABLE} {columns}"));
    let mut two = project();
    let mut late = two["streams"][0].clone();
    late["id"] = json!("to-db-late");
    let statement = late["sink"]["statement"].as_str().unwrap().replace(TABLE, LATE);
    late["sink"]["statement"] = json!(statement);
    two["streams"].as_array_mut().unwrap().push(late);
    // a statement that writes a repeated message twice
    for stream in two["streams"].as_array_mut().unwrap() {
        let statement = stream["sink"]["statement"].as_str().unwrap().replace(" ON CONFLICT (key) DO NOTHING", "");
        stream["sink"]["statement"] = json!(statement);
    }
    let mut node = node_for(&server, "streams-pg-late", two);
    // messages of both streams wait together
    server.stop();
    node.start();
    let waiting = || node.http("GET", "/api/v1/north/streams-hist/outbox", "vera", None).1["messages"].as_u64();
    until("messages of both streams", 30, || waiting().unwrap_or(0) >= 6);
    server.start();
    let written = |table: &str| number(&server, &format!("SELECT count(*) FROM {table}"));
    until("the first message", 60, || written(TABLE) >= 1);
    until("the reason", 30, || {
        node.http("GET", "/api/v1/streams/_status", "vera", None)
            .1
            .to_string()
            .contains(&format!("{LATE}\\\" does not exist"))
    });
    server.query(&format!("CREATE TABLE {LATE} {columns}"));
    until("the rows of both", 60, || written(TABLE) >= 5 && written(LATE) >= 5);
    drop(node);
    for table in [TABLE, LATE] {
        assert_eq!(number(&server, &format!("SELECT count(*) - count(DISTINCT key) FROM {table}")), 0, "{table}");
        // the value 1 may have been read before the streams began to listen
        assert!(
            (1..=2).contains(&number(&server, &format!("SELECT min(value) FROM {table}"))),
            "{table}: from the first on"
        );
        let missing = number(&server, &format!("SELECT max(value) - min(value) + 1 - count(*) FROM {table}"));
        assert_eq!(missing, 0, "{table}: one after the other");
    }
}

/// A stream that names a table instead of a statement: every type of field arrives as its column's type, a table in a schema and
/// a column with a capital and a reserved name work, and a row sent twice is there once, without an error.
#[test]
#[ignore = "needs a PostgreSQL server (CI job: data logger against PostgreSQL)"]
fn a_named_table_gets_typed_rows_once_each() {
    use stream_tables::{all_written, delete_outboxes, previewed, state, NAME, READINGS, SNAPSHOT};
    let _one = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let server = Pg::from_env_or_local("streams-tables");
    server.query("DROP SCHEMA IF EXISTS e2e_plant CASCADE");
    server.query("CREATE SCHEMA e2e_plant");
    server.query(&format!(
        "CREATE TABLE e2e_plant.{READINGS} (seq bigserial, uid text PRIMARY KEY, ts timestamptz NOT NULL, \"Order\" text NOT NULL, \
         value double precision, n integer, raw text, made_ms bigint, quality text, site varchar(20))"
    ));
    server.query(&format!(
        "CREATE TABLE e2e_plant.{SNAPSHOT} (ts timestamptz, n bigint, temp_f numeric(8,2), running boolean, name text, never timestamptz)"
    ));
    let project = stream_tables::project("e2e_plant.");
    let mut node = node_for(&server, "streams-pg-tables", project.clone());
    node.start();
    let rows = || number(&server, &format!("SELECT count(*) FROM e2e_plant.{READINGS}"));
    until("rows in both tables", 90, || {
        rows() >= 5 && number(&server, &format!("SELECT count(*) FROM e2e_plant.{SNAPSHOT} WHERE n > 1")) >= 2
    });
    all_written(&node, "readings", rows);
    let n = number(&server, &format!("SELECT max(n) FROM e2e_plant.{READINGS}"));

    let first = server.query(&format!(
        "SELECT \"Order\", value, n, raw, quality, site, abs(extract(epoch FROM now() - ts)) < 120, \
         abs(made_ms - extract(epoch FROM ts) * 1000) < 60000 FROM e2e_plant.{READINGS} WHERE n = {n}"
    ));
    assert_eq!(first, [format!("Sim/S1/N|{n}000|{n}|{n}|good|Plant A|t|t")]);
    let snap = server.query(&format!(
        "SELECT temp_f, running, name, never IS NULL, abs(extract(epoch FROM now() - ts)) < 120 FROM e2e_plant.{SNAPSHOT} WHERE n > 1 LIMIT 1"
    ));
    assert_eq!(snap, [format!("212.00|t|{NAME}|t|t")]);
    // the field that did not fit its type is said, the rows are written
    let st = state(&node, "snapshot");
    assert!(st.to_string().contains("never"), "{st}");
    assert_eq!(node.http("GET", "/api/v1/streams/readings/dead", "vera", None).1["count"].as_u64().unwrap_or(0), 0);

    // the same row twice (what happens when a connection is lost after the row was written): one row, no error
    let (statement, values) = previewed(&node, &project, 0);
    let values: Vec<String> =
        values.iter().map(|v| v.as_ref().map_or("NULL".into(), |v| format!("'{}'", v.replace('\'', "''")))).collect();
    let types = vec!["text"; values.len()].join(", ");
    let run = format!("EXECUTE s({})", values.join(", "));
    server.query(&format!("PREPARE s({types}) AS {statement}; {run}; {run}"));
    let key = &values[0];
    assert_eq!(number(&server, &format!("SELECT count(*) FROM e2e_plant.{READINGS} WHERE uid = {key}")), 1);

    // the outbox is deleted and the messages count from 1 again: the new rows are not taken for the old ones
    node.stop();
    delete_outboxes(&node);
    let before = rows();
    node.start();
    until("rows of the new outbox", 90, || rows() >= before + 5);
    all_written(&node, "readings", || rows() - before);
    node.stop();
}
