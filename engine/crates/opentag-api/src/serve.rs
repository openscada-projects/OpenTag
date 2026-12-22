//! The socket of the API.

use std::fmt;
use std::future::Future;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};

use axum::Router;
use tokio::net::TcpListener;

use crate::auth::Auth;

/// Without a token the API answers this machine only: `Err` when `bind` is reachable from others.
pub fn check_bind(bind: &str, auth: &Auth, token_env: &str) -> Result<(), String> {
    if auth.is_open() && !is_loopback(bind) {
        return Err(format!("API bound to {bind} without a token: set {token_env} or bind to 127.0.0.1"));
    }
    Ok(())
}

fn is_loopback(bind: &str) -> bool {
    bind == "localhost" || bind.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Why the API could not bind (`api.bind_failed`, D-079): `reason` is one of `in_use`, `permission_denied`,
/// `address_unavailable`, `bad_address` and `io`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindError {
    pub reason: &'static str,
    pub message: String,
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

pub async fn bind_api(host: &str, port: u16) -> Result<TcpListener, BindError> {
    let failed = |reason: &'static str, e: std::io::Error| BindError {
        reason,
        message: format!("cannot bind {host}:{port}: {e}"),
    };
    if let Err(e) = tokio::net::lookup_host((host, port)).await {
        return Err(failed("bad_address", e));
    }
    TcpListener::bind((host, port)).await.map_err(|e| {
        let reason = match e.kind() {
            ErrorKind::AddrInUse => "in_use",
            ErrorKind::PermissionDenied => "permission_denied",
            ErrorKind::AddrNotAvailable => "address_unavailable",
            _ => "io",
        };
        failed(reason, e)
    })
}

/// Serve until `shutdown`, and then the requests that have started.
pub async fn serve<F>(listener: TcpListener, app: Router, shutdown: F) -> std::io::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    // the address of the peer is what the log of refused requests names as `client`
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_token_the_api_binds_to_this_machine_only() {
        let open = Auth::default();
        assert!(check_bind("192.0.2.11", &open, "OPENTAG_NO_TOKEN").is_err());
        for bind in ["127.0.0.1", "127.8.8.8", "localhost", "::1"] {
            assert!(check_bind(bind, &open, "X").is_ok(), "{bind}");
        }
        assert!(check_bind("192.0.2.11", &Auth::single("t"), "X").is_ok());
    }
}
