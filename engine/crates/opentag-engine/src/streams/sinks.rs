//! The services a stream can send to, one file each. MQTT is not here: the link of `opentag-north` sends those messages.
//!
//! **To add one:** its connection and its sink in the configuration (`opentag_core::config::streams`), what its target may be
//! (`opentag_streams::shape`), a file here with a [`Sender`], and its line in [`sender_for`]. A sender takes one message at a
//! time and says what the answer of the service means for it ([`SendError`]); the order, the pauses, the outbox and the dead
//! letters are the drain's. It also has a [`probe`](Sender::probe) for a connection that somebody tries before it is used. A
//! database is a [`sql::Database`], and [`sql::SqlSender`] is its sender.

mod file;
mod http;
mod kafka;
mod mssql;
mod mysql;
mod nats;
mod postgres;
mod sql;

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use opentag_core::config::streams::ConnectionCfg;
use opentag_core::secrets;
use tokio::runtime::Handle;

use super::out::Sender;
use sql::SqlSender;

/// The user name, the password and the token of a connection, by the name of their variable. A sender keeps what it was made
/// with for as long as it runs: a secret that changes later may be the one of another server, which the configuration on disk
/// names already and the running one does not (D-743). An empty one counts as missing.
#[derive(Clone, Default)]
pub struct Secrets(Arc<BTreeMap<String, String>>);

impl Secrets {
    pub fn of(values: BTreeMap<String, String>) -> Self {
        Self(Arc::new(values))
    }

    /// What the node has now for the variables that `connection` names.
    pub fn of_node(connection: &ConnectionCfg) -> Self {
        let value = |name: &str| Some((name.to_string(), secrets::value(name)?));
        Self::of(connection.variables().into_iter().filter_map(value).collect())
    }

    /// A message waits for one that is missing: the variable is the operator's to set.
    pub fn get(&self, name: &str) -> Result<String, String> {
        let value = self.0.get(name).filter(|value| !value.is_empty()).cloned();
        value.ok_or_else(|| format!("the environment variable {name} is not set"))
    }

    /// [`get`](Self::get) for a setting that the configuration's check has made sure of.
    fn required(&self, name: &Option<String>) -> Result<String, String> {
        self.get(name.as_deref().unwrap_or_default())
    }
}

/// The sender of a connection; `None` for MQTT.
pub fn sender_for(connection: &ConnectionCfg, secrets: &Secrets) -> Option<Arc<dyn Sender>> {
    let secrets = secrets.clone();
    // the TLS of the whole node; the MQTT link installs it too, and the first one counts
    let _ = rustls::crypto::ring::default_provider().install_default();
    Some(match connection {
        ConnectionCfg::Mqtt(_) => return None,
        ConnectionCfg::Http(c) => Arc::new(http::HttpSender::new(c, secrets)),
        ConnectionCfg::Postgres(c) => Arc::new(SqlSender::new(postgres::Postgres(c.clone(), secrets))),
        ConnectionCfg::Mysql(c) => Arc::new(SqlSender::new(mysql::Mysql(c.clone(), secrets))),
        ConnectionCfg::Sqlserver(c) => Arc::new(SqlSender::new(mssql::SqlServer(c.clone(), secrets))),
        ConnectionCfg::Kafka(c) => Arc::new(kafka::KafkaSender::new(c, secrets)),
        ConnectionCfg::Nats(c) => Arc::new(nats::NatsSender::new(c, secrets)),
        ConnectionCfg::File(c) => Arc::new(file::FileSender::new(c)),
    })
}

/// Wait for a client that is asynchronous, on a thread that may block, and not for longer than `limit`.
pub fn wait<T>(limit: Duration, work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    Handle::current()
        .block_on(async { tokio::time::timeout(limit, work).await })
        .unwrap_or_else(|_| Err(no_answer(limit)))
}

pub fn no_answer(limit: Duration) -> String {
    format!("there was no answer within {} seconds", limit.as_secs_f32())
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
fn millis(ms: i64) -> Duration {
    Duration::from_millis(ms.max(0) as u64)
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
            let sender = sender_for(&connection, &Secrets::default())
                .unwrap_or_else(|| panic!("{} has no sender", connection.kind()));
            match sender.send(&Item::sample("t", b"{}"), &mqtt) {
                Err(SendError::Reject(why)) => assert!(why.contains("not part of the project"), "{why}"),
                other => panic!("{}: {other:?}", connection.kind()),
            }
        }
        let broker = serde_json::from_value(json!({"type": "mqtt", "host": "127.0.0.1"})).unwrap();
        assert!(sender_for(&broker, &Secrets::default()).is_none());
    }

    #[test]
    fn a_connection_keeps_the_secrets_that_the_node_had_when_it_was_opened() {
        let connection = json!({"type": "postgres", "host": "127.0.0.1", "database": "d", "user_env": "OPENTAG_TEST_EMPTY_VAR",
                                "password_env": "OPENTAG_TEST_FULL_VAR"});
        std::env::set_var("OPENTAG_TEST_EMPTY_VAR", "");
        std::env::set_var("OPENTAG_TEST_FULL_VAR", "of this server");
        let node = Secrets::of_node(&serde_json::from_value(connection).unwrap());
        std::env::set_var("OPENTAG_TEST_FULL_VAR", "of the next server");
        assert_eq!(node.required(&Some("OPENTAG_TEST_FULL_VAR".into())).as_deref(), Ok("of this server"));
        let missing = |name: &str| format!("the environment variable {name} is not set");
        assert_eq!(node.get("OPENTAG_TEST_EMPTY_VAR"), Err(missing("OPENTAG_TEST_EMPTY_VAR")));
        assert_eq!(node.get("PATH"), Err(missing("PATH")), "a variable that the connection does not name");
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
