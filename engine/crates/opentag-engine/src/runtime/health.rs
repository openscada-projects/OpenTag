//! `/health` and `/health/ready`: how the node is, and whether it has read every device once (D-075).

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::OnceLock;
use std::time::Instant;

use serde_json::{json, Value};

use opentag_core::sync::{lock, rlock};
use opentag_core::FIRM_VERSION;

use super::Poller;

/// A node is ready once it has started and no device waits for its first cycle. It stays ready: a device that a later reload
/// adds does not make it unready.
pub(super) struct Readiness {
    since: Instant,
    started: AtomicBool,
    /// How long it took until every device had been read once.
    initial_scan_ms: OnceLock<u64>,
}

impl Readiness {
    pub fn starting() -> Self {
        Self { since: Instant::now(), started: AtomicBool::new(false), initial_scan_ms: OnceLock::new() }
    }

    /// The start is done: every agent runs.
    pub fn started(&self) {
        self.started.store(true, SeqCst);
    }
}

impl Poller {
    /// Note that the initial scan is over, if it is.
    pub(super) fn check_ready(&self) {
        let r = &self.readiness;
        if r.initial_scan_ms.get().is_none() && r.started.load(SeqCst) && self.waiting_devices().is_empty() {
            let _ = r.initial_scan_ms.set(r.since.elapsed().as_millis() as u64);
        }
    }

    pub(super) fn readiness_json(&self) -> Value {
        // a standby has nothing to scan: it is ready to serve, and says which role it has
        if self.pair.status().is_some() && !self.is_active() {
            return json!({"ready": true, "waiting": [], "role": "standby"});
        }
        self.check_ready();
        let ready = self.readiness.initial_scan_ms.get().is_some();
        let waiting = if ready { Vec::new() } else { self.waiting_devices() };
        if !self.readiness.started.load(SeqCst) {
            return json!({"ready": false, "waiting": waiting, "reason": "starting"});
        }
        json!({"ready": ready, "waiting": waiting})
    }

    pub(super) fn health_json(&self) -> Value {
        let link = self.mqtt.link();
        let north_failed = self.supervisor.failed();
        let pair = self.pair.status();
        // an outbox that is not fine does not stop the node; it says so (`degraded`, `saf_problem`)
        let outboxes = self.outbox_statuses();
        let problems: Vec<(&str, &str)> =
            outboxes.iter().filter_map(|(_, s)| Some((s.agent.as_str(), s.problem_name()?))).collect();
        let worst = ["unavailable", "disk_low"].into_iter().find(|name| problems.iter().any(|(_, p)| p == name));
        let fine = problems.is_empty() && north_failed.is_empty() && pair.as_ref().is_none_or(|p| p.peer_up);
        json!({
            "status": if fine { "ok" } else { "degraded" },
            "role": pair.as_ref().map_or("active", |p| p.role.map_or("starting", |r| r.as_str())),
            "epoch": pair.as_ref().map(|p| p.epoch),
            "pair_ok": pair.as_ref().map(|p| p.peer_up),
            "north_failed": north_failed,
            "north_restarts": self.supervisor.restarts(),
            "version": FIRM_VERSION,
            "instance": rlock(&self.loaded).poller.instance,
            "mqtt_connected": link.as_ref().is_some_and(|l| l.connected()),
            "saf_queue": link.as_ref().map_or(0, |l| lock(l.saf()).count()),
            "saf_ok": problems.is_empty(),
            "saf_problem": worst,
            "saf_problem_agents": problems.iter().map(|(agent, _)| agent).collect::<Vec<_>>(),
            "channels": rlock(&self.channels).workers.len(),
            "devices": self.device_states(),
            "initial_scan_complete": self.readiness.initial_scan_ms.get().is_some(),
            "initial_scan_ms": self.readiness.initial_scan_ms.get(),
            "north_servers": self.servers_health(),
        })
    }
}
