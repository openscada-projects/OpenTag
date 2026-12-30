//! PostgreSQL behind the SQL sink ([`super::sql`]).
//!
//! What it refuses for what the row is: SQLSTATE class 22 (data) and 23 (constraint). The placeholders are `$1`, `$2`, ...
//! (`$1::timestamptz`, `$2::double precision`); `ON CONFLICT (key) DO NOTHING` makes a delivery exactly once.

use std::collections::HashMap;
use std::time::Duration;

use opentag_core::config::streams::PostgresConnection;
use opentag_datalogger::sink::postgres::{described, refuses_rows};
use opentag_tls::{ended, explained};
use tokio_postgres::config::SslMode;
use tokio_postgres::types::{ToSql, Type};
use tokio_postgres::{Client, Config, Error, NoTls, Statement};
use tokio_postgres_rustls::MakeRustlsConnect;

use super::sql::{Database, Failure};
use super::tls::client;
use super::{millis, Secrets};

pub struct Postgres(pub PostgresConnection, pub Secrets);

pub struct Conn {
    client: Client,
    /// Moves the bytes of `client`.
    task: tokio::task::JoinHandle<()>,
    /// Statements prepared on this connection, by their text.
    prepared: HashMap<String, Statement>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Database for Postgres {
    const NAME: &'static str = "postgres";
    const RELEASE: Option<&'static str> = Some("RELEASE SAVEPOINT opentag_msg");
    type Conn = Conn;

    fn begin(&self) -> String {
        format!("BEGIN; SET LOCAL statement_timeout = {}", self.0.statement_timeout_ms)
    }

    /// The server cancels a statement that takes too long; this is for a server that does not answer any more.
    fn limit(&self) -> Duration {
        millis(self.0.statement_timeout_ms) + Duration::from_secs(5)
    }

    async fn connect(&self) -> Result<Conn, String> {
        let cfg = &self.0;
        let mut config = Config::new();
        config
            .host(&cfg.host)
            .port(cfg.port)
            .dbname(&cfg.database)
            .user(self.1.get(&cfg.user_env)?)
            .connect_timeout(Duration::from_secs(10))
            .application_name("opentag-streams");
        if let Some(name) = &cfg.password_env {
            config.password(self.1.get(name)?);
        }
        let failed = |e: Error| described(&e);
        let (client, task) = if cfg.tls {
            let tls = client(&cfg.ca_file, false, &cfg.certificate, &cfg.private_key);
            let tls = MakeRustlsConnect::new(tls.config().map_err(|why| format!("postgres: {why}"))?);
            let failed = |e: Error| explained(described(&e), ended(&e));
            let (client, connection) = config.ssl_mode(SslMode::Require).connect(tls).await.map_err(failed)?;
            (client, tokio::spawn(async move { drop(connection.await) }))
        } else {
            let (client, connection) = config.ssl_mode(SslMode::Disable).connect(NoTls).await.map_err(failed)?;
            (client, tokio::spawn(async move { drop(connection.await) }))
        };
        Ok(Conn { client, task, prepared: HashMap::new() })
    }

    fn closed(conn: &Conn) -> bool {
        conn.client.is_closed()
    }

    async fn control(conn: &mut Conn, sql: &str) -> Result<(), String> {
        conn.client.batch_execute(sql).await.map_err(|e| described(&e))
    }

    async fn execute(conn: &mut Conn, statement: &str, params: &[Option<String>]) -> Result<(), Failure> {
        let failure = |e: Error| match e.code() {
            Some(code) if refuses_rows(code.code()) => Failure::Row(described(&e)),
            _ => Failure::Other(described(&e)),
        };
        if !conn.prepared.contains_key(statement) {
            let types = vec![Type::TEXT; params.len()];
            let prepared = conn.client.prepare_typed(statement, &types).await.map_err(failure)?;
            conn.prepared.insert(statement.to_string(), prepared);
        }
        let params: Vec<&(dyn ToSql + Sync)> = params.iter().map(|p| p as &(dyn ToSql + Sync)).collect();
        conn.client.execute(&conn.prepared[statement], &params).await.map_err(failure)?;
        Ok(())
    }
}
