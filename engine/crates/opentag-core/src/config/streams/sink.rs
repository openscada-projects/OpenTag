//! Where the messages of a stream go (RFC 0006 §6): one struct with its own rules for each kind of sink. A sink names a
//! connection of the node, never a host.
//!
//! A new kind is a struct with a `check`, its variant of [`SinkSpec`] and a line in the methods of the enum; what its target
//! may be when it is rendered is in `opentag_streams::shape`, and the engine sends it (`streams::sinks`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::sql::sql_placeholders;
use super::{is_slug, range};
use crate::config::logger::is_ident;

/// Where a message goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SinkSpec {
    Mqtt(MqttSink),
    Http(HttpSink),
    Sql(SqlSink),
    File(FileSink),
    Kafka(KafkaSink),
    Nats(NatsSink),
}

impl SinkSpec {
    /// The name of the connection the sink sends to.
    pub fn connection(&self) -> &str {
        match self {
            SinkSpec::Mqtt(s) => &s.connection,
            SinkSpec::Http(s) => &s.connection,
            SinkSpec::Sql(s) => &s.connection,
            SinkSpec::File(s) => &s.connection,
            SinkSpec::Kafka(s) => &s.connection,
            SinkSpec::Nats(s) => &s.connection,
        }
    }

    /// What the sink is (a `sql` sink takes a `postgres`, `mysql`, `sqlserver` or `oracle` connection).
    pub fn kind(&self) -> &'static str {
        match self {
            SinkSpec::Mqtt(_) => "mqtt",
            SinkSpec::Http(_) => "http",
            SinkSpec::Sql(_) => "sql",
            SinkSpec::File(_) => "file",
            SinkSpec::Kafka(_) => "kafka",
            SinkSpec::Nats(_) => "nats",
        }
    }

    /// Can this sink send through a connection of type `connection_kind`?
    pub fn accepts(&self, connection_kind: &str) -> bool {
        match self {
            SinkSpec::Sql(_) => matches!(connection_kind, "postgres" | "mysql" | "sqlserver" | "oracle"),
            other => other.kind() == connection_kind,
        }
    }

    /// The template of the topic, subject, path or file name.
    pub fn target(&self) -> &str {
        match self {
            SinkSpec::Mqtt(s) => &s.topic,
            SinkSpec::Http(s) => &s.path,
            // a SQL message has no target; the outbox row carries this word
            SinkSpec::Sql(_) => "sql",
            SinkSpec::File(s) => &s.path,
            SinkSpec::Kafka(s) => &s.topic,
            SinkSpec::Nats(s) => &s.subject,
        }
    }

    /// `at` ends in `.sink`.
    pub(super) fn check(&self, at: &str) -> Result<(), String> {
        if !is_slug(self.connection(), 40) {
            return Err(format!("{at}.connection: must be the name of a connection (a slug)"));
        }
        match self {
            SinkSpec::Mqtt(s) => s.check(at),
            SinkSpec::Http(s) => s.check(at),
            SinkSpec::Sql(s) => s.check(at),
            SinkSpec::File(s) => s.check(at),
            SinkSpec::Kafka(s) => s.check(at),
            SinkSpec::Nats(s) => s.check(at),
        }
    }
}

/// A target with its `{{ }}` holes replaced by a letter, so that its literal parts can be checked. `field` is where it stands.
fn literal(field: &str, target: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = target;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let Some(j) = after.find("}}") else { return Err(format!("{field}: has a '{{{{' without a closing '}}}}'")) };
        out.push('x');
        rest = &after[j + 2..];
    }
    if rest.contains("}}") {
        return Err(format!("{field}: has a '}}}}' without an opening '{{{{'"));
    }
    out.push_str(rest);
    Ok(out)
}

// ------------------------------------------------------------------------------------------------------------- MQTT

/// A publish to the connection's broker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MqttSink {
    /// A name in the node's `connections` (type `mqtt`).
    pub connection: String,
    /// May hold `{{ }}` holes; no wildcards.
    pub topic: String,
    #[serde(default = "d_qos")]
    pub qos: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retain: bool,
}

fn d_qos() -> u8 {
    1
}

impl MqttSink {
    fn check(&self, at: &str) -> Result<(), String> {
        let (topic, qos) = (&self.topic, self.qos);
        let lit = literal(&format!("{at}.topic"), topic)?;
        let bad = lit.is_empty()
            || lit.contains(['+', '#', '\0'])
            || lit.starts_with('$')
            || lit.starts_with('/')
            || lit.ends_with('/')
            || lit.contains("//")
            || lit.len() > 1024;
        if bad {
            return Err(format!(
                "{at}.topic: must be a publish topic: no '+' or '#', no '$' first, no empty level, at most 1024 bytes (got {topic:?})"
            ));
        }
        if qos > 2 {
            return Err(format!("{at}.qos: must be 0, 1 or 2 (got {qos})"));
        }
        Ok(())
    }
}

// ------------------------------------------------------------------------------------------------------------- HTTP

/// A request to the connection's `base_url` plus `path`: 2xx is accepted, 408/425/429, 5xx and a timeout wait and are tried
/// again, any other answer rejects the message for good (a dead letter).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpSink {
    /// A name in the node's `connections` (type `http`).
    pub connection: String,
    /// May hold `{{ }}` holes; it is joined to the connection's `base_url`, never replaces it.
    pub path: String,
    #[serde(default)]
    pub method: HttpMethod,
    /// Fixed request headers; a message's own headers are added after these. Never a secret: the connection holds those.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    #[default]
    Post,
    Put,
    Patch,
}

impl HttpMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            HttpMethod::Post => "POST",
            HttpMethod::Put => "PUT",
            HttpMethod::Patch => "PATCH",
        }
    }
}

/// Is the header set by the connection or by the engine? Neither a stream nor a message may set it.
pub fn http_header_reserved(name: &str) -> bool {
    ["host", "content-length", "transfer-encoding", "connection", "authorization", "idempotency-key"]
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved))
}

impl HttpSink {
    fn check(&self, at: &str) -> Result<(), String> {
        let path = &self.path;
        let lit = literal(&format!("{at}.path"), path)?;
        if lit.is_empty()
            || lit.len() > 2048
            || lit.contains(['\0', '\\', ' ', '#'])
            || lit.contains("://")
            || lit.starts_with("//")
            || lit.split(['/', '?']).any(|seg| seg == "..")
            || lit.chars().any(char::is_control)
        {
            return Err(format!(
                "{at}.path: must be a path (and query) below the connection's base_url: no scheme, no '..', no '#' (got {path:?})"
            ));
        }
        if self.headers.len() > 32 {
            return Err(format!("{at}.headers: at most 32 headers"));
        }
        for (name, value) in &self.headers {
            let token =
                !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
            if !token || value.chars().any(char::is_control) {
                return Err(format!("{at}.headers.{name}: not a valid header name or value"));
            }
            if http_header_reserved(name) {
                return Err(format!("{at}.headers.{name}: set by the connection or by the engine, not by the stream"));
            }
        }
        Ok(())
    }
}

// -------------------------------------------------------------------------------------------------------------- SQL

/// One SQL statement per message, run on the connection's database: written here (`statement` and `params`), or by OpenTag for
/// a `table` whose columns are the fields of a `fields` shape (D-684). Exactly one of the two.
///
/// The shaped message must be a JSON object; `params` names the fields that become `$1`, `$2`, ... Every parameter
/// is sent as text, so the statement casts it (`$1::timestamptz`). The names `_key` (the message's stable
/// idempotency key, the same after every retry), `_uid` (the key and the frame's time), `_stream` and `_at` are
/// always available.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SqlSink {
    /// A name in the node's `connections` (type `postgres`, `mysql`, `sqlserver` or `oracle`).
    pub connection: String,
    /// One statement (INSERT, UPDATE, `INSERT ... ON CONFLICT`, or a call of a function); not a script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement: Option<String>,
    /// Field of the shaped JSON object for each `$n`, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<String>,
    /// `table` or `schema.table`, which exists already.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
    /// With `table`: a unique column that OpenTag fills with the row's own key, so that a row that is sent twice is
    /// written once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_column: Option<String>,
}

impl SqlSink {
    fn check(&self, at: &str) -> Result<(), String> {
        match (&self.statement, &self.table) {
            (None, Some(table)) => self.check_table(at, table),
            (Some(_), Some(_)) => Err(format!("{at}.table: a database sink has a table or a statement, not both")),
            (_, None) if self.key_column.is_some() => {
                Err(format!("{at}.key_column: only with a table (a statement names its own columns)"))
            }
            (None, None) => Err(format!("{at}.statement: a database sink needs a table or an SQL statement")),
            (Some(statement), None) => self.check_statement(at, statement),
        }
    }

    fn check_table(&self, at: &str, table: &str) -> Result<(), String> {
        let parts: Vec<&str> = table.split('.').collect();
        if parts.len() > 2 || !parts.iter().all(|p| is_ident(p)) {
            return Err(format!(
                "{at}.table: {table:?} must be table or schema.table: letters, digits and _, not a digit first, at most 63 each"
            ));
        }
        if !self.params.is_empty() {
            return Err(format!(
                "{at}.params: only with a statement; the columns of a table are the fields of the shape"
            ));
        }
        if let Some(k) = self.key_column.as_ref().filter(|k| !is_ident(k)) {
            return Err(format!(
                "{at}.key_column: {k:?} is not a column name: letters, digits and _, not a digit first, at most 63"
            ));
        }
        Ok(())
    }

    fn check_statement(&self, at: &str, statement: &str) -> Result<(), String> {
        let params = &self.params;
        if statement.trim().is_empty() || statement.len() > 8192 || statement.contains('\0') {
            return Err(format!("{at}.statement: must be one SQL statement of at most 8192 bytes"));
        }
        if params.len() > 64 {
            return Err(format!("{at}.params: at most 64 parameters"));
        }
        for (i, p) in params.iter().enumerate() {
            if p.is_empty() || p.len() > 128 || p.contains('\0') {
                return Err(format!("{at}.params[{i}]: must be the name of a field, up to 128 bytes"));
            }
        }
        let used = sql_placeholders(statement).map_err(|e| format!("{at}.statement: {e}"))?;
        if used != params.len() {
            return Err(format!(
                "{at}.params: the statement uses ${used} as its last parameter but {} are named (one field per $n, in order)",
                params.len()
            ));
        }
        Ok(())
    }
}

// ------------------------------------------------------------------------------------------------------------ files

/// Lines appended to a file under the connection's `directory`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileSink {
    /// A name in the node's `connections` (type `file`).
    pub connection: String,
    /// May hold `{{ }}` holes; relative, under the connection's `directory`.
    pub path: String,
    #[serde(default)]
    pub rotate: FileRotate,
    /// How many rotated files are kept next to the live one (0: all of them).
    #[serde(default)]
    pub max_files: i64,
    /// The first line of every new file (a CSV header).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
}

/// When a file sink starts a new file.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case", tag = "by", deny_unknown_fields)]
pub enum FileRotate {
    /// One file, grown for ever.
    #[default]
    None,
    /// At `max_bytes` (1 KiB to 1 TiB).
    Size {
        max_bytes: i64,
    },
    Hourly,
    Daily,
}

/// A relative path below a directory: no `..`, no empty part, no root, no drive, at most 512 bytes.
pub fn file_path_ok(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 512
        && !p.starts_with('/')
        && !p.contains(['\0', '\\', ':'])
        && p.split('/').all(|seg| !matches!(seg, "" | "." | ".."))
        && !p.chars().any(char::is_control)
}

impl FileSink {
    fn check(&self, at: &str) -> Result<(), String> {
        let path = &self.path;
        if !file_path_ok(&literal(&format!("{at}.path"), path)?) {
            return Err(format!(
                "{at}.path: must be a relative file path under the connection's directory: no '..', no empty part (got {path:?})"
            ));
        }
        if let FileRotate::Size { max_bytes } = self.rotate {
            range(&format!("{at}.rotate.max_bytes"), max_bytes, 1024, 1 << 40)?;
        }
        range(&format!("{at}.max_files"), self.max_files, 0, 100_000)?;
        if self.header.as_deref().is_some_and(|h| h.contains(['\0', '\n', '\r'])) {
            return Err(format!("{at}.header: must be one line"));
        }
        Ok(())
    }
}

// ------------------------------------------------------------------------------------------------------------ Kafka

/// One Kafka record per message: produced with `acks=all`, deleted from the outbox only after the brokers acknowledged it. A
/// record that no broker can ever take (too large, an invalid topic name) is a dead letter; an unknown topic, a refused login
/// and a broker that is away wait (D-560).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KafkaSink {
    /// A name in the node's `connections` (type `kafka`).
    pub connection: String,
    /// May hold `{{ }}` holes; Kafka topic characters only (`a-z A-Z 0-9 . _ -`), at most 249 bytes. The sink
    /// never creates the topic.
    pub topic: String,
    /// The record key, and with it the partition (the key's hash, as Kafka's own producer does it). May hold
    /// `{{ }}` holes. Without it the key is the device path of the frame, `Channel/Device`, so a device's
    /// messages stay in order; `{{path}}` keys by tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// A Kafka topic name (`a-z A-Z 0-9 . _ -`, 1 to 249 bytes, not `.` or `..`), as the brokers accept one.
pub fn kafka_topic_ok(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 249
        && t != "."
        && t != ".."
        && t.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

impl KafkaSink {
    fn check(&self, at: &str) -> Result<(), String> {
        let topic = &self.topic;
        if !kafka_topic_ok(&literal(&format!("{at}.topic"), topic)?) {
            return Err(format!(
                "{at}.topic: must be a Kafka topic name: 1 to 249 characters of a-z A-Z 0-9 . _ - and not . or .. (got {topic:?})"
            ));
        }
        if let Some(k) = &self.key {
            let lit = literal(&format!("{at}.key"), k)?;
            if k.trim().is_empty() || lit.len() > 1024 || lit.contains('\0') {
                return Err(format!("{at}.key: must be a template of at most 1024 bytes, or left out (got {k:?})"));
            }
        }
        Ok(())
    }
}

// ------------------------------------------------------------------------------------------------------------- NATS

/// One JetStream message per message: published and **acknowledged** by the stream that stores it before the message leaves
/// the outbox. There is no plain, unacknowledged publish: it would break the outbox's promise (D-561).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NatsSink {
    /// A name in the node's `connections` (type `nats`).
    pub connection: String,
    /// May hold `{{ }}` holes; a subject that a JetStream stream of the server stores: tokens joined by `.`, no
    /// wildcard, no `$` first.
    pub subject: String,
}

/// A subject a message can be published to: tokens joined by `.`, none empty, no wildcard, no white space or control
/// character, not under `$` (`$JS.API` and `$SYS` are the server's own), at most 255 bytes.
pub fn nats_subject_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && !s.starts_with('$')
        && s.split('.').all(|tok| !tok.is_empty())
        && !s.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '*' | '>'))
}

impl NatsSink {
    fn check(&self, at: &str) -> Result<(), String> {
        let subject = &self.subject;
        if !nats_subject_ok(&literal(&format!("{at}.subject"), subject)?) {
            return Err(format!(
                "{at}.subject: must be a subject to publish to: tokens joined by '.', none empty, no '*' or '>', no space, not starting with '$', at most 255 bytes (got {subject:?})"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::samples::{good, problem, stream, with};
    use super::*;

    fn sink_of(v: serde_json::Value) -> SinkSpec {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn mqtt_topics() {
        let p = |t: &str| problem(with(&["sink", "topic"], json!(t)));
        for bad in ["", "a/+", "a/#", "$SYS/x", "/a", "a/", "a//b", "a\0b"] {
            assert!(p(bad).contains("sink.topic"), "{bad}");
        }
        assert!(p("a/{{device").contains("without a closing"));
        assert!(p("a/device}}").contains("without an opening"));
        assert!(problem(with(&["sink", "qos"], json!(3))).contains("qos"));
        assert!(problem(with(&["sink", "connection"], json!("My Broker"))).contains("connection"));
        for ok in ["a", "plant/{{device.name}}/{{tag | slug}}", "{{stream.id}}"] {
            stream(with(&["sink", "topic"], json!(ok))).unwrap().validate("s").unwrap_or_else(|e| panic!("{ok}: {e}"));
        }
    }

    #[test]
    fn a_statement_names_a_field_for_each_parameter() {
        let sink = |statement: &str, params: &[&str]| {
            sink_of(json!({"type": "sql", "connection": "db", "statement": statement, "params": params}))
        };
        assert!(sink("INSERT INTO t VALUES ($1::text, $2::float8)", &["tag", "value"]).check("s").is_ok());
        let e = sink("INSERT INTO t VALUES ($1, $2)", &["tag"]).check("s").unwrap_err();
        assert!(e.contains("params"), "{e}");
        assert!(sink("", &[]).check("s").is_err());
        assert!(sink("DELETE FROM t; DROP TABLE t", &[]).check("s").is_err());
        let sink = sink("SELECT 1", &[]);
        assert!(
            ["postgres", "mysql", "sqlserver", "oracle"].iter().all(|kind| sink.accepts(kind)) && !sink.accepts("http")
        );
    }

    #[test]
    fn a_kafka_sink_names_a_topic_and_a_key_and_a_nats_sink_a_subject() {
        let kafka = |topic: &str, key: Option<&str>| {
            let mut v = json!({"type": "kafka", "connection": "bus", "topic": topic});
            if let Some(k) = key {
                v["key"] = k.into();
            }
            sink_of(v).check("s")
        };
        assert!(kafka("plant-a.data_1", None).is_ok());
        assert!(kafka("plant-{{device | slug}}", Some("{{channel}}/{{device}}")).is_ok());
        assert!(kafka("{{path}}", Some("{{path}}")).is_ok(), "a hole is checked when it is rendered");
        for bad in ["", ".", "..", "a/b", "a b", "a+b", "a#b", "ü", &"x".repeat(250)] {
            let e = kafka(bad, None).unwrap_err();
            assert!(e.contains("sink.topic") || e.contains(".topic"), "{bad:?}: {e}");
        }
        assert!(kafka("a{{", None).unwrap_err().contains("closing"));
        assert!(kafka("t", Some("  ")).unwrap_err().contains(".key"));
        assert!(kafka("t", Some("{{x")).unwrap_err().contains(".key"));
        assert!(kafka("t", Some(&"k".repeat(1025))).unwrap_err().contains(".key"));
        let s = sink_of(json!({"type": "kafka", "connection": "bus", "topic": "t", "key": "k"}));
        assert_eq!((s.kind(), s.target(), s.connection()), ("kafka", "t", "bus"));
        assert!(s.accepts("kafka") && !s.accepts("nats") && !s.accepts("mqtt"));
        // a sink field it does not know is refused, as for every sink
        assert!(serde_json::from_value::<SinkSpec>(
            json!({"type": "kafka", "connection": "bus", "topic": "t", "acks": 0})
        )
        .is_err());
        assert!(serde_json::from_value::<SinkSpec>(
            json!({"type": "nats", "connection": "bus", "subject": "s", "durable": false})
        )
        .is_err());

        let nats = |subject: &str| sink_of(json!({"type": "nats", "connection": "bus", "subject": subject})).check("s");
        assert!(nats("plant.a.data").is_ok());
        assert!(nats("plant.{{device | slug}}.data").is_ok());
        for bad in
            ["", "a..b", ".a", "a.", "a.*", "a.>", ">", "a b", "$JS.API.INFO", "$SYS.REQ.SERVER.PING", &"x".repeat(256)]
        {
            assert!(nats(bad).unwrap_err().contains(".subject"), "{bad:?}");
        }
        let s = sink_of(json!({"type": "nats", "connection": "bus", "subject": "a.b"}));
        assert_eq!((s.kind(), s.target(), s.connection()), ("nats", "a.b", "bus"));
        assert!(s.accepts("nats") && !s.accepts("kafka"));
    }

    #[test]
    fn http_and_file_sinks() {
        let sink = |v: serde_json::Value| {
            let mut j = good();
            j["sink"] = v;
            stream(j).and_then(|s| s.validate("s"))
        };
        sink(json!({"type": "http", "connection": "erp", "path": "v1/{{device | slug}}/data?src=opentag",
                    "method": "PUT", "headers": {"X-Site": "a"}}))
        .unwrap();
        sink(json!({"type": "file", "connection": "exports", "path": "{{device | slug}}/data.csv",
                    "rotate": {"by": "size", "max_bytes": 1048576}, "max_files": 5, "header": "ts,tag,value"}))
        .unwrap();
        sink(json!({"type": "file", "connection": "exports", "path": "a.log", "rotate": {"by": "daily"}})).unwrap();
        let bad = |v: serde_json::Value| sink(v).unwrap_err();
        assert!(
            bad(json!({"type": "http", "connection": "e", "path": "https://evil.example/x"})).contains("sink.path")
                || bad(json!({"type": "http", "connection": "e", "path": "https://evil.example/x"})).contains(".path")
        );
        assert!(bad(json!({"type": "http", "connection": "e", "path": "../x"})).contains("'..'"));
        assert!(bad(json!({"type": "http", "connection": "e", "path": "x", "method": "DELETE"}))
            .contains("unknown variant"));
        assert!(bad(json!({"type": "http", "connection": "e", "path": "x", "headers": {"Authorization": "Bearer x"}}))
            .contains("set by the connection"));
        assert!(bad(json!({"type": "http", "connection": "e", "path": "x", "headers": {"Bad Name": "x"}}))
            .contains("not a valid header"));
        assert!(bad(json!({"type": "file", "connection": "e", "path": "/etc/x"})).contains("relative"));
        assert!(bad(json!({"type": "file", "connection": "e", "path": "a/../../x"})).contains("relative"));
        assert!(bad(json!({"type": "file", "connection": "e", "path": "a", "rotate": {"by": "size", "max_bytes": 5}}))
            .contains("rotate.max_bytes"));
        assert!(bad(json!({"type": "file", "connection": "e", "path": "a", "header": "x\ny"})).contains("one line"));
    }
}
