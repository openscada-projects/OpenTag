//! What the runtime does with every north agent alike. A north agent is a feature that passes values on: the alarms, the data
//! logger, the output streams, the MQTT publisher, Sparkplug, the OPC UA server, the servers for SCADA clients. What it does
//! is a [`NorthPlugin`], which runs as a task. How that is built from the project, when it has to be started again and what the
//! agent shows of itself is a [`NorthAgent`].
//!
//! Every sequence of the runtime goes over [`Poller::agents`]: the start, a reload, both changes of role in a pair, the
//! supervisor, the stop. None of them names an agent, so a new one cannot be left out of one of them.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::{Mutex, MutexGuard};

use opentag_core::config::{Device, PollerConfig};
use opentag_core::health::{HealthStatus, State};
use opentag_core::sync::{lock, rlock};
use opentag_core::system_tags::NorthState;
use opentag_north::plugin::{self, DeviceStatusReader, NorthContext, NorthHandle, NorthPlugin, Outbox};

use super::Poller;

/// How long a task may take to end before it is aborted.
pub(super) const STOP_GRACE: Duration = Duration::from_secs(5);

#[async_trait]
pub(super) trait NorthAgent: Send + Sync {
    /// Its name in the log, in `north_failed` of `/health`, and the `kind` of its outboxes.
    fn name(&self) -> &'static str;

    /// The place of its task.
    fn slot(&self) -> &Slot;

    /// Run it over the project that is loaded: start it, or start it again. An agent that notices when nothing it is built from
    /// has changed ([`Slot::restart_from`]) goes on running then. One that is switched off is stopped here.
    async fn start(&self, engine: &Poller);

    /// End its task. What else it holds stays for the next start: the connections of the streams, why a server failed.
    async fn stop_task(&self) {
        self.slot().stop().await;
    }

    /// Stop it, until the node is active again or for good: the task and all it holds.
    async fn stop(&self) {
        self.stop_task().await;
    }

    /// It records or judges what it sees. Its task ends before a reload restarts channels, so that a worker that is being
    /// replaced raises no alarm and leaves no row.
    fn is_witness(&self) -> bool {
        false
    }

    /// It runs on the standby of a pair as well (RFC 0003 §9). Only for a protocol that can tell a client so: anyone else would
    /// go on reading the last values the node had when it stopped polling.
    fn on_standby(&self) -> bool {
        false
    }

    /// The outboxes it has open, each with its name (`/api/v1/outboxes`, `_System._North.<name>`).
    fn outboxes(&self) -> Vec<(String, Outbox)> {
        Vec::new()
    }

    /// Its folders in `_System._North` with what they say now, the numbers of the outboxes aside.
    fn folders(&self, _cfg: &PollerConfig) -> Vec<NorthState> {
        Vec::new()
    }
}

/// What an agent was started from: its settings and the devices it serves. An agent restarts exactly when one of the two
/// changed. The device set is the one of [`Poller::publish_devices`]: the agents share one allocation and an unchanged set is
/// recognised by its pointer, where each used to keep a serialized copy of every tag (D-630). Equality is the models' own
/// (`Device == Device`), so the order of the keys of a `params` map is no change.
pub(super) struct Fingerprint {
    pub settings: Value,
    pub devices: Arc<Vec<Device>>,
}

impl PartialEq for Fingerprint {
    fn eq(&self, other: &Self) -> bool {
        self.settings == other.settings && (Arc::ptr_eq(&self.devices, &other.devices) || self.devices == other.devices)
    }
}

/// The place of an agent's task.
#[derive(Default)]
pub(super) struct Slot(Mutex<Run>);

/// The task of an agent, while it runs, and what it was started from, for an agent that keeps track of it.
#[derive(Default)]
pub(super) struct Run {
    from: Option<Fingerprint>,
    task: Option<NorthHandle>,
}

impl Slot {
    /// End the task. The next start runs the agent whether anything changed or not.
    pub async fn stop(&self) {
        drop(self.restart().await);
    }

    /// End the task; [`Run::spawn`] puts the next one in its place.
    pub async fn restart(&self) -> MutexGuard<'_, Run> {
        let mut run = self.0.lock().await;
        run.from = None;
        run.end().await;
        run
    }

    /// [`restart`](Self::restart) an agent that is built from `from`, or `None` when that is what it was started from already:
    /// it goes on as it is.
    pub async fn restart_from(&self, from: Fingerprint) -> Option<MutexGuard<'_, Run>> {
        let mut run = self.0.lock().await;
        if run.from.as_ref() == Some(&from) {
            return None;
        }
        run.end().await;
        run.from = Some(from);
        Some(run)
    }

    /// The task ended and nobody stopped it: a panic or an error.
    pub async fn has_failed(&self) -> bool {
        self.0.lock().await.task.as_ref().is_some_and(NorthHandle::is_finished)
    }

    /// The task it runs on (`None`: none) and the device set it was started with.
    #[cfg(test)]
    pub async fn view(&self) -> (Option<tokio::task::Id>, Option<Arc<Vec<Device>>>) {
        let run = self.0.lock().await;
        (run.task.as_ref().map(NorthHandle::task_id), run.from.as_ref().map(|f| f.devices.clone()))
    }
}

impl Run {
    async fn end(&mut self) {
        if let Some(task) = self.task.take() {
            task.stop(STOP_GRACE).await;
        }
    }

    pub fn spawn(&mut self, plugin: Box<dyn NorthPlugin>, ctx: NorthContext) {
        self.task = Some(plugin::spawn(plugin, ctx));
    }
}

impl Poller {
    /// The north agents in the order they start and stop in: the witnesses first, so that they miss as little as possible.
    /// A new agent is a line here.
    pub(super) fn agents(&self) -> Vec<&dyn NorthAgent> {
        let mut agents: Vec<&dyn NorthAgent> =
            vec![&self.alarms, &self.logger, &self.streams, &self.mqtt, &self.sparkplug, &self.opcua];
        agents.extend(self.servers.iter().map(|server| server as &dyn NorthAgent));
        agents
    }

    /// What a plugin gets of the engine: the tag store, read-only, its changes and the health of the devices.
    pub(super) fn north_context(&self, agent: &str) -> NorthContext {
        NorthContext::new(agent, self.store.reader(), self.status_reader())
    }

    /// Health of a device for the status topics: a polled device from its worker, a virtual device is `ok` while the
    /// derived task runs (each tag's own quality says more).
    fn status_reader(&self) -> DeviceStatusReader {
        let me = self.me.clone();
        DeviceStatusReader::new(move |id: &str| {
            let engine = me.upgrade()?;
            if engine.derived.is_device(id) {
                return Some(HealthStatus { state: State::Ok, last_good: None, errors: 0 });
            }
            engine.worker_for(id).and_then(|w| w.health(id))
        })
    }

    /// The devices every north agent serves: the enabled devices of the channels that run, and the virtual devices of the
    /// enabled derived tags (the same `Device` model, driver `derived`, never polled).
    ///
    /// The set is cached: when it equals the one handed out last the same `Arc` comes back, so the agents (and the
    /// fingerprints that tell whether one must restart) share one allocation instead of one clone of every tag each.
    /// The comparison runs on borrowed devices; a changed set is cloned once.
    pub(super) fn publish_devices(&self) -> Arc<Vec<Device>> {
        let mut cache = lock(&self.publish_set);
        let loaded = rlock(&self.loaded);
        let derived = super::derived::devices(&loaded);
        let live = || loaded.channels.iter().filter(|c| self.runs(c)).flat_map(|c| &c.devices).filter(|d| d.enabled);
        if !cache.iter().eq(live().chain(&derived)) {
            *cache = Arc::new(live().chain(&derived).cloned().collect());
        }
        cache.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentag_core::store::TagStore;
    use opentag_north::plugin::NorthError;
    use serde_json::json;

    /// Runs until it is stopped, or ends at once.
    struct Task {
        ends: bool,
    }

    #[async_trait]
    impl NorthPlugin for Task {
        fn kind(&self) -> &'static str {
            "test"
        }

        async fn run(self: Box<Self>, ctx: NorthContext) -> Result<(), NorthError> {
            if !self.ends {
                ctx.shutdown.cancelled().await;
            }
            Ok(())
        }
    }

    fn context() -> NorthContext {
        NorthContext::new("test", Arc::new(TagStore::new()).reader(), DeviceStatusReader::new(|_| None))
    }

    /// Start an agent with these settings; false when it was left running.
    async fn start(slot: &Slot, settings: Value) -> bool {
        let Some(mut run) = slot.restart_from(Fingerprint { settings, devices: Arc::default() }).await else {
            return false;
        };
        run.spawn(Box::new(Task { ends: false }), context());
        true
    }

    #[tokio::test]
    async fn an_agent_is_started_again_when_what_it_is_built_from_changed_or_after_it_was_stopped() {
        let slot = Slot::default();
        assert!(start(&slot, json!(1)).await, "the first start");
        let first = slot.view().await.0;
        assert!(first.is_some() && !start(&slot, json!(1)).await, "nothing changed");
        assert_eq!(slot.view().await.0, first, "it goes on running");
        assert!(start(&slot, json!(2)).await, "another setting");
        assert_ne!(slot.view().await.0, first);
        slot.stop().await;
        assert!(slot.view().await.0.is_none() && !slot.has_failed().await, "stopped, which is no failure");
        assert!(start(&slot, json!(2)).await, "after a stop it starts with the settings it had");
        slot.stop().await;
    }

    #[tokio::test]
    async fn a_task_that_ends_by_itself_has_failed_until_the_agent_is_started_again() {
        let slot = Slot::default();
        slot.restart().await.spawn(Box::new(Task { ends: true }), context());
        while !slot.has_failed().await {
            tokio::task::yield_now().await;
        }
        slot.restart().await.spawn(Box::new(Task { ends: false }), context());
        assert!(!slot.has_failed().await);
        slot.stop().await;
    }
}
