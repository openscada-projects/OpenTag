//! The socket side: accept connections, frame MBAP requests, answer with [`Handler`].
//!
//! MBAP header: transaction id (2), protocol id (2, always 0), length (2: unit id + PDU), unit id (1). A frame with another
//! protocol id or an impossible length closes the connection, as the specification advises. Requests on one connection
//! are answered in order.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value as Json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tracing::{debug, info};

use opentag_core::config::modbus_server::ModbusServerCfg;
use opentag_core::config::Device;
use opentag_core::store::TagStoreReader;
use opentag_north::plugin::{NorthContext, NorthError, NorthPlugin};
use opentag_north::server::{Connection, Server, ServerReport, ServerSocket};
use opentag_north::server_status::ServerStatus;

use crate::map::Tables;
use crate::pdu::{exception, exception_name, is_write_function, Handler, GATEWAY_TARGET_FAILED};

/// The longest PDU of the specification plus the unit id.
const MAX_FRAME_LEN: usize = 254;

/// What the protocol counts, for logs and the status API (connections and requests are in [`ServerStatus`]).
#[derive(Debug, Default)]
pub struct Counters {
    pub requests: AtomicU64,
    pub exceptions: AtomicU64,
    /// Frames that were not Modbus TCP (a protocol id other than 0, an impossible length): the connection was closed.
    pub malformed: AtomicU64,
    /// Exception responses by code (index = code, 0x0F and above together).
    exception_codes: [AtomicU64; 16],
}

impl Counters {
    fn exception(&self, code: u8) {
        self.exceptions.fetch_add(1, Ordering::Relaxed);
        self.exception_codes[usize::from(code).min(15)].fetch_add(1, Ordering::Relaxed);
    }

    /// Exception responses sent with `code` (every code of 0x0F and above is counted under 0x0F).
    pub fn exceptions_with(&self, code: u8) -> u64 {
        self.exception_codes[usize::from(code).min(15)].load(Ordering::Relaxed)
    }
}

/// What the running Modbus server reports (`GET /api/v1/modbus-server/status`, `/metrics`, `/health`).
#[derive(Debug, Clone)]
pub struct ModbusStatus {
    pub counters: Arc<Counters>,
    /// The unit ids answered (empty: every id).
    unit_ids: Vec<i64>,
    core: ServerStatus,
}

impl ServerReport for ModbusStatus {
    fn core(&self) -> &ServerStatus {
        &self.core
    }

    fn snapshot(&self) -> Json {
        let mut v = self.core.snapshot(&|_, _| {});
        let c = &self.counters;
        let by_code: Vec<Json> = (1u8..=15)
            .filter_map(|code| {
                let n = c.exceptions_with(code);
                (n > 0).then(|| json!({"code": code, "name": exception_name(code), "count": n}))
            })
            .collect();
        v["exceptions"] = json!({"total": c.exceptions.load(Ordering::Relaxed), "by_code": by_code});
        v["malformed_frames"] = json!(c.malformed.load(Ordering::Relaxed));
        v["unit_ids"] = json!(self.unit_ids);
        v
    }
}

pub struct ModbusNorth {
    cfg: ModbusServerCfg,
    tables: Tables,
    status: ModbusStatus,
    listener: Option<TcpListener>,
}

impl Server for ModbusNorth {
    const KIND: &'static str = "modbus";
    type Cfg = ModbusServerCfg;
    type Status = ModbusStatus;

    fn new(cfg: ModbusServerCfg, devices: &[Device]) -> Result<Self, String> {
        cfg.validate()?;
        let (tables, missing) = Tables::build(&cfg.map, devices);
        let status = Self::off(&cfg);
        status.core.set_points(tables.len(), devices, &missing);
        let tables = tables.with_quality(&cfg.quality_block);
        Ok(Self { cfg, tables, status, listener: None })
    }

    fn off(cfg: &ModbusServerCfg) -> ModbusStatus {
        ModbusStatus {
            counters: Arc::default(),
            unit_ids: cfg.unit_ids.clone(),
            core: ServerStatus::new(Self::KIND, cfg.enabled, &cfg.bind, cfg.port, cfg.max_connections),
        }
    }

    fn status(&self) -> ModbusStatus {
        self.status.clone()
    }
}

impl ModbusNorth {
    /// Serve on a listener already bound (tests bind port 0).
    pub fn with_listener(mut self, listener: TcpListener) -> Self {
        self.listener = Some(listener);
        self
    }
}

/// What every connection shares.
struct Shared {
    handler: Handler,
    store: TagStoreReader,
    units: Vec<u8>,
    idle: Option<Duration>,
    counters: Arc<Counters>,
}

#[async_trait]
impl NorthPlugin for ModbusNorth {
    fn kind(&self) -> &'static str {
        Self::KIND
    }

    async fn run(self: Box<Self>, ctx: NorthContext) -> Result<(), NorthError> {
        let ModbusNorth { cfg, tables, status, listener } = *self;
        let ModbusStatus { counters, core, .. } = status;
        // values are read when a request arrives: the change bus is not needed
        let NorthContext { store, shutdown, events, .. } = ctx;
        drop(events);
        let socket = ServerSocket::listen(&core, &cfg.allowed_clients, listener).await?;
        info!(bind = %socket.local(), mapped = core.mapped(), skipped = core.unresolved(), "modbus_server_started");
        let shared = Arc::new(Shared {
            handler: Handler { tables, on_bad_quality: cfg.on_bad_quality, fill_gaps: cfg.fill_gaps },
            store,
            units: cfg.unit_ids.iter().map(|u| *u as u8).collect(),
            idle: (cfg.idle_timeout_s > 0).then(|| Duration::from_secs(cfg.idle_timeout_s as u64)),
            counters: counters.clone(),
        });
        let serve = socket.serve(&shutdown, |conn| {
            let (shared, core, peer) = (shared.clone(), core.clone(), conn.peer);
            async move {
                if let Some(why) = serve_connection(conn, &shared).await {
                    core.set_error(format!("{peer}: {why}"));
                }
            }
        });
        serve.await;
        info!(
            connections = core.connections_total(),
            requests = counters.requests.load(Ordering::Relaxed),
            exceptions = counters.exceptions.load(Ordering::Relaxed),
            "modbus_server_stopped"
        );
        Ok(())
    }
}

/// One connection; returns what to record as the server's last error, if the connection ended with one (a frame that is
/// not Modbus TCP). A client that closes, an idle timeout and a stop are not errors.
async fn serve_connection(conn: Connection, shared: &Shared) -> Option<String> {
    let Connection { mut stream, peer, guard, stop } = conn;
    let Shared { handler, store, units, idle, counters } = shared;
    let mut header = [0u8; 7];
    let mut body = Vec::with_capacity(MAX_FRAME_LEN);
    loop {
        let read = async {
            stream.read_exact(&mut header).await?;
            let len = u16::from_be_bytes([header[4], header[5]]) as usize;
            if header[2] != 0 || header[3] != 0 || !(2..=MAX_FRAME_LEN).contains(&len) {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "bad MBAP header"));
            }
            body.resize(len - 1, 0);
            stream.read_exact(&mut body).await
        };
        let outcome = tokio::select! {
            _ = stop.cancelled() => return None,
            r = async { match *idle { Some(d) => tokio::time::timeout(d, read).await.unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into())), None => read.await } } => r,
        };
        if let Err(e) = outcome {
            debug!(peer = %peer, reason = %e, "modbus_server_disconnected");
            if e.kind() == std::io::ErrorKind::InvalidData {
                counters.malformed.fetch_add(1, Ordering::Relaxed);
                guard.ignored();
                return Some("not a Modbus TCP frame (protocol id or length), connection closed".into());
            }
            return None;
        }
        counters.requests.fetch_add(1, Ordering::Relaxed);
        guard.bytes_in(7 + body.len());
        let unit = header[6];
        let function = body.first().copied().unwrap_or(0);
        let response = if units.is_empty() || units.contains(&unit) {
            handler.respond(store, &body)
        } else {
            exception(function, GATEWAY_TARGET_FAILED)
        };
        if response.first().is_some_and(|f| f & 0x80 != 0) {
            counters.exception(response.get(1).copied().unwrap_or(0));
            // refused: an exception answers it; a write function is also counted as a command that was refused
            guard.refused(is_write_function(function));
        } else {
            guard.answered();
        }
        let mut frame = Vec::with_capacity(7 + response.len());
        frame.extend_from_slice(&header[0..4]);
        frame.extend_from_slice(&((response.len() + 1) as u16).to_be_bytes());
        frame.push(unit);
        frame.extend_from_slice(&response);
        if stream.write_all(&frame).await.is_err() {
            return None;
        }
        guard.bytes_out(frame.len());
    }
}
