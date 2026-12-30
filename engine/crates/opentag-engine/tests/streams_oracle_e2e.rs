//! The SQL sink of the output streams for Oracle (D-828) against a **real** `opentag-engine run` and a real database: a stream
//! writes a simulator counter with a hint that leaves a row alone whose key is there, while the database is stopped and the
//! engine is killed. Every value is there once and in order, and a value the database refuses (a CHECK) becomes a dead letter
//! without stopping the stream.
//!
//! Other tests are about a **named table** (D-684): the INSERT that OpenTag writes, with every type of field; and about the
//! encrypted connection, here to a server with TLS in front of the database.
//!
//! Only in a build with the feature `oracle`, and ignored in the ordinary test run because it needs a server:
//! `cargo test -p opentag-engine --features oracle --test streams_oracle_e2e -- --ignored`. Environment: `OPENTAG_TEST_ORACLE_HOST`,
//! `_PORT`, `_USER`, `_PASSWORD`, `_SERVICE`, and the shell commands `_STOP` and `_START` that stop and start it. With
//! `_TLS_PORT` and `_TLS_CA_FILE` the encrypted port of the database itself is used too.

#![cfg(all(unix, feature = "oracle"))]

use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use opentag_testkit::pki::Authority;
use opentag_tls::TlsAcceptor;
use oracledb::{Config, Connection};
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};

mod common;
use common::{stream_tables, until, Node};

const TABLE: &str = "STREAMS_E2E_COUNTS";

/// The tests share the server and the first stops it: one at a time.
static SERVER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn var(n: &str) -> String {
    std::env::var(format!("OPENTAG_TEST_ORACLE_{n}")).unwrap_or_else(|_| panic!("OPENTAG_TEST_ORACLE_{n} is not set"))
}

fn sh(line: &str) {
    let out = Command::new("sh").arg("-c").arg(line).output().unwrap();
    assert!(
        out.status.success(),
        "{line}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn login() -> Result<Connection, oracledb::Error> {
    let config = Config::default().set_credentials(&var("USER"), &var("PASSWORD"));
    let address = format!("{}:{}/{}", var("HOST"), var("PORT"), var("SERVICE"));
    let config = config.set_transport_connect_timeout(Some(Duration::from_secs(5)));
    let connection = oracledb::connect(config.set_connect_string(&address)?)?;
    connection.set_call_timeout(Some(Duration::from_secs(20)))?;
    connection.execute("ALTER SESSION SET TIME_ZONE = '+00:00' NLS_NUMERIC_CHARACTERS = '.,'", &[])?;
    Ok(connection)
}

/// Run `sql` and return the first column of every row, which must be a text.
fn try_query(sql: &str) -> Result<Vec<String>, String> {
    let ask = || {
        let connection = login()?;
        let rows = connection.query(sql, &[])?;
        rows.map(|row| Ok(row?.get::<Option<String>>(0)?.unwrap_or_default())).collect::<Result<_, oracledb::Error>>()
    };
    ask().map_err(|e| e.to_string())
}

fn query(sql: &str) -> Vec<String> {
    try_query(sql).unwrap_or_else(|e| panic!("{sql}: {e}"))
}

fn number(what: &str, from: &str) -> i64 {
    query(&format!("SELECT TO_CHAR({what}) FROM {from}"))[0].parse().unwrap()
}

fn run(sql: &str) {
    let connection = login().unwrap();
    connection.execute(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"));
    connection.commit().unwrap();
}

/// A table that is not there from an earlier run.
fn create(table: &str, columns: &str) {
    if number("count(*)", &format!("user_tables WHERE table_name = '{}'", table.to_uppercase())) > 0 {
        run(&format!("DROP TABLE {table} PURGE"));
    }
    run(&format!("CREATE TABLE {table} ({columns})"));
}

fn answers() -> bool {
    try_query("SELECT 'yes' FROM dual").is_ok()
}

/// A node whose connection `hist` goes to `address` (a host and a port), with the `settings` for the encryption.
fn node(name: &str, project: serde_json::Value, address: (&str, &str), settings: &str) -> Node {
    std::env::set_var("E2E_ORA_USER", var("USER"));
    std::env::set_var("E2E_ORA_PASSWORD", var("PASSWORD"));
    let node = Node::prepare(name, project, false);
    node.add_yaml(&format!(
        "connections:\n  hist: {{type: oracle, host: '{}', port: {}, service: '{}', user_env: E2E_ORA_USER, password_env: E2E_ORA_PASSWORD, {settings}}}\n",
        address.0,
        address.1,
        var("SERVICE")
    ));
    node
}

fn project() -> serde_json::Value {
    json!({"version": 2, "revision": 1, "name": "streams-oracle-e2e",
    "channels": [{"name": "Sim", "devices": [{"id": "Sim/S1", "channel": "Sim", "name": "S1", "driver": "simulator",
        "host": "sim", "port": 0, "scan_ms": 200, "min_scan_ms": 200,
        "tags": [{"name": "N", "address": "COUNTER", "dtype": "int32"}]}]}],
    "streams": [{"id": "to-db", "select": {"include": ["Sim/S1/N"]}, "trigger": {"kind": "on_change"},
        "shape": {"kind": "template", "content_type": "json", "template": "{\"value\":{{value | json}}}"},
        "sink": {"type": "sql", "connection": "hist",
                 // `:1` twice, and out of order: the parameters go by their numbers
                 "statement": format!("INSERT /*+ IGNORE_ROW_ON_DUPKEY_INDEX({TABLE}(k)) */ INTO {TABLE} (value, k, same) VALUES (:2, :1, :1)"),
                 "params": ["_key", "value"]},
        "delivery": {"retry": {"initial_ms": 100, "max_ms": 500}}}]})
}

fn create_counts() {
    create(
        TABLE,
        "seq NUMBER GENERATED ALWAYS AS IDENTITY, k VARCHAR2(190) PRIMARY KEY, same VARCHAR2(190), \
         value NUMBER(19), CONSTRAINT not_five CHECK (value <> 5)",
    );
}

#[test]
#[ignore = "needs an Oracle database (OPENTAG_TEST_ORACLE_*)"]
fn a_stream_writes_every_message_once_through_an_outage_a_kill_and_a_refused_row() {
    let _one = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    until("the server to answer", 180, answers);
    create_counts();
    let mut node = node("streams-oracle", project(), (&var("HOST"), &var("PORT")), "tls: false");
    node.start();
    let (works, found) = node.try_connection("hist");
    assert!(works, "{found}");
    until("rows in the database", 60, || number("count(*)", TABLE) >= 10);

    // the database goes away; the stream goes on and its messages wait; the engine is killed meanwhile
    sh(&var("STOP"));
    until("the server to stop", 60, || !answers());
    std::thread::sleep(Duration::from_secs(4));
    let (works, found) = node.try_connection("hist");
    assert!(!works, "{found}");
    node.stop();
    node.start();
    std::thread::sleep(Duration::from_secs(3));
    sh(&var("START"));
    until("the server to answer", 180, answers);
    let values = || try_query(&format!("SELECT TO_CHAR(value) FROM {TABLE} ORDER BY seq"));
    until("the restarted engine to write its own rows", 120, || {
        values().is_ok_and(|values| stream_tables::restarted(&values))
    });

    let dead = node.http("GET", "/api/v1/streams/to-db/dead", "vera", None).1;
    assert!(dead.to_string().contains("ORA-02290"), "a CHECK violation is the reason: {dead}");
    node.stop();

    let values: Vec<i64> = values().unwrap().iter().map(|v| v.parse().unwrap()).collect();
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
            assert!(w[1] == w[0] + 1 || (w[0] == 4 && w[1] == 6), "a value is missing: {values:?}");
        }
    }
    assert!(!values.contains(&5), "the refused value was written: {values:?}");
    assert_eq!(number("count(*)", &format!("{TABLE} WHERE same <> k")), 0);
}

/// A stream that names a table instead of a statement: every type of field arrives as its column's type, a table in a schema and
/// a column with a reserved name work, and a row sent twice is there once, without an error.
#[test]
#[ignore = "needs an Oracle database (OPENTAG_TEST_ORACLE_*)"]
fn a_named_table_gets_typed_rows_once_each() {
    use stream_tables::{all_written, delete_outboxes, previewed, state, NAME, READINGS, SNAPSHOT};
    let _one = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    until("the server to answer", 180, answers);
    create(
        READINGS,
        "seq NUMBER GENERATED ALWAYS AS IDENTITY, \"UID\" VARCHAR2(190) NOT NULL UNIQUE, \
         ts TIMESTAMP(3) WITH TIME ZONE NOT NULL, \"ORDER\" VARCHAR2(100) NOT NULL, value BINARY_DOUBLE, n NUMBER(10), \
         \"RAW\" VARCHAR2(20), made_ms NUMBER(19), quality VARCHAR2(20), site VARCHAR2(20)",
    );
    create(
        SNAPSHOT,
        "ts TIMESTAMP(3), n NUMBER(19), temp_f NUMBER(8,2), running NUMBER(1), name CLOB, never TIMESTAMP(3)",
    );
    let project = stream_tables::project(&format!("{}.", var("USER")));
    let mut node = node("streams-oracle-tables", project.clone(), (&var("HOST"), &var("PORT")), "tls: false");
    node.start();
    let rows = || number("count(*)", READINGS);
    until("rows in both tables", 90, || rows() >= 5 && number("count(*)", &format!("{SNAPSHOT} WHERE n > 1")) >= 2);
    all_written(&node, "readings", rows);
    let n = number("MAX(n)", READINGS);

    // the times are UTC
    let near = |a: &str, b: &str, seconds: u32| {
        format!("CASE WHEN ABS(CAST({a} AS DATE) - CAST({b} AS DATE)) * 86400 < {seconds} THEN 1 ELSE 0 END")
    };
    let first = query(&format!(
        "SELECT \"ORDER\" || '|' || TO_CHAR(value, 'FM999999990') || '|' || n || '|' || \"RAW\" || '|' || quality || '|' || site || '|' || \
         TO_CHAR(ts, 'TZH:TZM') || '|' || {} || '|' || {} FROM {READINGS} WHERE n = {n}",
        near("SYS_EXTRACT_UTC(ts)", "SYS_EXTRACT_UTC(SYSTIMESTAMP)", 120),
        near("SYS_EXTRACT_UTC(ts)", "(DATE '1970-01-01' + made_ms / 86400000)", 60)
    ));
    assert_eq!(first, [format!("Sim/S1/N|{n}000|{n}|{n}|good|Plant A|+00:00|1|1")]);
    let snap = query(&format!(
        "SELECT TO_CHAR(temp_f) || '|' || running || '|' || NVL2(never, 0, 1) || '|' || TO_CHAR(name) FROM {SNAPSHOT} \
         WHERE n > 1 FETCH FIRST 1 ROW ONLY"
    ));
    assert_eq!(snap, [format!("212|1|1|{NAME}")]);
    let st = state(&node, "snapshot");
    assert!(st.to_string().contains("never"), "{st}");

    // the same row twice (what happens when a connection is lost after the row was written): one row, no error
    let (statement, values) = previewed(&node, &project, 0);
    let connection = login().unwrap();
    for written in [1, 0] {
        let names: Vec<String> = (1..=values.len()).map(|n| n.to_string()).collect();
        let named: Vec<(&str, &dyn oracledb::ToDbValue)> =
            names.iter().zip(&values).map(|(n, v)| (n.as_str(), v as &dyn oracledb::ToDbValue)).collect();
        assert_eq!(connection.execute_named(&statement, &named).unwrap().rows_affected(), written);
    }
    connection.commit().unwrap();
    let key = values[0].as_ref().unwrap();
    assert_eq!(number("count(*)", &format!("{READINGS} WHERE \"UID\" = '{key}'")), 1);

    // the outbox is deleted and the messages count from 1 again: the new rows are not taken for the old ones
    node.stop();
    delete_outboxes(&node);
    let before = rows();
    node.start();
    until("rows of the new outbox", 90, || rows() >= before + 5);
    all_written(&node, "readings", || rows() - before);
    node.stop();
}

/// A server with TLS on `127.0.0.1` in front of the database, which sees the connection without it.
async fn in_front_of_the_database(tls: Arc<rustls::ServerConfig>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let database = format!("{}:{}", var("HOST"), var("PORT"));
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let (tls, database) = (TlsAcceptor::from(tls.clone()), database.clone());
            tokio::spawn(async move {
                let Ok(mut client) = tls.accept(client).await else { return };
                let Ok(mut server) = TcpStream::connect(&database).await else { return };
                let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
            });
        }
    });
    port
}

/// The server is verified with the authority of `ca_file`, for the name that the connection has; without the right one nothing
/// is written and the connection says why.
#[test]
#[ignore = "needs an Oracle database (OPENTAG_TEST_ORACLE_*)"]
fn the_encrypted_connection_needs_a_server_it_can_verify() {
    let _one = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    until("the server to answer", 180, answers);
    create_counts();
    let (ca, other) = (Authority::new(), Authority::new());
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let right = rt.block_on(in_front_of_the_database(Authority::open_server(&ca.sign("db"))));
    let elsewhere = rt.block_on(in_front_of_the_database(Authority::open_server(&ca.sign_for("x", &["db.example"]))));
    let ca_file = |authority: &Authority| format!("tls: true, ca_file: '{}'", authority.ca_file);
    for (name, port, settings, says) in [
        ("other", right, ca_file(&other), "name the file of the right one in ca_file"),
        ("system", right, "tls: true".to_string(), "name the file of the right one in ca_file"),
        ("name", elsewhere, ca_file(&ca), "not valid for name"),
    ] {
        let mut node =
            node(&format!("streams-oracle-tls-{name}"), project(), ("127.0.0.1", &port.to_string()), &settings);
        node.start();
        let (works, found) = node.try_connection("hist");
        assert!(!works && found.contains(says), "{name}: {found}");
        until("the refusal to show", 60, || {
            let status = node.http("GET", "/api/v1/streams/_status", "vera", None).1.to_string();
            status.contains(says)
        });
        node.stop();
        assert_eq!(number("count(*)", TABLE), 0, "nothing was written over a connection that was not trusted");
    }
    let mut ways = vec![("127.0.0.1".to_string(), right.to_string(), ca_file(&ca))];
    if let Ok(port) = std::env::var("OPENTAG_TEST_ORACLE_TLS_PORT") {
        ways.push((var("HOST"), port, format!("tls: true, ca_file: '{}'", var("TLS_CA_FILE"))));
    }
    for (i, (host, port, settings)) in ways.iter().enumerate() {
        let before = number("count(*)", TABLE);
        let mut node = node(&format!("streams-oracle-tls-{i}"), project(), (host, port), settings);
        node.start();
        let (works, found) = node.try_connection("hist");
        assert!(works, "{found}");
        until("rows over the encrypted connection", 60, || number("count(*)", TABLE) >= before + 5);
        node.stop();
    }
}
