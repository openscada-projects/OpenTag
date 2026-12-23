//! The services a stream can send to, one file each. MQTT is not here: the link of `opentag-north` sends those messages.
//!
//! **To add one:** its connection and its sink in the configuration (`opentag_core::config::streams`), what its target may be
//! (`opentag_streams::shape`), a file here with a [`Sender`], and its line in [`sender_for`]. A sender takes one message at a
//! time and says what the answer of the service means for it ([`SendError`]); the order, the pauses, the outbox and the dead
//! letters are the drain's. A database is a [`sql::Database`], and [`sql::SqlSender`] is its sender.

mod file;
mod http;
mod kafka;
mod mssql;
mod mysql;
mod nats;
mod postgres;
mod sql;

use std::sync::Arc;

use opentag_core::config::streams::ConnectionCfg;

use super::out::Sender;
use sql::SqlSender;

/// The sender of a connection; `None` for MQTT.
pub fn sender_for(connection: &ConnectionCfg) -> Option<Arc<dyn Sender>> {
    // the TLS of the whole node; the MQTT link installs it too, and the first one counts
    let _ = rustls::crypto::ring::default_provider().install_default();
    Some(match connection {
        ConnectionCfg::Mqtt(_) => return None,
        ConnectionCfg::Http(c) => Arc::new(http::HttpSender::new(c)),
        ConnectionCfg::Postgres(c) => Arc::new(SqlSender::new(postgres::Postgres(c.clone()))),
        ConnectionCfg::Mysql(c) => Arc::new(SqlSender::new(mysql::Mysql(c.clone()))),
        ConnectionCfg::Sqlserver(c) => Arc::new(SqlSender::new(mssql::SqlServer(c.clone()))),
        ConnectionCfg::Kafka(c) => Arc::new(kafka::KafkaSender::new(c)),
        ConnectionCfg::Nats(c) => Arc::new(nats::NatsSender::new(c)),
        ConnectionCfg::File(c) => Arc::new(file::FileSender::new(c)),
    })
}

/// The user name or the secret in the environment variable `name`. An empty one counts as missing. A message waits for it:
/// the variable is the operator's to set.
fn variable(name: &str) -> Result<String, String> {
    match std::env::var(name) {
        Ok(value) if !value.is_empty() => Ok(value),
        _ => Err(format!("the environment variable {name} is not set")),
    }
}

/// [`variable`] for a setting that the configuration's check has made sure of.
fn required(name: &Option<String>) -> Result<String, String> {
    variable(name.as_deref().unwrap_or_default())
}

/// An error and what is behind it, as one line: many clients say no more than "connection error" at the top.
fn with_causes(error: &dyn std::error::Error) -> String {
    let mut line = error.to_string();
    let mut next = error.source();
    while let Some(cause) = next {
        let text = cause.to_string();
        if !line.contains(&text) {
            line.push_str(": ");
            line.push_str(&text);
        }
        next = cause.source();
    }
    line
}

/// A timeout of the configuration.
fn millis(ms: i64) -> std::time::Duration {
    std::time::Duration::from_millis(ms.max(0) as u64)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::streams::out::{Item, SendError};

    /// A connection of each kind that has a sender, to nowhere.
    fn connections() -> Vec<ConnectionCfg> {
        [
            json!({"type": "http", "base_url": "http://127.0.0.1:1"}),
            json!({"type": "postgres", "host": "127.0.0.1", "port": 1, "database": "d", "user_env": "U"}),
            json!({"type": "mysql", "host": "127.0.0.1", "port": 1, "database": "d", "user_env": "U"}),
            json!({"type": "sqlserver", "host": "127.0.0.1", "port": 1, "database": "d", "user_env": "U"}),
            json!({"type": "kafka", "brokers": ["127.0.0.1:1"]}),
            json!({"type": "nats", "servers": ["nats://127.0.0.1:1"]}),
            json!({"type": "file", "directory": "/nowhere"}),
        ]
        .map(|c| serde_json::from_value(c).unwrap())
        .into()
    }

    #[test]
    fn every_connection_but_mqtt_has_a_sender_and_it_takes_no_message_of_another_sink() {
        let mqtt = serde_json::from_value(json!({"type": "mqtt", "connection": "c", "topic": "t"})).unwrap();
        for connection in connections() {
            let sender = sender_for(&connection).unwrap_or_else(|| panic!("{} has no sender", connection.kind()));
            match sender.send(&Item::sample("t", b"{}"), &mqtt) {
                Err(SendError::Reject(why)) => assert!(why.contains("not part of the project"), "{why}"),
                other => panic!("{}: {other:?}", connection.kind()),
            }
        }
        let broker = serde_json::from_value(json!({"type": "mqtt", "host": "127.0.0.1"})).unwrap();
        assert!(sender_for(&broker).is_none());
    }

    #[test]
    fn an_empty_variable_is_a_missing_one() {
        std::env::set_var("OPENTAG_TEST_EMPTY_VAR", "");
        std::env::set_var("OPENTAG_TEST_FULL_VAR", "x");
        let missing = |name: &str| format!("the environment variable {name} is not set");
        assert_eq!(variable("OPENTAG_TEST_EMPTY_VAR"), Err(missing("OPENTAG_TEST_EMPTY_VAR")));
        assert_eq!(variable("OPENTAG_TEST_NO_SUCH_VAR"), Err(missing("OPENTAG_TEST_NO_SUCH_VAR")));
        assert_eq!(required(&Some("OPENTAG_TEST_FULL_VAR".into())).as_deref(), Ok("x"));
    }

    #[test]
    fn an_error_is_shown_with_its_causes_and_none_of_them_twice() {
        #[derive(Debug)]
        struct E(&'static str, Option<Box<E>>);
        impl std::fmt::Display for E {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.0)
            }
        }
        impl std::error::Error for E {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                self.1.as_deref().map(|e| e as _)
            }
        }
        let refused = E("io", Some(Box::new(E("connection refused", None))));
        let e = E("connection error: io", Some(Box::new(refused)));
        assert_eq!(with_causes(&e), "connection error: io: connection refused");
    }
}
