//! The socket of the API.
//!
//! Every open connection takes a file descriptor, of which the pollers need one for each PLC they connect to again. So there is
//! a limit to how many a client can hold and for how long it can hold one without asking for anything (D-728). `axum::serve`
//! has neither, hence the loop here.

use std::fmt;
use std::future::Future;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{ConnectInfo, Request};
use axum::Router;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use socket2::{SockRef, TcpKeepalive};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Semaphore};
use tower::ServiceExt;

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

struct Limits {
    /// Open connections. The next one waits until one of them ends. A live feed is counted by its hub instead
    /// (`LiveCfg::max_connections`).
    connections: usize,
    /// How long a connection may take to begin a request and to send its head.
    silence: Duration,
}

const LIMITS: Limits = Limits { connections: 512, silence: Duration::from_secs(60) };

/// Serve until `shutdown`, and then the requests that have started.
pub async fn serve(listener: TcpListener, app: Router, shutdown: impl Future<Output = ()>) {
    serve_within(LIMITS, listener, app, shutdown).await;
}

async fn serve_within(limits: Limits, listener: TcpListener, app: Router, shutdown: impl Future<Output = ()>) {
    let places = Arc::new(Semaphore::new(limits.connections));
    let (closing, _) = watch::channel(());
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new()).header_read_timeout(limits.silence);
    let mut shutdown = pin!(shutdown);
    loop {
        let next = async {
            let place = places.clone().acquire_owned().await.expect("the semaphore is never closed");
            (place, accept(&listener).await)
        };
        let (place, (stream, peer)) = tokio::select! {
            next = next => next,
            () = &mut shutdown => break,
        };
        notice_a_dead_peer(&stream);
        let app = app.clone();
        let answer = service_fn(move |request: Request<Incoming>| {
            let mut request = request.map(Body::new);
            // the address of the peer is what the log of refused requests names as `client`
            request.extensions_mut().insert(ConnectInfo(peer));
            app.clone().oneshot(request)
        });
        let connection = http.serve_connection(TokioIo::new(stream), answer).with_upgrades();
        let mut close = closing.subscribe();
        tokio::spawn(async move {
            let _place = place;
            let mut connection = pin!(connection);
            let ended = tokio::select! {
                ended = &mut connection => ended,
                _ = close.changed() => {
                    connection.as_mut().graceful_shutdown();
                    connection.await
                }
            };
            if let Err(e) = ended {
                tracing::trace!(%peer, error = %e, "api.connection_ended");
            }
        });
    }
    drop(listener);
    closing.send_replace(());
    closing.closed().await;
}

/// The next connection. A failure to accept one ends nothing (D-720): it is about that connection alone, or the node has
/// no file descriptor left and may have one later.
async fn accept(listener: &TcpListener) -> (TcpStream, SocketAddr) {
    loop {
        match listener.accept().await {
            Ok(accepted) => return accepted,
            Err(e) if [ErrorKind::ConnectionAborted, ErrorKind::ConnectionReset].contains(&e.kind()) => {}
            Err(e) => {
                tracing::warn!(error = %e, "api.accept_failed");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

/// A live feed whose client has vanished without a word ends when the peer does not answer the system's probes.
fn notice_a_dead_peer(stream: &TcpStream) {
    let probes = TcpKeepalive::new().with_time(Duration::from_secs(60)).with_interval(Duration::from_secs(15));
    if let Err(e) = SockRef::from(stream).set_tcp_keepalive(&probes) {
        tracing::debug!(error = %e, "api.keepalive_not_set");
    }
}

#[cfg(test)]
mod tests {
    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::oneshot;
    use tokio::time::timeout;

    use super::*;

    const SHORT: Duration = Duration::from_millis(200);
    const LONG: Duration = Duration::from_secs(20);

    /// A server with these limits. `/slow` takes three times as long as a silence may last.
    async fn server(limits: Limits) -> (SocketAddr, oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
        let slow = || async {
            tokio::time::sleep(SHORT * 3).await;
            "at last"
        };
        let who = |ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.to_string() };
        let app = Router::new().route("/slow", get(slow)).route("/who", get(who));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel();
        let served = serve_within(limits, listener, app, async move {
            let _ = stopped.await;
        });
        (address, stop, tokio::spawn(served))
    }

    async fn ask(stream: &mut TcpStream, path: &str) {
        stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: node\r\n\r\n").as_bytes()).await.unwrap();
    }

    /// What comes until the server closes the connection.
    async fn rest(stream: &mut TcpStream) -> String {
        let mut text = Vec::new();
        timeout(LONG, stream.read_to_end(&mut text)).await.expect("the server closes the connection").unwrap();
        String::from_utf8(text).unwrap()
    }

    #[tokio::test]
    async fn a_silent_connection_ends_and_a_slow_answer_does_not() {
        let (address, _stop, _) = server(Limits { connections: 10, silence: SHORT }).await;
        let mut nothing = TcpStream::connect(address).await.unwrap();
        let mut half = TcpStream::connect(address).await.unwrap();
        half.write_all(b"GET /who HTTP/1.1\r\nHost:").await.unwrap();
        let mut slow = TcpStream::connect(address).await.unwrap();
        ask(&mut slow, "/slow").await;
        rest(&mut nothing).await;
        rest(&mut half).await;
        // the answer comes, and then the connection is idle for too long as well
        assert!(rest(&mut slow).await.ends_with("at last"));
    }

    #[tokio::test]
    async fn a_connection_over_the_limit_waits_for_the_end_of_another() {
        let (address, _stop, _) = server(Limits { connections: 1, silence: LONG }).await;
        let mut first = TcpStream::connect(address).await.unwrap();
        let mut first_byte = [0; 1];
        ask(&mut first, "/who").await;
        timeout(LONG, first.read_exact(&mut first_byte)).await.unwrap().unwrap();
        let mut second = TcpStream::connect(address).await.unwrap();
        ask(&mut second, "/who").await;
        assert!(timeout(SHORT, second.read_exact(&mut first_byte)).await.is_err(), "there is no place yet");
        drop(first);
        timeout(LONG, second.read_exact(&mut first_byte)).await.expect("the place of the first").unwrap();
    }

    #[tokio::test]
    async fn a_shutdown_waits_for_the_requests_that_have_started() {
        let (address, stop, served) = server(Limits { connections: 10, silence: LONG }).await;
        let (mut idle, mut busy) =
            (TcpStream::connect(address).await.unwrap(), TcpStream::connect(address).await.unwrap());
        ask(&mut busy, "/slow").await;
        tokio::time::sleep(SHORT).await;
        stop.send(()).unwrap();
        assert!(rest(&mut busy).await.ends_with("at last"));
        rest(&mut idle).await;
        timeout(LONG, served).await.expect("the server ends").unwrap();
        assert!(TcpStream::connect(address).await.is_err(), "nobody listens any more");
    }

    #[tokio::test]
    async fn a_handler_knows_the_address_of_the_peer() {
        let (address, _stop, _) = server(Limits { connections: 10, silence: SHORT }).await;
        let mut client = TcpStream::connect(address).await.unwrap();
        ask(&mut client, "/who").await;
        let me = client.local_addr().unwrap().to_string();
        assert!(rest(&mut client).await.ends_with(&me));
    }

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
