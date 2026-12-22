//! The Sparkplug B edge node (#51): an MQTT session and an outbox of its own.

use std::path::Path;
use std::sync::Mutex;

use async_trait::async_trait;
use serde_json::json;
use tracing::{error, info, warn};

use opentag_core::config::{PollerConfig, SPARKPLUG_LEGACY_OUTBOX};
use opentag_core::sync::{lock, rlock};
use opentag_core::system_tags::NorthState;
use opentag_core::FIRM_VERSION;
use opentag_north::plugin::Outbox;
use opentag_north::saf::{adopt_legacy, Adoption, SafOptions};
use opentag_north_sparkplug::node::{self, NodeConfig, SparkplugNode, KIND};

use super::agent::{Fingerprint, NorthAgent, Slot};
use super::{outboxes, Poller};

#[derive(Default)]
pub(super) struct SparkplugAgent {
    slot: Slot,
    /// The node's outbox, while it runs.
    outbox: Mutex<Option<Outbox>>,
}

/// The node's own outbox: `sparkplug.outbox`, else `<saf.dir>/sparkplug.sqlite` (SAF-19), taking over the file an earlier
/// version kept in `data/` when there is one.
fn open_outbox(cfg: &PollerConfig) -> Outbox {
    let path = cfg.sparkplug.outbox_path(&cfg.saf);
    if cfg.sparkplug.outbox.is_none() {
        let old = Path::new(SPARKPLUG_LEGACY_OUTBOX);
        match adopt_legacy(old, &path) {
            Adoption::Moved => info!(from = %old.display(), to = %path.display(), "saf.adopted"),
            // both files exist: the new one is used and the old one is left as it is
            Adoption::BothExist => warn!(old = %old.display(), new = %path.display(), "saf.legacy_ignored"),
            Adoption::Failed(e) => warn!(old = %old.display(), new = %path.display(), error = %e, "saf.adopt_failed"),
            Adoption::Nothing => {}
        }
    }
    outboxes::open(KIND, &path, cfg.sparkplug.outbox_max_bytes, SafOptions::from_cfg(KIND, &cfg.saf))
}

#[async_trait]
impl NorthAgent for SparkplugAgent {
    fn name(&self) -> &'static str {
        KIND
    }

    fn slot(&self) -> &Slot {
        &self.slot
    }

    /// Started again when its settings, the broker's or the devices changed (its births list every metric). A new node is a new
    /// MQTT session: NDEATH of the old one, then CONNECT and births.
    async fn start(&self, engine: &Poller) {
        let cfg = rlock(&engine.loaded).poller.clone();
        let devices = engine.publish_devices();
        let settings = json!({"sparkplug": cfg.sparkplug, "mqtt": cfg.mqtt, "instance": cfg.instance});
        let from = Fingerprint { settings, devices: devices.clone() };
        let Some(mut run) = self.slot.restart_from(from).await else { return };
        *lock(&self.outbox) = None;
        if !cfg.sparkplug.enabled {
            return;
        }
        let node = match NodeConfig::build(&cfg, &devices, FIRM_VERSION) {
            Ok(node) => node,
            Err(e) => {
                error!(error = %e, "sparkplug_start_failed");
                return;
            }
        };
        let outbox = open_outbox(&cfg);
        *lock(&self.outbox) = Some(outbox.clone());
        run.spawn(Box::new(SparkplugNode::new(node)), engine.north_context(KIND).with_outbox(outbox));
    }

    async fn stop(&self) {
        self.stop_task().await;
        *lock(&self.outbox) = None;
    }

    fn outboxes(&self) -> Vec<(String, Outbox)> {
        lock(&self.outbox).clone().map(|outbox| (KIND.to_string(), outbox)).into_iter().collect()
    }

    fn folders(&self, cfg: &PollerConfig) -> Vec<NorthState> {
        if !cfg.sparkplug.enabled {
            return Vec::new();
        }
        let folder = NorthState::new(KIND, "sparkplug");
        vec![NorthState { connected: node::connected(), published: node::published(), ..folder }]
    }
}
