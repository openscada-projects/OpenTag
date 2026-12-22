//! The alarms of the node (docs/spec/alarms.md): the file that keeps their state, and the agent that judges them.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use serde_json::Value;
use tracing::error;

use opentag_alarms::{engine::KIND, AlarmEngine, Now, Publish, Record, Service};
use opentag_core::config::PollerConfig;
use opentag_core::sync::rlock;
use opentag_north::publisher::Sink;

use super::agent::{NorthAgent, Slot};
use super::Poller;

#[derive(Default)]
pub(super) struct AlarmAgent {
    slot: Slot,
    /// Set when the node starts. `Err` says why this node has no alarms.
    service: OnceLock<Result<Arc<Service>, String>>,
}

impl AlarmAgent {
    /// Open the alarm file next to the outbox. A file that cannot be opened leaves the node polling and publishing,
    /// without alarms (docs/spec/alarms.md section 6).
    pub fn open(&self, cfg: &PollerConfig) {
        let path = cfg.alarms.file(&cfg.saf.path);
        let _ = self.service.set(Service::open(&path, &cfg.alarms).map_err(|e| {
            let reason = format!("the alarm file {} cannot be opened: {e}", path.display());
            error!(error = %reason, "alarm.store_failed");
            reason
        }));
    }

    /// The alarms, or why there are none.
    pub fn service(&self) -> Result<Arc<Service>, String> {
        self.service.get().cloned().unwrap_or_else(|| Err("the engine has not started its alarms yet".into()))
    }

    /// The state of this node's alarms as JSON records: what the standby copies (RFC 0003 phase R5).
    pub fn snapshot(&self) -> Vec<Value> {
        self.service().map_or_else(|_| Vec::new(), |a| a.snapshot().iter().map(Record::to_state).collect())
    }

    /// Take the records of the active node as this node's own state.
    pub fn replace(&self, records: &[Value]) -> Result<(), String> {
        let alarms = self.service().map_err(|_| "this node has no alarms")?;
        let parsed: Vec<Record> = records.iter().filter_map(Record::from_state).collect();
        if parsed.len() != records.len() {
            return Err("the active node sent an alarm record this version cannot read".into());
        }
        alarms.replace_state(parsed).map_err(|e| e.to_string())
    }
}

#[async_trait]
impl NorthAgent for AlarmAgent {
    fn name(&self) -> &'static str {
        "alarms"
    }

    fn slot(&self) -> &Slot {
        &self.slot
    }

    fn is_witness(&self) -> bool {
        true
    }

    /// Hand the definitions of the project to the alarms and judge them.
    async fn start(&self, engine: &Poller) {
        let mut run = self.slot.restart().await;
        let Ok(alarms) = self.service() else { return };
        let (definitions, node, payload, topic_prefix) = {
            let l = rlock(&engine.loaded);
            let p = &l.poller;
            (l.alarms.clone(), p.alarms.clone(), p.payload.clone(), p.mqtt.topic_prefix.clone())
        };
        alarms.configure(&definitions, &engine.channels_and_derived(), &node, Now::real());
        let publish = engine.mqtt.link().filter(|_| node.mqtt).map(|link| {
            let sink: Arc<dyn Sink> = link;
            Publish { sink, devices: engine.publish_devices(), payload, topic_prefix }
        });
        run.spawn(Box::new(AlarmEngine::new(alarms, publish)), engine.north_context(KIND));
    }
}
