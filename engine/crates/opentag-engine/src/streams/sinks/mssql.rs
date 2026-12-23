//! Microsoft SQL Server behind the SQL sink ([`super::sql`]), natively over TDS (no ODBC driver to install).
//!
//! The placeholders are `@P1`, `@P2`, ...; every parameter is sent as text (`nvarchar`), so the statement converts it
//! (`CAST(@P2 AS datetime2)`, `CAST(@P3 AS float)`). A `MERGE` or `IF NOT EXISTS` on a unique column filled from `_key` makes a
//! delivery exactly once.

use std::time::Duration;

use opentag_core::config::streams::SqlserverConnection;
use opentag_datalogger::sink::ca_file;
use tiberius::{error::Error as TdsError, AuthMethod, Client, Config, EncryptionLevel, ToSql};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use super::sql::{Database, Failure};
use super::{millis, Secrets};

pub struct SqlServer(pub SqlserverConnection, pub Secrets);

impl Database for SqlServer {
    const NAME: &'static str = "sqlserver";
    const SAVEPOINT: &'static str = "SAVE TRANSACTION opentag_msg";
    const ROLLBACK: &'static str = "ROLLBACK TRANSACTION opentag_msg";
    const COMMIT: &'static str = "COMMIT TRANSACTION";
    type Conn = Client<Compat<TcpStream>>;

    fn begin(&self) -> String {
        "BEGIN TRANSACTION".into()
    }

    fn limit(&self) -> Duration {
        millis(self.0.statement_timeout_ms)
    }

    async fn connect(&self) -> Result<Self::Conn, String> {
        let cfg = &self.0;
        let mut config = Config::new();
        config.host(&cfg.host);
        config.port(cfg.port);
        config.database(&cfg.database);
        config.application_name("opentag-streams");
        let password = cfg.password_env.as_deref().map(|name| self.1.get(name)).transpose()?.unwrap_or_default();
        config.authentication(AuthMethod::sql_server(self.1.get(&cfg.user_env)?, password));
        if cfg.tls {
            config.encryption(EncryptionLevel::Required);
            if cfg.trust_server_certificate {
                config.trust_cert();
            } else if let Some(ca) = &cfg.ca_file {
                ca_file::certificates(ca).map_err(|why| format!("sqlserver: {why}"))?; // the client would say what is in the file
                config.trust_cert_ca(ca);
            }
        } else {
            // only the login is encrypted, with a certificate nobody checks (SQL Server makes a self-signed one); the data
            // is not encrypted at all: a server on the same machine or a closed network
            config.encryption(EncryptionLevel::Off);
            config.trust_cert();
        }
        let tcp = TcpStream::connect(config.get_addr())
            .await
            .map_err(|e| format!("sqlserver: {}:{}: {e}", cfg.host, cfg.port))?;
        let _ = tcp.set_nodelay(true);
        Client::connect(config, tcp.compat_write()).await.map_err(|e| described(&e))
    }

    /// As a plain batch: the transaction belongs to the connection, not to the call that began it.
    async fn control(conn: &mut Self::Conn, sql: &str) -> Result<(), String> {
        let ran = async { conn.simple_query(sql).await?.into_results().await };
        ran.await.map(drop).map_err(|e| described(&e))
    }

    async fn execute(conn: &mut Self::Conn, statement: &str, params: &[Option<String>]) -> Result<(), Failure> {
        let params: Vec<&dyn ToSql> = params.iter().map(|p| p as &dyn ToSql).collect();
        match conn.execute(statement, &params).await {
            Ok(_) => Ok(()),
            Err(TdsError::Server(e)) if refuses_row(e.code()) => Err(Failure::Row(described(&TdsError::Server(e)))),
            Err(e) => Err(Failure::Other(described(&e))),
        }
    }
}

/// SQL Server errors that are about the message itself, not the server: the message is a dead letter.
fn refuses_row(code: u32) -> bool {
    matches!(
        code,
        220     // arithmetic overflow for the data type
        | 241   // conversion of a character string to a date and time failed
        | 242   // the conversion to datetime resulted in an out-of-range value
        | 245   // conversion failed
        | 515   // cannot insert NULL
        | 547   // a CHECK or FOREIGN KEY constraint conflicted
        | 2601  // duplicate key row in a unique index
        | 2627  // violation of a UNIQUE or PRIMARY KEY constraint
        | 2628  // string or binary data would be truncated
        | 8114  // error converting a data type
        | 8115  // arithmetic overflow converting an expression to a data type
        | 8152 // string or binary data would be truncated
    )
}

fn described(e: &TdsError) -> String {
    match e {
        TdsError::Server(s) => format!("sqlserver: {} ({}, state {})", s.message(), s.code(), s.state()),
        other => format!("sqlserver: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_database_says_about_the_row_is_told_from_what_it_says_about_itself() {
        for refused in [220, 241, 242, 245, 515, 547, 2601, 2627, 2628, 8114, 8115, 8152] {
            assert!(refuses_row(refused), "{refused}");
        }
        // 208 invalid object name, 207 invalid column, 102 syntax, 1205 deadlock victim, 18456 login failed, 4060 database
        for waits in [208, 207, 102, 1205, 18456, 4060, 53, 10054] {
            assert!(!refuses_row(waits), "{waits}");
        }
    }
}
