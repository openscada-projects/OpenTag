//! The servers SCADA clients connect to. Each is a crate that implements [`Server`]; here is the one list of them.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Map, Value};
use tracing::error;

use opentag_core::config::{Device, PollerConfig};
use opentag_core::sync::{lock, rlock};
use opentag_north::plugin::NorthPlugin;
use opentag_north::server::{Server, ServerReport};
use opentag_north::server_status::register_metrics;
use opentag_north_dnp3::Dnp3North;
use opentag_north_iec104::Iec104North;
use opentag_north_modbus::ModbusNorth;

use super::agent::{Fingerprint, NorthAgent, Slot};
use super::Poller;

/// The servers of this engine, in the order the API lists them. A new one is a line here: its type and its section of
/// `node.yaml`.
pub(super) fn all() -> Vec<ServerAgent> {
    vec![
        ServerAgent::new::<ModbusNorth>(|cfg| &cfg.modbus_server),
        ServerAgent::new::<Iec104North>(|cfg| &cfg.iec104_server),
        ServerAgent::new::<Dnp3North>(|cfg| &cfg.dnp3_server),
    ]
}

/// One of the servers. The protocol of none of them can tell a client that this node is a standby, so a standby runs none.
pub(super) struct ServerAgent {
    kind: &'static str,
    server: Box<dyn AnyServer>,
    slot: Slot,
    /// What it reports. `None` until it has been started, and on a standby.
    status: Mutex<Option<Report>>,
}

type Report = Arc<dyn ServerReport>;

/// A [`Server`] that is not told from the others by its type.
trait AnyServer: Send + Sync {
    fn settings(&self, cfg: &PollerConfig) -> Value;
    fn off(&self, cfg: &PollerConfig) -> Report;
    fn build(&self, cfg: &PollerConfig, devices: &[Device]) -> Result<(Box<dyn NorthPlugin>, Report), String>;
}

/// Where the settings of the server `S` are.
struct Section<S: Server>(fn(&PollerConfig) -> &S::Cfg);

impl<S: Server> AnyServer for Section<S> {
    fn settings(&self, cfg: &PollerConfig) -> Value {
        json!(self.0(cfg))
    }

    fn off(&self, cfg: &PollerConfig) -> Report {
        Arc::new(S::off(self.0(cfg)))
    }

    fn build(&self, cfg: &PollerConfig, devices: &[Device]) -> Result<(Box<dyn NorthPlugin>, Report), String> {
        let server = S::new(self.0(cfg).clone(), devices)?;
        let status = Arc::new(server.status());
        Ok((Box::new(server), status))
    }
}

impl ServerAgent {
    fn new<S: Server>(section: fn(&PollerConfig) -> &S::Cfg) -> Self {
        // the series exist (at zero) whether the server is on or not
        register_metrics(S::KIND);
        let server = Box::new(Section::<S>(section));
        Self { kind: S::KIND, server, slot: Slot::default(), status: Mutex::new(None) }
    }

    /// What it reports now; for a server that is not started the settings of the loaded project and zeros.
    fn report(&self, cfg: &PollerConfig) -> Report {
        lock(&self.status).clone().unwrap_or_else(|| self.server.off(cfg))
    }
}

#[async_trait]
impl NorthAgent for ServerAgent {
    fn name(&self) -> &'static str {
        self.kind
    }

    fn slot(&self) -> &Slot {
        &self.slot
    }

    /// Started again when its settings or the devices changed: its map is resolved against the devices. Clients reconnect.
    async fn start(&self, engine: &Poller) {
        let cfg = rlock(&engine.loaded).poller.clone();
        let devices = engine.publish_devices();
        let from = Fingerprint { settings: self.server.settings(&cfg), devices: devices.clone() };
        let Some(mut run) = self.slot.restart_from(from).await else { return };
        let off = self.server.off(&cfg);
        let before = lock(&self.status).replace(off.clone());
        if !off.core().enabled() {
            return;
        }
        match self.server.build(&cfg, &devices) {
            Ok((server, status)) => {
                // a server that is replaced shows why the old one failed until it listens itself
                if let Some(before) = before {
                    status.core().inherit_error(before.core());
                }
                *lock(&self.status) = Some(status);
                run.spawn(server, engine.north_context(self.kind));
            }
            Err(e) => {
                let (kind, (host, port)) = (self.kind, off.core().address());
                error!(bind = %format_args!("{host}:{port}"), error = %e, "{kind}_server_start_failed");
                // the status page says why instead of showing nothing
                off.core().set_start_error(e);
            }
        }
    }

    async fn stop(&self) {
        self.stop_task().await;
        *lock(&self.status) = None;
    }
}

impl Poller {
    /// `GET /api/v1/<kind>-server/status`; `None` for a server this engine does not have.
    pub(super) fn server_status_json(&self, kind: &str) -> Option<Value> {
        let server = self.servers.iter().find(|s| s.kind == kind)?;
        Some(server.report(&rlock(&self.loaded).poller).snapshot())
    }

    /// `GET /api/v1/north-servers`: the OPC UA server and the servers here.
    pub(super) fn servers_json(&self) -> Value {
        let cfg = &rlock(&self.loaded).poller;
        let mut items = vec![self.opcua.summary(&cfg.opcua_server)];
        items.extend(self.servers.iter().map(|s| s.report(cfg).core().summary()));
        json!({"items": items})
    }

    /// What `/health` says of the same servers, by name.
    pub(super) fn servers_health(&self) -> Value {
        let cfg = &rlock(&self.loaded).poller;
        let mut servers = Map::new();
        servers.insert(opentag_north_opcua::KIND.into(), self.opcua.health(&cfg.opcua_server));
        servers.extend(self.servers.iter().map(|s| (s.kind.to_string(), s.report(cfg).core().health())));
        Value::Object(servers)
    }
}
