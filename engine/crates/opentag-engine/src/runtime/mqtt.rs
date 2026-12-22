//! The MQTT agent: the link to the broker with its outbox, made once when the node starts, and the publisher that writes the
//! devices' values into it, which a reload starts again.

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use tokio::task::JoinHandle;

use opentag_core::config::PollerConfig;
use opentag_core::metrics::METRICS;
use opentag_core::sync::{lock, rlock};
use opentag_core::system_tags::NorthState;
use opentag_north::mqtt::{LinkOptions, MqttLink};
use opentag_north::plugin::Outbox;
use opentag_north::publisher::{Publisher, PublisherOptions, Sink};
use opentag_north::saf::SafOptions;

use super::agent::{NorthAgent, Slot};
use super::{outboxes, Poller};

/// Agent name of the publisher (`north_lagged_total{agent}`) and of the link's outbox.
pub(super) const AGENT: &str = "mqtt";

/// How long the link may take to say goodbye to the broker.
const GOODBYE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct MqttAgent {
    slot: Slot,
    /// Set when the node starts. The connection and its last will are built once: other broker settings need a restart (D-028).
    link: OnceLock<Arc<MqttLink>>,
    link_task: Mutex<Option<JoinHandle<()>>>,
}

impl MqttAgent {
    /// Open the outbox and connect. The link runs on a standby too: what waits in the outbox is still delivered.
    pub fn connect(&self, cfg: &PollerConfig) {
        // a relative path resolves from the working directory
        let options = SafOptions::from_cfg(AGENT, &cfg.saf).metered();
        let outbox = outboxes::open(AGENT, Path::new(&cfg.saf.path), cfg.saf.max_bytes, options);
        let link = Arc::new(MqttLink::new(cfg.mqtt.clone(), &cfg.instance, outbox, LinkOptions::default()));
        *lock(&self.link_task) = Some(tokio::spawn(link.clone().run()));
        let _ = self.link.set(link);
    }

    pub fn link(&self) -> Option<Arc<MqttLink>> {
        self.link.get().cloned()
    }

    pub async fn disconnect(&self) {
        let Some(link) = self.link() else { return };
        link.stop();
        let task = lock(&self.link_task).take();
        if let Some(mut task) = task {
            if tokio::time::timeout(GOODBYE, &mut task).await.is_err() {
                task.abort();
            }
        }
        lock(link.saf()).close();
    }
}

#[async_trait]
impl NorthAgent for MqttAgent {
    fn name(&self) -> &'static str {
        AGENT
    }

    fn slot(&self) -> &Slot {
        &self.slot
    }

    /// Publish the devices of the project; the link stays.
    async fn start(&self, engine: &Poller) {
        let mut run = self.slot.restart().await;
        let Some(link) = self.link() else { return };
        let (payload, topic_prefix) = {
            let l = rlock(&engine.loaded);
            (l.poller.payload.clone(), l.poller.mqtt.topic_prefix.clone())
        };
        let outbox = link.saf().clone();
        let sink: Arc<dyn Sink> = link;
        let publisher =
            Publisher::new(engine.publish_devices(), sink, payload, PublisherOptions::default(), &topic_prefix);
        run.spawn(Box::new(publisher), engine.north_context(AGENT).with_outbox(outbox));
    }

    fn outboxes(&self) -> Vec<(String, Outbox)> {
        self.link().map(|link| (AGENT.to_string(), link.saf().clone())).into_iter().collect()
    }

    fn folders(&self, _cfg: &PollerConfig) -> Vec<NorthState> {
        let mut folder = NorthState::new(AGENT, "mqtt");
        if let Some(link) = self.link() {
            folder.connected = link.connected();
            folder.published = METRICS.mqtt_published.get();
        }
        vec![folder]
    }
}
