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
//!   error) keeps the message at the head of the outbox and is tried again on a new connection; the cause shows in the
//!   connection's status. The messages before it in the batch are committed when the transaction still stands, and written
//!   again when it was lost: delivery is **at least once**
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

use super::wait;
use crate::streams::out::{Item, SendError, Sender};

/// Reaching the server and logging in may take this long.
pub(super) const CONNECT_LIMIT: Duration = Duration::from_secs(20);
/// The commit of a batch may take this long.
pub(super) const COMMIT_LIMIT: Duration = Duration::from_secs(60);

/// A kind of database. Its texts begin with its [`NAME`](Database::NAME).
pub trait Database: Send + Sync {
    const NAME: &'static str;
    /// The words around one message in the transaction.
    const SAVEPOINT: &'static str = "SAVEPOINT opentag_msg";
    const ROLLBACK: &'static str = "ROLLBACK TO SAVEPOINT opentag_msg";
    /// Where a savepoint of the same name does not replace the one before.
    const RELEASE: Option<&'static str> = None;
    const COMMIT: &'static str = "COMMIT";
    /// What a connection that somebody tries is asked.
    const PROBE: &'static str = "SELECT 1";
    type Conn: Send;

    /// What starts a transaction; empty where one begins by itself.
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
    /// A statement failed for a reason that may lie in the connection: it is closed after the next commit.
    worn: bool,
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

    /// Run the statement of one message in the open transaction.
    async fn write(
        &self,
        state: &mut State<D::Conn>,
        statement: &str,
        params: &[Option<String>],
    ) -> Result<(), SendError> {
        if let Err(why) = self.make_ready(state).await {
            state.give_up();
            return Err(SendError::Retry(why));
        }
        let s = state.session.as_mut().expect("a session");
        let limit = self.database.limit();
        let ran = async { Ok(D::execute(&mut s.conn, statement, params).await) };
        let (failure, stands) = match limited::<D, _>(limit, "the statement", ran).await {
            Ok(Ok(())) => match self.release(s).await {
                Ok(()) => return Ok(()),
                Err(why) => (Failure::Other(why), false),
            },
            // the server has answered: what came before in the transaction stands if it can go back to the savepoint
            Ok(Err(failure)) => (failure, self.control(s, D::ROLLBACK).await.is_ok()),
            Err(why) => (Failure::Other(why), false),
        };
        s.worn = matches!(failure, Failure::Other(_));
        if !stands {
            state.give_up();
        }
        Err(match failure {
            Failure::Row(why) => SendError::Reject(why),
            Failure::Other(why) => SendError::Retry(why),
        })
    }

    /// Up to the savepoint of a new message.
    async fn make_ready(&self, state: &mut State<D::Conn>) -> Result<(), String> {
        if state.session.as_ref().is_some_and(|s| D::closed(&s.conn)) {
            state.give_up();
        }
        if state.session.is_none() {
            let conn = limited::<D, _>(CONNECT_LIMIT, "the connection", self.database.connect()).await?;
            state.session = Some(Session { conn, in_tx: false, pending: 0, worn: false });
        }
        let s = state.session.as_mut().expect("a session");
        if !s.in_tx {
            self.control(s, &self.database.begin()).await?;
            s.in_tx = true;
        }
        self.control(s, D::SAVEPOINT).await
    }

    /// The message is part of the transaction.
    async fn release(&self, s: &mut Session<D::Conn>) -> Result<(), String> {
        if let Some(release) = D::RELEASE {
            self.control(s, release).await?;
        }
        s.pending += 1;
        Ok(())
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
        state.session = Some(s).filter(|s| !s.worn);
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

    /// Logs in on a connection of its own and has the server answer a SELECT.
    fn probe(&self, limit: Duration) -> Result<String, String> {
        wait(limit, async { D::control(&mut self.database.connect().await?, D::PROBE).await })?;
        Ok("the server takes the login and answers a SELECT".into())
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
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::streams::samples::Drain;

    /// A database whose rows say what happens to them. It writes down what it is asked.
    #[derive(Default)]
    struct Fake(Arc<Seen>);

    #[derive(Default)]
    struct Seen {
        connections: Mutex<usize>,
        asked: Mutex<Vec<String>>,
        committed: Mutex<Vec<String>>,
        /// How often a row that waits has failed.
        failed: Mutex<usize>,
    }

    struct FakeConn {
        seen: Arc<Seen>,
        in_tx: Option<Vec<String>>,
    }

    impl Database for Fake {
        const NAME: &'static str = "fake";
        type Conn = FakeConn;

        fn begin(&self) -> String {
            "BEGIN".into()
        }

        fn limit(&self) -> Duration {
            Duration::from_millis(50)
        }

        async fn connect(&self) -> Result<FakeConn, String> {
            *lock(&self.0.connections) += 1;
            Ok(FakeConn { seen: self.0.clone(), in_tx: None })
        }

        async fn control(conn: &mut FakeConn, sql: &str) -> Result<(), String> {
            let word = sql.split(' ').next().unwrap();
            lock(&conn.seen.asked).push(word.into());
            match word {
                "BEGIN" => conn.in_tx = Some(Vec::new()),
                _ if conn.in_tx.is_none() => return Err("there is no transaction".into()),
                "COMMIT" => lock(&conn.seen.committed).extend(conn.in_tx.take().unwrap()),
                _ => {}
            }
            Ok(())
        }

        async fn execute(conn: &mut FakeConn, _: &str, params: &[Option<String>]) -> Result<(), Failure> {
            let row = params[0].clone().unwrap();
            lock(&conn.seen.asked).push(row.clone());
            let first_times = |n: usize| {
                let mut failed = lock(&conn.seen.failed);
                *failed += 1;
                *failed <= n
            };
            match row.as_str() {
                "refused" => return Err(Failure::Row("a duplicate key".into())),
                "refused, transaction ended" => {
                    conn.in_tx = None;
                    return Err(Failure::Row("not a number".into()));
                }
                "no such table" if first_times(3) => return Err(Failure::Other("no such table".into())),
                "deadlock" if first_times(1) => {
                    conn.in_tx = None;
                    return Err(Failure::Other("a deadlock".into()));
                }
                "no answer" if first_times(1) => std::future::pending().await,
                _ => {}
            }
            conn.in_tx.as_mut().unwrap().push(row);
            Ok(())
        }
    }

    /// What the database has seen after the stream has sent `rows`, and how many of them became dead letters.
    async fn sent(rows: &[&str]) -> (Arc<Seen>, u64) {
        let sink =
            json!({"type": "sql", "connection": "erp", "statement": "INSERT INTO t VALUES ($1)", "params": ["v"]});
        let d = Drain::new("postgres", sink);
        let rows: Vec<String> = rows.iter().map(|row| json!({"v": row}).to_string()).collect();
        d.queue(&rows.iter().map(String::as_str).collect::<Vec<_>>());
        let seen = Arc::new(Seen::default());
        d.empty(Arc::new(SqlSender::new(Fake(seen.clone())))).await;
        (seen, d.dead.count("s"))
    }

    #[tokio::test]
    async fn a_batch_is_one_transaction_and_a_refused_row_is_taken_out_of_it_alone() {
        let (seen, dead) = sent(&["a", "refused", "b"]).await;
        assert_eq!(*lock(&seen.committed), ["a", "b"]);
        assert_eq!((dead, *lock(&seen.connections)), (1, 1));
        let asked = ["BEGIN", "SAVEPOINT", "a", "SAVEPOINT", "refused", "ROLLBACK", "SAVEPOINT", "b", "COMMIT"];
        assert_eq!(*lock(&seen.asked), asked);
    }

    #[tokio::test]
    async fn what_came_before_a_message_that_waits_is_written_while_it_waits() {
        let (seen, dead) = sent(&["a", "b", "no such table", "c"]).await;
        assert_eq!(*lock(&seen.committed), ["a", "b", "no such table", "c"]);
        let times = |row: &str| lock(&seen.asked).iter().filter(|asked| *asked == row).count();
        assert_eq!((times("a"), times("no such table")), (1, 4), "a was not held up: {:?}", lock(&seen.asked));
        assert_eq!((dead, *lock(&seen.connections)), (0, 4), "every attempt has a connection of its own");
    }

    /// SQL Server ends the transaction when a value does not convert.
    #[tokio::test]
    async fn a_refused_row_that_ends_the_transaction_is_refused_all_the_same() {
        let (seen, dead) = sent(&["a", "refused, transaction ended", "b"]).await;
        assert_eq!((lock(&seen.committed).clone(), dead), (vec!["a".to_string(), "b".into()], 1));
    }

    #[tokio::test]
    async fn a_batch_whose_transaction_is_lost_is_written_again() {
        for cause in ["deadlock", "no answer"] {
            let (seen, dead) = sent(&["a", cause, "b"]).await;
            assert_eq!(*lock(&seen.committed), ["a", cause, "b"], "{cause}");
            assert_eq!((dead, *lock(&seen.connections)), (0, 2), "{cause}");
        }
    }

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
