//! The SQL sink (RFC 0006 §6): one statement per message, the same way on every kind of database.
//!
//! Delivery, with the outbox in front of it:
//!
//! - The drain gives the sender a batch of messages and then calls [`Sender::flush`]. The sender runs the whole batch
//!   in **one transaction** and commits it in `flush`, so the rows of a batch appear together or not at all, and a
//!   batch costs one commit, not one per message.
//! - Each message runs under its own savepoint: a message the database refuses for what it is (a duplicate key, a NOT
//!   NULL, a value that does not convert or does not fit) is rolled back alone and becomes a dead letter; the rest of the
//!   batch goes on.
//! - A lost connection, a stopped server, a timeout, a deadlock or a statement that is wrong (a missing table, a syntax
//!   error) keeps the message at the head of the outbox and is tried again; the cause shows in the connection's status.
//!   What was in the open transaction when the connection was lost is written again: delivery is **at least once**
//!   (a crash between the commit and the outbox delete repeats a batch). A parameter can be `_key`, the message's stable
//!   key, so a statement that leaves a row alone whose key is there already makes it exactly once. For a `table` OpenTag
//!   writes that statement (`opentag_streams::table`, D-684).
//! - Every parameter is sent as text; the statement casts it.
//!
//! What differs from one kind of database to the next is a [`Database`]: how it is reached, its words for a transaction, and
//! which of its errors are about the row.

use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use opentag_core::config::streams::{SinkSpec, SqlSink};
use opentag_core::sync::lock;
use opentag_streams::table::{self, Own};
use tokio::runtime::Handle;

use crate::streams::out::{Item, SendError, Sender};

/// Reaching the server and logging in may take this long.
const CONNECT_LIMIT: Duration = Duration::from_secs(20);
/// The commit of a batch may take this long.
const COMMIT_LIMIT: Duration = Duration::from_secs(60);

/// A kind of database. Its texts begin with its [`NAME`](Database::NAME).
pub trait Database: Send + Sync {
    const NAME: &'static str;
    /// The words around one message in the transaction.
    const SAVEPOINT: &'static str = "SAVEPOINT opentag_msg";
    const ROLLBACK: &'static str = "ROLLBACK TO SAVEPOINT opentag_msg";
    /// Where a savepoint of the same name does not replace the one before.
    const RELEASE: Option<&'static str> = None;
    const COMMIT: &'static str = "COMMIT";
    type Conn: Send;

    /// What starts a transaction.
    fn begin(&self) -> String;

    /// How long one statement may take before the connection is given up.
    fn limit(&self) -> Duration;

    async fn connect(&self) -> Result<Self::Conn, String>;

    /// Does the client know already that the connection is gone?
    fn closed(_: &Self::Conn) -> bool {
        false
    }

    /// Run one of the words above.
    async fn control(conn: &mut Self::Conn, sql: &str) -> Result<(), String>;

    /// Run the statement of a message.
    async fn execute(conn: &mut Self::Conn, statement: &str, params: &[Option<String>]) -> Result<(), Failure>;
}

/// Why a statement did not run.
#[derive(Debug, Clone)]
pub enum Failure {
    /// The database refuses the row for what it is.
    Row(String),
    /// Anything else: the statement, the server or the way to it.
    Other(String),
}

struct Session<C> {
    conn: C,
    /// A transaction is open and holds `pending` messages.
    in_tx: bool,
    pending: usize,
}

struct State<C> {
    session: Option<Session<C>>,
    /// The session was given up with messages in the open transaction: the batch must be written again.
    lost: Option<String>,
}

impl<C> State<C> {
    fn give_up(&mut self) {
        if let Some(s) = self.session.take().filter(|s| s.pending > 0) {
            self.lost = Some(format!("the connection was lost with {} messages not yet committed", s.pending));
        }
    }
}

pub struct SqlSender<D: Database> {
    database: D,
    state: Mutex<State<D::Conn>>,
}

impl<D: Database> SqlSender<D> {
    pub fn new(database: D) -> SqlSender<D> {
        SqlSender { database, state: Mutex::new(State { session: None, lost: None }) }
    }

    async fn write(
        &self,
        state: &mut State<D::Conn>,
        statement: &str,
        params: &[Option<String>],
    ) -> Result<(), SendError> {
        if state.session.as_ref().is_some_and(|s| D::closed(&s.conn)) {
            state.give_up();
        }
        if state.session.is_none() {
            let conn = limited::<D, _>(CONNECT_LIMIT, "the connection", self.database.connect()).await;
            let conn = conn.map_err(SendError::Retry)?;
            state.session = Some(Session { conn, in_tx: false, pending: 0 });
        }
        let session = state.session.as_mut().expect("a session");
        let written = self.write_on(session, statement, params).await;
        // after a refused message the connection is fine; after anything else it is made anew
        if matches!(written, Err(SendError::Retry(_))) {
            state.give_up();
        }
        written
    }

    async fn write_on(
        &self,
        s: &mut Session<D::Conn>,
        statement: &str,
        params: &[Option<String>],
    ) -> Result<(), SendError> {
        if !s.in_tx {
            self.control(s, &self.database.begin()).await.map_err(SendError::Retry)?;
            s.in_tx = true;
        }
        self.control(s, D::SAVEPOINT).await.map_err(SendError::Retry)?;
        let run = D::execute(&mut s.conn, statement, params);
        match limited::<D, _>(self.database.limit(), "the statement", async { Ok(run.await) }).await {
            Ok(Ok(())) => {
                if let Some(release) = D::RELEASE {
                    self.control(s, release).await.map_err(SendError::Retry)?;
                }
                s.pending += 1;
                Ok(())
            }
            // a failure to go back to the savepoint means that the transaction is gone
            Ok(Err(Failure::Row(why))) if self.control(s, D::ROLLBACK).await.is_ok() => Err(SendError::Reject(why)),
            Ok(Err(Failure::Row(why) | Failure::Other(why))) | Err(why) => Err(SendError::Retry(why)),
        }
    }

    async fn control(&self, s: &mut Session<D::Conn>, sql: &str) -> Result<(), String> {
        let word = sql.split([' ', ';']).next().unwrap_or(sql);
        limited::<D, _>(self.database.limit(), word, D::control(&mut s.conn, sql)).await
    }

    async fn commit(&self, state: &mut State<D::Conn>) -> Result<(), String> {
        let session = state.session.take();
        if let Some(why) = state.lost.take() {
            // the earlier messages of this batch are not in this session: all of them are written again
            return Err(why);
        }
        let Some(mut s) = session else { return Ok(()) };
        if s.in_tx {
            // a deferred constraint speaks up here, and a lost connection: the batch is written again
            limited::<D, _>(COMMIT_LIMIT, "the commit", D::control(&mut s.conn, D::COMMIT)).await?;
            (s.in_tx, s.pending) = (false, 0);
        }
        state.session = Some(s);
        Ok(())
    }
}

async fn limited<D: Database, T>(
    limit: Duration,
    what: &str,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(limit, work).await.unwrap_or_else(|_| Err(format!("{}: {what} timed out", D::NAME)))
}

impl<D: Database> Sender for SqlSender<D> {
    fn send(&self, item: &Item, sink: &SinkSpec) -> Result<(), SendError> {
        let SinkSpec::Sql(SqlSink { statement: Some(statement), params, .. }) = sink else {
            return Err(item.orphaned());
        };
        let params = bind(item, params)?;
        Handle::current().block_on(self.write(&mut lock(&self.state), statement, &params))
    }

    fn flush(&self) -> Result<(), String> {
        Handle::current().block_on(self.commit(&mut lock(&self.state)))
    }
}

/// The text of each parameter (`opentag_streams::table::bind`, which the preview uses too). A message that can never fit
/// this statement is refused for good.
fn bind(item: &Item, names: &[String]) -> Result<Vec<Option<String>>, SendError> {
    let own = Own { key: &item.key, stream: &item.env.stream, at: &item.env.at };
    table::bind(&item.payload, own, names).map_err(SendError::Reject)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parameters_are_fields_of_the_shaped_object_or_the_messages_own_names() {
        let it = Item::sample(
            "sql",
            br#"{"tag":"Plant/P1/LEVEL","value":12.5,"ok":true,"gone":null,"q":{"a":[1,2]},"s":{"n":"x"}}"#,
        );
        let got = bind(&it, &names(&["tag", "value", "ok", "gone", "q", "s.n", "_key", "_stream", "_at"])).unwrap();
        assert_eq!(
            got,
            vec![
                Some("Plant/P1/LEVEL".to_string()),
                Some("12.5".to_string()),
                Some("true".to_string()),
                None,
                Some(r#"{"a":[1,2]}"#.to_string()),
                Some("x".to_string()),
                Some("s:node:7".to_string()),
                Some("s".to_string()),
                Some("2026-12-01T10:00:00.250Z".to_string()),
            ]
        );
    }

    #[test]
    fn a_message_that_cannot_fit_the_statement_is_refused_for_good() {
        let item = |payload: &str| Item::sample("sql", payload.as_bytes());
        let reject = |payload: &str, n: &[&str]| matches!(bind(&item(payload), &names(n)), Err(SendError::Reject(_)));
        assert!(reject("not json", &["a"]));
        assert!(reject("[1,2]", &["a"]));
        assert!(reject(r#"{"a":1}"#, &["b"]));
        assert!(reject(r#"{"a":1}"#, &["a.b"]));
        // the message's own names need no body
        assert!(bind(&item("not json"), &names(&["_key"])).is_ok());
    }
}
