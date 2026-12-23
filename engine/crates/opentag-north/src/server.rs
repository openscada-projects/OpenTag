//! What the servers that SCADA clients connect to have in common (Modbus TCP, IEC 60870-5-104, DNP3). A server crate brings
//! its settings, its point map and its protocol; everything around them is here, so that every server behaves the same:
//!
//! - [`Server`] and [`ServerReport`]: what the engine needs to run a server and to show what it does. The engine starts it,
//!   restarts it when its settings or the devices changed, stops it on the standby of a pair and serves its status;
//! - [`ServerSocket`]: the listening socket, `allowed_clients`, `max_connections`, one task per client, the stop;
//! - [`resolve_tag`] and [`TagSource`]: from the path in a map to a tag of the project, and the value of that tag.
//!
//! A server reads the tag store and nothing else (ADR-0008): [`TagSource`] is all a protocol gets of the engine.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value as Json;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, warn};

use opentag_core::config::{Device, Tag};
use opentag_core::store::TagStoreReader;
use opentag_core::value::TagValue;

use crate::plugin::{NorthError, NorthPlugin};
use crate::server_status::{ConnGuard, ServerStatus};

/// The pause after a failed `accept` (out of file handles, for one): the next try would fail the same way at once.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

/// A server as the engine runs it.
pub trait Server: NorthPlugin + Sized + 'static {
    /// Names the server everywhere: the agent and its [`kind`](NorthPlugin::kind), `<kind>_server` in `node.yaml`,
    /// `/api/v1/<kind>-server/status`, the metrics and the log events `<kind>_server_*`.
    const KIND: &'static str;
    /// The server's section of `node.yaml`.
    type Cfg: Clone + Serialize;
    type Status: ServerReport;

    /// `devices` are the project's enabled devices. Map entries naming a tag that is not there are skipped and listed in the
    /// status: a renamed device must not take the other tags off the air.
    fn new(cfg: Self::Cfg, devices: &[Device]) -> Result<Self, String>;

    /// The status of a server that is not running: its settings and zeros.
    fn off(cfg: &Self::Cfg) -> Self::Status;

    /// The handle to this server's status. It outlives the server: one that could not start is still described.
    fn status(&self) -> Self::Status;
}

/// What a server reports about itself.
pub trait ServerReport: Send + Sync + 'static {
    /// The part every server has: listening, connections, requests, points, last error.
    fn core(&self) -> &ServerStatus;

    /// `GET /api/v1/<kind>-server/status`: [`ServerStatus::snapshot`] and what the protocol adds.
    fn snapshot(&self) -> Json;
}

/// Where a server gets a value from: the tag store, or a table in a test.
pub trait TagSource: Send + Sync {
    fn get(&self, device: &str, tag: &str) -> Option<TagValue>;
}

impl TagSource for TagStoreReader {
    fn get(&self, device: &str, tag: &str) -> Option<TagValue> {
        TagStoreReader::get(self, device, tag)
    }
}

/// The tag `<channel>.<device>.<tag>`: of the devices whose `<channel>.<name>.` starts the path and that have the tag, the one
/// with the longest name (a channel may hold `A` and `A.B`). The same rule as the OPC UA address space.
pub fn resolve_tag<'d>(devices: &'d [Device], path: &str) -> Option<(&'d Device, &'d Tag)> {
    let mut best: Option<(&Device, &Tag)> = None;
    for d in devices {
        let base = format!("{}.{}.", d.channel, d.name);
        let Some(rest) = path.strip_prefix(&base) else { continue };
        let Some(tag) = d.tags.iter().find(|t| t.name == rest) else { continue };
        if best.is_none_or(|(b, _)| b.name.len() < d.name.len()) {
            best = Some((d, tag));
        }
    }
    best
}

/// The socket a server listens on, with the rules about who may connect.
pub struct ServerSocket {
    listener: TcpListener,
    local: String,
    status: ServerStatus,
    allowed: Vec<IpAddr>,
}

/// A client that was let in.
pub struct Connection {
    pub stream: TcpStream,
    pub peer: SocketAddr,
    /// The connection in the server's status: it counts there until this is dropped, which a task that is aborted does too.
    pub guard: ConnGuard,
    /// Cancelled when the server stops.
    pub stop: CancellationToken,
}

impl ServerSocket {
    /// Listen on the address in the settings of `status`, or on `listener` when it is bound already (a test binds port 0).
    /// `allowed_clients` are the addresses that may connect, empty for any. Why a port cannot be bound is the server's start
    /// error.
    pub async fn listen(
        status: &ServerStatus,
        allowed_clients: &[String],
        listener: Option<TcpListener>,
    ) -> Result<Self, NorthError> {
        let (host, port) = status.address();
        let listener = match listener {
            Some(l) => l,
            None => match TcpListener::bind((host, port)).await {
                Ok(l) => l,
                Err(e) => {
                    let why = format!("cannot listen on {host}:{port}: {e}");
                    status.set_start_error(why.clone());
                    status.set_stopped();
                    return Err(NorthError::Other(format!("{}_server: {why}", status.kind())));
                }
            },
        };
        let local = listener.local_addr().map_or_else(|_| format!("{host}:{port}"), |a| a.to_string());
        status.set_listening(&local);
        let allowed = allowed_clients.iter().filter_map(|c| c.parse().ok()).collect();
        Ok(Self { listener, local, status: status.clone(), allowed })
    }

    /// The address the socket is really bound to.
    pub fn local(&self) -> &str {
        &self.local
    }

    /// Serve clients until `stop`: every client that is let in gets `connection` on a task of its own. When this returns, all
    /// of them have ended and the status says that the server does not run.
    pub async fn serve<F, Fut>(self, stop: &CancellationToken, mut connection: F)
    where
        F: FnMut(Connection) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let Self { listener, status, allowed, .. } = self;
        let kind = status.kind();
        let slots = Arc::new(Semaphore::new(status.max_connections()));
        let mut tasks: JoinSet<()> = JoinSet::new();
        loop {
            let accepted = tokio::select! {
                _ = stop.cancelled() => break,
                Some(_) = tasks.join_next(), if !tasks.is_empty() => continue,
                accepted = listener.accept() => accepted,
            };
            let (stream, peer) = match accepted {
                Ok(a) => a,
                Err(e) => {
                    error!(error = %e, "{kind}_server_accept_failed");
                    status.set_error(format!("accept failed: {e}"));
                    tokio::time::sleep(ACCEPT_RETRY).await;
                    continue;
                }
            };
            if !allowed.is_empty() && !allowed.contains(&peer.ip()) {
                status.turn_away();
                debug!(peer = %peer, "{kind}_server_client_not_allowed");
                continue;
            }
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                status.turn_away();
                warn!(peer = %peer, max = status.max_connections(), "{kind}_server_too_many_connections");
                continue;
            };
            let _ = stream.set_nodelay(true);
            debug!(peer = %peer, "{kind}_server_connected");
            let client = connection(Connection { stream, peer, guard: status.open(peer), stop: stop.child_token() });
            tasks.spawn(async move {
                client.await;
                drop(slot);
            });
        }
        tasks.shutdown().await;
        status.set_stopped();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentag_core::config::DType;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const LIMIT: Duration = Duration::from_secs(5);

    fn devices() -> Vec<Device> {
        let tags = |names: &[&str]| names.iter().map(|n| Tag::new(n, "40001", DType::Float32)).collect();
        vec![
            Device::new("SITE/PLC", "SITE", "PLC", "modbus_tcp", "192.0.2.1", 502, tags(&["Level", "Run"])),
            Device::new("SITE/PLC.B", "SITE", "PLC.B", "modbus_tcp", "192.0.2.2", 502, tags(&["Level"])),
        ]
    }

    #[test]
    fn the_longest_device_name_that_has_the_tag_wins() {
        let d = devices();
        let found = |path: &str| resolve_tag(&d, path).map(|(dev, tag)| (dev.id.clone(), tag.name.clone()));
        assert_eq!(found("SITE.PLC.B.Level"), Some(("SITE/PLC.B".into(), "Level".into())));
        assert_eq!(found("SITE.PLC.Level"), Some(("SITE/PLC".into(), "Level".into())));
        assert_eq!(found("SITE.PLC.B.Run"), None);
        assert_eq!(found("SITE.PLC"), None);
        assert_eq!(found("OTHER.PLC.Level"), None);
    }

    struct Rig {
        status: ServerStatus,
        port: u16,
        stop: CancellationToken,
        task: tokio::task::JoinHandle<()>,
    }

    impl Rig {
        /// A server that sends every byte back, until its client goes.
        async fn echo(max_connections: i64, allowed: &[&str]) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let status = ServerStatus::new("modbus", true, "127.0.0.1", 0, max_connections);
            let allowed: Vec<String> = allowed.iter().map(|a| a.to_string()).collect();
            let socket = ServerSocket::listen(&status, &allowed, Some(listener)).await.unwrap();
            assert_eq!(socket.local(), format!("127.0.0.1:{port}"));
            let stop = CancellationToken::new();
            let stopped = stop.clone();
            let task = tokio::spawn(async move {
                let serve = socket.serve(&stopped, |mut c| async move {
                    let mut byte = [0u8];
                    while c.stream.read_exact(&mut byte).await.is_ok() {
                        c.guard.answered();
                        c.stream.write_all(&byte).await.unwrap();
                    }
                });
                serve.await;
            });
            Rig { status, port, stop, task }
        }

        async fn client(&self) -> TcpStream {
            TcpStream::connect(("127.0.0.1", self.port)).await.unwrap()
        }

        async fn until(&self, what: &str, mut pred: impl FnMut(&ServerStatus) -> bool) {
            let end = tokio::time::Instant::now() + LIMIT;
            while !pred(&self.status) {
                assert!(tokio::time::Instant::now() < end, "timeout: {what}");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }

    /// The byte the server sends back, or `None` when it closed the connection.
    async fn echo(c: &mut TcpStream) -> Option<u8> {
        let _ = c.write_all(&[7]).await;
        let mut byte = [0u8];
        tokio::time::timeout(LIMIT, c.read_exact(&mut byte)).await.expect("an answer").ok().map(|_| byte[0])
    }

    #[tokio::test]
    async fn a_client_too_many_is_turned_away_and_its_place_comes_free() {
        let r = Rig::echo(1, &[]).await;
        let mut first = r.client().await;
        assert_eq!(echo(&mut first).await, Some(7));
        let mut second = r.client().await;
        assert_eq!(echo(&mut second).await, None, "turned away");
        assert_eq!((r.status.connections(), r.status.connections_turned_away()), (1, 1));
        drop(first);
        r.until("the first client to be gone", |s| s.connections() == 0).await;
        // the place is given back a moment after the connection left the status
        let mut third = r.client().await;
        while echo(&mut third).await.is_none() {
            third = r.client().await;
        }
        assert_eq!(r.status.connections_total(), 2);
    }

    #[tokio::test]
    async fn only_an_allowed_client_is_served() {
        let r = Rig::echo(4, &["192.0.2.7"]).await;
        assert_eq!(echo(&mut r.client().await).await, None);
        assert_eq!((r.status.connections_total(), r.status.connections_turned_away()), (0, 1));
        let r = Rig::echo(4, &["192.0.2.7", "127.0.0.1"]).await;
        assert_eq!(echo(&mut r.client().await).await, Some(7));
    }

    #[tokio::test]
    async fn a_stop_ends_every_connection_and_the_status_says_so() {
        let r = Rig::echo(4, &[]).await;
        let (mut a, mut b) = (r.client().await, r.client().await);
        assert_eq!((echo(&mut a).await, echo(&mut b).await), (Some(7), Some(7)));
        assert!(r.status.running());
        r.stop.cancel();
        tokio::time::timeout(LIMIT, r.task).await.expect("the server returns").unwrap();
        assert!(!r.status.running());
        assert_eq!((r.status.connections(), r.status.connections_total()), (0, 2));
        assert_eq!(echo(&mut a).await, None);
    }

    #[tokio::test]
    async fn a_port_that_is_taken_is_the_start_error() {
        let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = taken.local_addr().unwrap().port();
        let status = ServerStatus::new("modbus", true, "127.0.0.1", i64::from(port), 1);
        let Err(error) = ServerSocket::listen(&status, &[], None).await else { panic!("bound twice") };
        assert!(
            error.to_string().starts_with(&format!("modbus_server: cannot listen on 127.0.0.1:{port}: ")),
            "{error}"
        );
        assert!(!status.running() && status.last_error().unwrap().starts_with("cannot listen on "));
    }
}
