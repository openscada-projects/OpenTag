//! The outboxes of the north agents: how one is opened, and what the API, `/metrics`, the system tags and `/health` read of
//! them.

use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tracing::{error, warn};

use opentag_api::{OutboxFailure, OutboxOp};
use opentag_core::metrics::METRICS;
use opentag_core::sync::lock;
use opentag_north::plugin::Outbox;
use opentag_north::saf::{PurgeError, SafOptions, SafStatus, StoreAndForward};
use opentag_north::saf_check::check_location;

use super::{mqtt, Poller};

/// The agents that serve a broker: the API lists their outboxes first.
const BROKER_AGENTS: [&str; 2] = [mqtt::AGENT, opentag_north_sparkplug::node::KIND];

/// Open the outbox file of `agent`. One that cannot be opened does not stop the node: it runs degraded and tries again
/// (SAF-04).
pub(super) fn open(agent: &str, path: &Path, max_bytes: i64, options: SafOptions) -> Outbox {
    report_location(agent, path);
    Arc::new(Mutex::new(StoreAndForward::open_or_degraded(path, max_bytes, options)))
}

/// What the engine says about an outbox file at start (SAF-03): the problems `opentag-engine check` also reports,
/// as events.
/// Nothing here stops the node; an unusable path shows again as `saf.open_failed` when it is opened.
pub(super) fn report_location(agent: &str, path: &Path) {
    let report = check_location(agent, path);
    for e in &report.errors {
        error!(agent, path = %path.display(), detail = %e, "saf.location_invalid");
    }
    for w in &report.warnings {
        warn!(agent, path = %path.display(), detail = %w, "saf.location_warning");
    }
}

/// An outbox that is open: its name, the kind of its agent and the outbox.
type Open = (String, &'static str, Outbox);

impl Poller {
    /// Every outbox that is open, in the order of the API.
    fn open_outboxes(&self) -> Vec<Open> {
        let mut all: Vec<Open> = Vec::new();
        for agent in self.agents() {
            all.extend(agent.outboxes().into_iter().map(|(name, outbox)| (name, agent.name(), outbox)));
        }
        all.sort_by_key(|(_, kind, _)| !BROKER_AGENTS.contains(kind));
        all
    }

    pub(super) fn open_outbox(&self, name: &str) -> Option<Open> {
        self.open_outboxes().into_iter().find(|(n, ..)| n == name)
    }

    /// One snapshot of every outbox with the kind of its agent.
    pub(super) fn outbox_statuses(&self) -> Vec<(&'static str, SafStatus)> {
        self.open_outboxes().into_iter().map(|(_, kind, outbox)| (kind, lock(&outbox).status())).collect()
    }

    /// `GET /api/v1/outboxes`.
    pub(super) fn outboxes_json(&self) -> Value {
        let items: Vec<Value> = self.outbox_statuses().iter().map(|(kind, status)| status_json(kind, status)).collect();
        json!({"items": items})
    }

    /// `GET /api/v1/north/{agent}/outbox`.
    pub(super) fn outbox_status_json(&self, name: &str) -> Option<Value> {
        let (_, kind, outbox) = self.open_outbox(name)?;
        let status = lock(&outbox).status();
        Some(status_json(kind, &status))
    }

    /// Pause, resume or purge an outbox, once `audit` has recorded what is about to be done.
    pub(super) fn control_outbox(
        &self,
        name: &str,
        op: &OutboxOp,
        audit: &mut dyn FnMut(&Value) -> Result<(), String>,
    ) -> Result<Value, OutboxFailure> {
        use OutboxFailure as Fail;
        let (_, kind, outbox) = self.open_outbox(name).ok_or(Fail::NotFound)?;
        let mut outbox = lock(&outbox);
        let now = outbox.status();
        let mut record = json!({"agent": name, "kind": kind, "action": op.name(), "messages": now.messages,
                                "bytes": now.bytes, "paused": now.paused});
        match op {
            OutboxOp::Pause => {
                audit(&record).map_err(Fail::Audit)?;
                outbox.pause();
            }
            OutboxOp::Resume => {
                audit(&record).map_err(Fail::Audit)?;
                outbox.resume();
            }
            OutboxOp::Purge { expect } => {
                let expected = i64::try_from(*expect).unwrap_or(i64::MAX);
                let mut audit = |purged| {
                    record["purged"] = json!(purged);
                    audit(&record)
                };
                outbox.purge(Some(expected), &mut audit).map_err(|e| match e {
                    PurgeError::Changed { current } => Fail::Changed { current: current.max(0) as u64 },
                    PurgeError::Unavailable(why) => Fail::Unavailable(why),
                    PurgeError::Refused(why) => Fail::Audit(why),
                    PurgeError::Failed(why) => Fail::Failed(why),
                })?;
            }
        }
        Ok(status_json(kind, &outbox.status()))
    }

    /// Set the gauges of every outbox in `/metrics` from one snapshot (SAF-14).
    pub(super) fn refresh_outbox_metrics(&self) {
        let g = &METRICS.outbox;
        g.reset();
        for (_, st) in self.outbox_statuses() {
            let agent = [st.agent.as_str()];
            g.messages.with_label_values(&agent).set(st.messages as i64);
            g.bytes.with_label_values(&agent).set(st.bytes as i64);
            g.age_s.with_label_values(&agent).set(st.oldest_age_s.unwrap_or(0.0));
            g.capacity_bytes.with_label_values(&agent).set(st.capacity_bytes as i64);
            g.disk_free_bytes.with_label_values(&agent).set(st.disk_usable_bytes().unwrap_or(0) as i64);
            g.full.with_label_values(&agent).set(i64::from(st.full));
            g.available.with_label_values(&agent).set(i64::from(st.available));
            g.paused.with_label_values(&agent).set(i64::from(st.paused));
            g.disk_low.with_label_values(&agent).set(i64::from(st.disk_low));
        }
    }
}

/// `SafStatus::to_json` and the agent's kind.
pub(super) fn status_json(kind: &str, status: &SafStatus) -> Value {
    let mut out = status.to_json();
    out["kind"] = json!(kind);
    out
}
