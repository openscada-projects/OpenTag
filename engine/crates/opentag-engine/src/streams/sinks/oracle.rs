//! Oracle Database behind the SQL sink ([`super::sql`]), natively with Oracle's own driver for Rust (no Oracle client to
//! install). Only in a build with the cargo feature `oracle` (D-828).
//!
//! The placeholders are `:1`, `:2`, ...; every parameter is sent as text, so the statement converts it
//! (`TO_TIMESTAMP(:2, 'YYYY-MM-DD"T"HH24:MI:SS.FF"Z"')`). A text goes into a number column by itself. The session has the decimal
//! point and UTC, whatever the server is set to. The hint `IGNORE_ROW_ON_DUPKEY_INDEX` on a unique column filled from `_uid`
//! makes a delivery exactly once.
//!
//! The driver blocks, and while it logs in nothing can stop it ([`Attempts`]). So each connection has a thread that makes it, does
//! what it is asked and closes it: nobody waits for one that hangs, and a panic in the driver ends that thread and no more.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use opentag_core::config::streams::OracleConnection;
use opentag_core::sync::lock;
use oracledb::{Config, Connection, Error, ErrorKind, ToDbValue};
use tokio::sync::oneshot;

use super::sql::{Database, Failure, COMMIT_LIMIT, CONNECT_LIMIT};
use super::{millis, with_causes, Secrets};

/// Numbers with a decimal point, and times without a zone in UTC: the messages have them so, the server may be set otherwise.
const SESSION: &str = "ALTER SESSION SET NLS_NUMERIC_CHARACTERS = '.,' TIME_ZONE = '+00:00'";

pub struct Oracle {
    cfg: OracleConnection,
    secrets: Secrets,
    attempts: Attempts,
}

impl Oracle {
    pub fn new(cfg: OracleConnection, secrets: Secrets) -> Self {
        Self { cfg, secrets, attempts: Attempts::default() }
    }

    fn login(&self) -> Result<Login, String> {
        let cfg = &self.cfg;
        let password = cfg.password_env.as_deref().map(|name| self.secrets.get(name)).transpose()?.unwrap_or_default();
        let host = if cfg.host.contains(':') && !cfg.host.starts_with('[') {
            format!("[{}]", cfg.host) // an IPv6 address
        } else {
            cfg.host.clone()
        };
        let protocol = if cfg.tls { "tcps" } else { "tcp" };
        Ok(Login {
            address: format!("{protocol}://{host}:{}/{}", cfg.port, cfg.service),
            user: self.secrets.get(&cfg.user_env)?,
            password,
            server: cfg.tls.then(|| opentag_tls::Client { ca_file: cfg.ca_file.clone(), ..Default::default() }),
        })
    }
}

impl Database for Oracle {
    const NAME: &'static str = "oracle";
    const PROBE: &'static str = "SELECT 1 FROM dual";
    type Conn = Conn;

    /// A transaction begins by itself with the first statement after a commit.
    fn begin(&self) -> String {
        String::new()
    }

    fn limit(&self) -> Duration {
        millis(self.cfg.statement_timeout_ms)
    }

    async fn connect(&self) -> Result<Conn, String> {
        let login = self.login()?;
        let under_way = self.attempts.begin(Instant::now()).map_err(|why| format!("oracle: {why}"))?;
        let limit = self.limit();
        let (ready, connected) = oneshot::channel();
        let (asking, asked) = mpsc::channel::<Request>();
        let work = move || {
            let connection = login.connect();
            drop(under_way);
            let (connection, result) = match connection {
                Ok(connection) => (Some(connection), Ok(())),
                Err(why) => (None, Err(why)),
            };
            // nobody is there any more when it took too long: the connection is closed again
            let wanted = ready.send(result).is_ok();
            if let Some(connection) = connection.filter(|_| wanted) {
                asked.iter().for_each(|request| request.answer_from(&connection, limit));
            }
        };
        std::thread::Builder::new()
            .name("oracle".into())
            .spawn(work)
            .map_err(|e| format!("oracle: no thread for the connection: {e}"))?;
        connected.await.unwrap_or_else(|_| Err(broken()))?;
        Ok(Conn(asking))
    }

    async fn control(conn: &mut Conn, sql: &str) -> Result<(), String> {
        if sql.is_empty() {
            return Ok(());
        }
        conn.ask(sql, None).await.map_err(|(Failure::Row(why) | Failure::Other(why))| why)
    }

    async fn execute(conn: &mut Conn, statement: &str, params: &[Option<String>]) -> Result<(), Failure> {
        conn.ask(statement, Some(params.to_vec())).await
    }
}

/// The way to the thread of a connection, which closes it when this is dropped.
pub struct Conn(mpsc::Sender<Request>);

struct Request {
    sql: String,
    /// `None`: one of the words around the messages.
    params: Option<Vec<Option<String>>>,
    answer: oneshot::Sender<Result<(), Failure>>,
}

impl Conn {
    async fn ask(&self, sql: &str, params: Option<Vec<Option<String>>>) -> Result<(), Failure> {
        let (answer, answered) = oneshot::channel();
        let request = Request { sql: sql.to_string(), params, answer };
        if self.0.send(request).is_err() {
            return Err(Failure::Other(broken()));
        }
        answered.await.unwrap_or_else(|_| Err(Failure::Other(broken())))
    }
}

/// The thread ended without a word: the driver panicked.
fn broken() -> String {
    "oracle: the driver failed; the log of the engine has more".into()
}

impl Request {
    fn answer_from(self, connection: &Connection, limit: Duration) {
        let done = run(connection, &self.sql, self.params.as_deref(), limit);
        let _ = self.answer.send(done.map_err(|e| failure(&e)));
    }
}

/// `limit` is how long the driver waits for a statement before it has the server cancel it. The sink gives up at the same time.
fn run(connection: &Connection, sql: &str, params: Option<&[Option<String>]>, limit: Duration) -> Result<(), Error> {
    connection.set_call_timeout(Some(if params.is_some() { limit } else { COMMIT_LIMIT }))?;
    let params = params.unwrap_or_default();
    // by name, so that `:1` may be in the statement twice
    let names: Vec<String> = (1..=params.len()).map(|n| n.to_string()).collect();
    let named: Vec<(&str, &dyn ToDbValue)> =
        names.iter().zip(params).map(|(name, value)| (name.as_str(), value as &dyn ToDbValue)).collect();
    connection.execute_named(sql, &named).map(drop)
}

struct Login {
    address: String,
    user: String,
    password: String,
    /// What the server is verified with. `None` without encryption.
    server: Option<opentag_tls::Client>,
}

impl Login {
    fn connect(&self) -> Result<Connection, String> {
        let failed = |e: Error| opentag_tls::explained(described(&e), opentag_tls::ended(&e));
        let mut config = Config::default()
            .set_credentials(&self.user, &self.password)
            .set_transport_connect_timeout(Some(CONNECT_LIMIT))
            .set_program("opentag-streams")
            .and_then(|config| config.set_connect_string(&self.address))
            .map_err(failed)?;
        let wallet = self.server.as_ref().map(Wallet::with_authorities).transpose();
        let wallet = wallet.map_err(|why| format!("oracle: {why}"))?;
        if let Some(wallet) = &wallet {
            config = config.set_wallet_location(wallet.0.to_string_lossy());
        }
        let connection = oracledb::connect(config).map_err(failed)?;
        run(&connection, SESSION, None, CONNECT_LIMIT).map_err(failed)?;
        Ok(connection)
    }
}

/// The driver takes the authorities it trusts only from the file `ewallet.pem` of a folder, and has none of its own (D-602). This
/// is such a folder, for as long as a connection is made. Nothing in it is a secret, but nobody else may write into it.
struct Wallet(PathBuf);

impl Wallet {
    fn with_authorities(server: &opentag_tls::Client) -> Result<Self, String> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let pem: String = server.trusted()?.iter().map(|authority| pem(authority)).collect();
        let name = format!("opentag-oracle-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let folder = std::env::temp_dir().join(name);
        // one that a process of the same number left behind when it was killed
        let _ = fs::remove_dir_all(&folder);
        let wallet = private_folder(&folder).map(|()| Self(folder.clone()));
        let written = wallet.and_then(|wallet| {
            fs::File::create_new(wallet.0.join("ewallet.pem"))?.write_all(pem.as_bytes())?;
            Ok(wallet)
        });
        written.map_err(|e| format!("the authorities cannot be written to {}: {e}", folder.display()))
    }
}

impl Drop for Wallet {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Fails when it is there already, so it is this process's own.
fn private_folder(path: &Path) -> std::io::Result<()> {
    let mut folder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(path)
}

fn pem(der: &[u8]) -> String {
    let text = BASE64.encode(der);
    let lines: Vec<&str> = text.as_bytes().chunks(64).filter_map(|line| std::str::from_utf8(line).ok()).collect();
    format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", lines.join("\n"))
}

/// The attempts to connect. A server that takes the connection and then says nothing holds the thread of an attempt until the
/// connection ends, which can be never: the driver has no limit for a login. Each one that hangs doubles the time to the next, so
/// there are a few of them a day and not thousands, and the stream still goes on by itself when the server is back.
#[derive(Default)]
struct Attempts {
    /// Held by each attempt that is under way.
    under_way: Arc<()>,
    last: Mutex<Option<Instant>>,
}

impl Attempts {
    fn begin(&self, now: Instant) -> Result<Arc<()>, String> {
        let hanging = Arc::strong_count(&self.under_way) - 1;
        let mut last = lock(&self.last);
        let next = last.map_or(now, |last| last + pause(hanging));
        if next > now {
            let wait = next.duration_since(now).as_secs_f32().ceil();
            return Err(format!("the server takes a connection and does not answer; the next attempt is in {wait} s"));
        }
        *last = Some(now);
        Ok(self.under_way.clone())
    }
}

/// From one attempt to the next when so many hang.
fn pause(hanging: usize) -> Duration {
    match hanging {
        0 => Duration::ZERO,
        n => (CONNECT_LIMIT * (1 << n.min(8))).min(Duration::from_secs(3600)),
    }
}

fn failure(e: &Error) -> Failure {
    match e.kind() {
        ErrorKind::DbError(of_server) if refuses_row(of_server.code()) => Failure::Row(described(e)),
        _ => Failure::Other(described(e)),
    }
}

/// Oracle errors that are about the message itself, not the server: the message is a dead letter.
fn refuses_row(code: usize) -> bool {
    matches!(
        code,
        1       // a unique constraint is violated
        | 1400  // cannot insert NULL
        | 1407  // cannot update to NULL
        | 1426  // numeric overflow
        | 1428  // the argument of a function is out of range
        | 1438  // a value larger than the precision of the column
        | 1461  // a text that is too long for where it stands
        | 1476  // a division by zero
        | 1489  // the text that a concatenation makes is too long
        | 1722  // not a number
        | 1830  // a date with more in it than its format
        | 1839
            ..=1865 // a date that is none, or does not fit its format
        | 2290  // a CHECK constraint
        | 2291  // the row of a FOREIGN KEY is not there
        | 6502  // a conversion or a number in the PL/SQL of a trigger
        | 12899 // a value too large for the column
    )
}

/// The first line: those below it repeat the row, or say where in a trigger it was. The listener gives each attempt an id, which
/// would make every message of the same trouble another one.
fn described(e: &Error) -> String {
    let text = with_causes(e);
    let line = text.lines().next().unwrap_or_default();
    format!("oracle: {}", line.split(" (CONNECTION_ID=").next().unwrap_or_default().trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_database_says_about_the_row_is_told_from_what_it_says_about_itself() {
        for refused in [1, 1400, 1426, 1438, 1461, 1722, 1830, 1839, 1841, 1843, 1858, 1861, 2290, 2291, 12899] {
            assert!(refuses_row(refused), "{refused}");
        }
        // 28 session killed, 54 busy, 60 deadlock, 904 no such column, 936 syntax, 942 no such table, 1017 login, 1653 the
        // tablespace is full, 1821 a wrong date format, 3113 connection lost, 12541 no listener, 14400 no partition for the
        // row (the operator adds one), 38913 the key column has no unique index
        for waits in [28, 54, 60, 904, 936, 942, 1017, 1653, 1821, 3113, 12541, 14400, 38913] {
            assert!(!refuses_row(waits), "{waits}");
        }
    }

    #[test]
    fn a_server_that_never_answers_a_login_is_asked_ever_less_often_but_always_again() {
        let (attempts, start) = (Attempts::default(), Instant::now());
        // one that ended, well or not, delays nothing
        drop(attempts.begin(start).unwrap());
        let mut hanging = vec![attempts.begin(start).unwrap()];
        let mut now = start;
        for seconds in [40, 80, 160, 320, 640, 1280, 2560, 3600, 3600] {
            let why = attempts.begin(now + Duration::from_secs(seconds - 1)).unwrap_err();
            assert!(why.ends_with("the next attempt is in 1 s"), "{why}");
            now += Duration::from_secs(seconds);
            hanging.push(attempts.begin(now).unwrap());
        }
        hanging.clear();
        assert!(attempts.begin(now).is_ok(), "the server is back");
    }

    #[test]
    fn the_authorities_are_in_a_folder_of_our_own_while_a_connection_is_made() {
        let authority = opentag_testkit::pki::Authority::new();
        let server = opentag_tls::Client { ca_file: Some(authority.ca_file.clone()), ..Default::default() };
        let wallet = Wallet::with_authorities(&server).unwrap();
        let (folder, file) = (wallet.0.clone(), wallet.0.join("ewallet.pem"));
        let kept = opentag_tls::certificates("wallet", file.to_str().unwrap()).unwrap();
        assert_eq!(kept, opentag_tls::certificates("ca_file", &authority.ca_file).unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o700);
        }
        drop(wallet);
        assert!(!folder.exists());
        let nothing = opentag_tls::Client { ca_file: Some("/nowhere/ca.pem".into()), ..Default::default() };
        assert!(Wallet::with_authorities(&nothing).err().unwrap().contains("/nowhere/ca.pem"));
    }
}
