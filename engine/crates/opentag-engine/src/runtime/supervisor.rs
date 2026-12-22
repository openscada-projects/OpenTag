//! Watches the north agents. One whose task has ended while the node runs (a panic or an error) is started again, with a pause
//! that doubles from 5 s to 60 s while it keeps failing. Until then `/health` says `degraded` and names it (`north_failed`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::task::JoinHandle;
use tracing::warn;

use opentag_core::sync::lock;

use super::agent::NorthAgent;
use super::Poller;

/// How often the agents are looked at.
const EVERY: Duration = Duration::from_secs(5);
/// An agent that has run this long since its last restart has recovered: its next failure starts the pause over.
const RECOVERED_AFTER: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Supervisor {
    task: Mutex<Option<JoinHandle<()>>>,
    failed: Mutex<Vec<&'static str>>,
    restarts: AtomicU64,
}

impl Supervisor {
    /// The agents that failed and are not back yet.
    pub fn failed(&self) -> Vec<&'static str> {
        lock(&self.failed).clone()
    }

    /// How many times an agent was started again since the node started.
    pub fn restarts(&self) -> u64 {
        self.restarts.load(Relaxed)
    }

    pub fn stop(&self) {
        if let Some(task) = lock(&self.task).take() {
            task.abort();
        }
    }
}

impl Poller {
    pub fn spawn_supervisor(self: &Arc<Self>) {
        let me = self.clone();
        *lock(&self.supervisor.task) = Some(tokio::spawn(async move { me.supervise().await }));
    }

    async fn supervise(&self) {
        let mut backoff = Backoff::default();
        loop {
            tokio::time::sleep(EVERY).await;
            let mut failed: Vec<&dyn NorthAgent> = Vec::new();
            for agent in self.agents() {
                if agent.slot().has_failed().await {
                    failed.push(agent);
                }
            }
            let names: Vec<&'static str> = failed.iter().map(|a| a.name()).collect();
            backoff.forget_healthy(&names, Instant::now());
            *lock(&self.supervisor.failed) = names;
            for agent in failed {
                let name = agent.name();
                if !backoff.due(name, Instant::now()) {
                    continue;
                }
                let _reload = self.reload_lock.lock().await;
                if !agent.slot().has_failed().await {
                    continue; // a reload started it again, or the node became a standby
                }
                let tries = backoff.record(name, Instant::now());
                agent.stop_task().await; // it starts again even though nothing it is built from has changed
                agent.start(self).await;
                self.supervisor.restarts.fetch_add(1, Relaxed);
                warn!(agent = name, attempt = tries, "north.plugin_restarted");
            }
        }
    }
}

/// Pauses between restarts of an agent that keeps failing: 5 s, 10 s, 20 s, 40 s, then 60 s.
#[derive(Default)]
struct Backoff {
    /// agent -> (restarts in a row, when it was last restarted)
    state: HashMap<&'static str, (u32, Instant)>,
}

impl Backoff {
    fn pause(tries: u32) -> Duration {
        Duration::from_secs((5u64 << tries.saturating_sub(1).min(4)).min(60))
    }

    /// Is a restart of `name` allowed now?
    fn due(&self, name: &str, now: Instant) -> bool {
        self.state.get(name).is_none_or(|(tries, at)| now.duration_since(*at) >= Self::pause(*tries))
    }

    /// A restart happened now; returns how many in a row.
    fn record(&mut self, name: &'static str, now: Instant) -> u32 {
        let e = self.state.entry(name).or_insert((0, now));
        *e = (e.0 + 1, now);
        e.0
    }

    /// Agents that are not failing and were restarted long ago start from the beginning next time.
    fn forget_healthy(&mut self, failed: &[&'static str], now: Instant) {
        self.state.retain(|name, (_, at)| failed.contains(name) || now.duration_since(*at) < RECOVERED_AFTER);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failing_agent_is_restarted_after_pauses_that_double_to_a_minute_and_start_over_once_it_has_recovered() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut b = Backoff::default();
        assert!(b.due("opcua", at(0)), "the first failure is restarted at once");
        assert_eq!(b.record("opcua", at(0)), 1);
        assert!(!b.due("opcua", at(4)) && b.due("opcua", at(5)));
        assert_eq!(b.record("opcua", at(5)), 2);
        assert!(!b.due("opcua", at(14)) && b.due("opcua", at(15)), "10 s after the second");
        b.record("opcua", at(15));
        b.record("opcua", at(55));
        b.record("opcua", at(115));
        assert_eq!(b.record("opcua", at(175)), 6);
        assert!(!b.due("opcua", at(234)) && b.due("opcua", at(235)), "never longer than a minute");
        // another agent is not held back by it
        assert!(b.due("logger", at(176)));
        // running for a minute after its last restart, it is forgotten: the next failure restarts at once
        b.forget_healthy(&[], at(200));
        assert!(!b.due("opcua", at(200)), "not yet recovered");
        b.forget_healthy(&[], at(236));
        assert!(b.due("opcua", at(236)) && b.state.is_empty());
        // one that is still failing is kept
        b.record("alarms", at(300));
        b.forget_healthy(&["alarms"], at(900));
        assert_eq!(b.record("alarms", at(900)), 2);
    }
}
