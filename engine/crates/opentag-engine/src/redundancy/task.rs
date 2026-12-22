//! The task of a pair. It sends the heartbeat, hears the peer, asks the witness and hands all of it to the [`Machine`]; what the
//! machine decides it saves, shows, and tells the node.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use opentag_core::config::redundancy::PairPriority;
use opentag_core::sync::lock;
use opentag_core::worker::{fence_in, Fence};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tracing::{info, warn};

use super::copy::{alarm_revision, pull_alarms, pull_project, Mirror, RevisionCache, SyncHooks};
use super::epoch::EpochFile;
use super::machine::{Change, Machine, PeerSeen, PollUntil, Role, Timing};
use super::wire::{self, open, seal, Heartbeat, Member, WireError};
use super::witness::{Call, Reply, Witness};
use super::{Command, RoleInfo, Status};

/// How long after a failed copy the same revision is tried again.
const PROJECT_RETRY: Duration = Duration::from_secs(30);
const ALARMS_RETRY: Duration = Duration::from_secs(10);
/// A planned hand-over releases the lease after this time even when the node has not said that it stopped polling: the peer
/// must not wait for ever.
const RELEASE_ANYWAY: Duration = Duration::from_secs(15);

/// The pair of this node, ready to run.
pub(super) struct Task {
    pub me: Member,
    pub version: String,
    pub priority: PairPriority,
    pub timing: Timing,
    pub socket: UdpSocket,
    /// The peer as the configuration names it, and its address when it was last looked up.
    pub peer: String,
    pub peer_addr: SocketAddr,
    pub witness: Option<Arc<dyn Witness>>,
    pub machine: Machine,
    pub epochs: EpochFile,
    pub sync: Option<SyncHooks>,
    pub fence: Fence,
    pub status: Arc<Mutex<Status>>,
    pub role: watch::Sender<RoleInfo>,
    pub commands: mpsc::Receiver<Command>,
    pub deactivated: Arc<Notify>,
}

impl Task {
    pub async fn run(self) {
        let now = Instant::now();
        let (tell, told) = mpsc::channel(8);
        let mut running = Running {
            pair: self,
            boot: rand::random(),
            seq: 0,
            last_seen: None,
            next_beat: now,
            role_since: now,
            asking: false,
            release: None,
            revisions: RevisionCache::default(),
            project: Mirror::new(PROJECT_RETRY),
            alarms: Mirror::new(ALARMS_RETRY),
            tell,
            told,
            buf: vec![0; wire::DATAGRAM],
        };
        loop {
            running.turn().await;
        }
    }
}

/// What the task waits for.
enum Event {
    /// A datagram of so many bytes.
    Datagram(usize, SocketAddr),
    /// Nothing came for a part of a heartbeat.
    Quiet,
    /// The witness answered a call.
    Answer(Call, Reply),
    /// A copy from the active node has ended, with the revision or the reason.
    Copied(What, Result<String, String>),
    Command(Command),
    /// The node has stopped polling after it was told to stand by.
    Deactivated,
}

#[derive(Clone, Copy)]
enum What {
    Project,
    Alarms,
}

struct Running {
    pair: Task,
    /// With `seq` it tells the heartbeats of this start from those of an earlier one.
    boot: u64,
    seq: u64,
    /// `boot` and `seq` of the peer's last heartbeat.
    last_seen: Option<(u64, u64)>,
    next_beat: Instant,
    role_since: Instant,
    /// A call to the witness is under way.
    asking: bool,
    /// After a planned hand-over: the epoch of the lease to release once the node has stopped polling, and by when at the
    /// latest.
    release: Option<(u64, Instant)>,
    revisions: RevisionCache,
    project: Mirror,
    alarms: Mirror,
    /// What the calls and the copies, on tasks of their own, have to say.
    tell: mpsc::Sender<Event>,
    told: mpsc::Receiver<Event>,
    buf: Vec<u8>,
}

impl Running {
    async fn turn(&mut self) {
        self.beat().await;
        self.ask_the_witness();
        let event = self.next().await;
        let change = self.handle(event).or_else(|| self.pair.machine.tick(Instant::now()));
        if self.release.is_some_and(|(_, latest)| Instant::now() >= latest) {
            self.release_the_lease();
        }
        self.copy_from_the_active_node();
        if let Some(change) = change {
            self.role_changed(&change);
        }
        self.set_the_fence();
        self.show();
    }

    /// Send the heartbeat when it is due.
    async fn beat(&mut self) {
        let now = Instant::now();
        if now < self.next_beat {
            return;
        }
        self.next_beat = now + self.pair.timing.heartbeat;
        if let Some(sync) = &self.pair.sync {
            self.project.ours = self.revisions.revision(&sync.dir);
            self.alarms.ours = sync.alarms.as_ref().map(|alarms| alarm_revision(&(alarms.snapshot)()));
            lock(&self.pair.status).project_rev = self.project.ours.clone();
        }
        self.seq += 1;
        let Task { me, machine, .. } = &self.pair;
        let beat = Heartbeat {
            v: wire::VERSION,
            pair: me.pair.clone(),
            node: me.node.clone(),
            boot: self.boot,
            seq: self.seq,
            role: machine.role(),
            epoch: machine.epoch(),
            priority: self.pair.priority,
            // a node that runs its pair can take over: nothing makes it say otherwise yet
            ready: true,
            version: self.pair.version.clone(),
            witness_ok: machine.witness_ok(),
            want_switch: machine.want_switch(now),
            project_rev: self.project.ours.clone(),
            alarm_rev: self.alarms.ours.clone(),
        };
        match self.pair.socket.send_to(&seal(&beat, &me.secret), self.pair.peer_addr).await {
            Ok(_) => lock(&self.pair.status).sent += 1,
            Err(e) => {
                warn!(peer = %self.pair.peer, error = %e, "pair.send_failed");
                // a name that moved: look it up again for the next one
                if let Ok(addr) = wire::resolve("", &self.pair.peer).await {
                    self.pair.peer_addr = addr;
                }
            }
        }
    }

    /// Make the call the machine wants, on a task of its own: a witness that does not answer must not stop the heartbeat.
    fn ask_the_witness(&mut self) {
        let Some(witness) = self.pair.witness.as_ref().filter(|_| !self.asking) else { return };
        let Some(call) = self.pair.machine.next_call(Instant::now()) else { return };
        self.asking = true;
        let (witness, tell) = (witness.clone(), self.tell.clone());
        let (epoch, ttl) = (self.pair.machine.epoch(), self.pair.timing.takeover);
        tokio::spawn(async move {
            let reply = witness.call(call, epoch, ttl).await;
            let _ = tell.send(Event::Answer(call, reply)).await;
        });
    }

    async fn next(&mut self) -> Event {
        let step = (self.pair.timing.heartbeat / 4).max(Duration::from_millis(25));
        tokio::select! {
            got = tokio::time::timeout(step, self.pair.socket.recv_from(&mut self.buf)) => match got {
                Ok(Ok((n, from))) => Event::Datagram(n, from),
                Ok(Err(e)) => {
                    warn!(error = %e, "pair.receive_failed");
                    tokio::time::sleep(step).await;
                    Event::Quiet
                }
                Err(_) => Event::Quiet,
            },
            Some(event) = self.told.recv() => event,
            Some(command) = self.pair.commands.recv() => Event::Command(command),
            () = self.pair.deactivated.notified() => Event::Deactivated,
        }
    }

    fn handle(&mut self, event: Event) -> Option<Change> {
        match event {
            Event::Datagram(n, from) => return self.heard(n, from),
            Event::Answer(call, reply) => {
                self.asking = false;
                if let Reply::Unreachable { why } = &reply {
                    if self.pair.machine.witness_ok() {
                        warn!(why = %why, "pair.witness_unreachable");
                    }
                }
                return self.pair.machine.on_reply(Instant::now(), call, &reply);
            }
            Event::Command(Command::Switchover { who, reply }) => return self.switch_over(&who, reply),
            Event::Copied(what, result) => self.copied(what, result),
            Event::Deactivated => self.release_the_lease(),
            Event::Quiet => {}
        }
        None
    }

    /// The first `n` bytes of the buffer came from `from`.
    fn heard(&mut self, n: usize, from: SocketAddr) -> Option<Change> {
        let me = &self.pair.me;
        let mut status = lock(&self.pair.status);
        let beat = match open::<Heartbeat>(&self.buf[..n], &me.secret) {
            Ok(beat) => beat,
            Err(e) => {
                status.rejected_bad_mac += 1;
                if e == WireError::BadMac {
                    warn!(from = %from, "pair.bad_mac");
                }
                return None;
            }
        };
        if beat.pair != me.pair || beat.node == me.node {
            status.rejected_other_pair += 1;
            return None;
        }
        if beat.v != wire::VERSION {
            warn!(version = beat.v, "pair.version_mismatch");
            return None;
        }
        if self.last_seen.is_some_and(|(boot, seq)| boot == beat.boot && beat.seq <= seq) {
            status.rejected_replayed += 1;
            return None;
        }
        status.received += 1;
        drop(status);
        self.last_seen = Some((beat.boot, beat.seq));
        let now = Instant::now();
        self.pair.machine.on_peer(now, beat.seen(now))
    }

    /// An operator wants the peer to take over.
    fn switch_over(&mut self, who: &str, reply: oneshot::Sender<Result<(), String>>) -> Option<Change> {
        let now = Instant::now();
        let machine = &mut self.pair.machine;
        let refused = if self.pair.witness.is_none() {
            Some("a switchover needs a witness (witness.kind host or mqtt)".to_string())
        } else if machine.role() != Role::Active {
            Some(format!("this node is {}, not active: ask the active node", machine.role().as_str()))
        } else if !machine.peer().is_some_and(|p| p.ready && is_up(p, now, self.pair.timing)) {
            Some("the peer is not up and ready to take over".to_string())
        } else {
            None
        };
        if let Some(why) = refused {
            let _ = reply.send(Err(why));
            return None;
        }
        let change = machine.yield_now(now, "switchover");
        info!(who = %who, "pair.switchover_requested");
        let _ = reply.send(Ok(()));
        change
    }

    /// Give the lease up after a planned hand-over, if that has not happened yet.
    fn release_the_lease(&mut self) {
        if let (Some((epoch, _)), Some(witness)) = (self.release.take(), self.pair.witness.clone()) {
            let ttl = self.pair.timing.takeover;
            tokio::spawn(async move { witness.call(Call::Release, epoch, ttl).await });
        }
    }

    /// A standby whose project or alarm state is not that of the active node fetches it.
    fn copy_from_the_active_node(&mut self) {
        let now = Instant::now();
        let machine = &self.pair.machine;
        let (Some(sync), Some(peer)) = (&self.pair.sync, machine.peer()) else { return };
        // the active node may have repaired its own project: then the standby has nothing to complain of any more
        if self.project.ours.is_some() && self.project.ours == peer.project_rev {
            lock(&self.pair.status).project_sync_error = None;
        }
        if machine.role() == Role::Active || peer.role != Role::Active || !is_up(peer, now, self.pair.timing) {
            return;
        }
        let (addr, me) = (self.pair.peer_addr, &self.pair.me);
        if self.project.begin(peer.project_rev.as_deref(), now) {
            let (me, apply) = (me.clone(), sync.apply.clone());
            tell_the_end(&self.tell, What::Project, async move {
                let (revision, bundle) = pull_project(addr, &me).await?;
                apply(bundle).await?;
                Ok(revision)
            });
        }
        if let Some(alarms) = &sync.alarms {
            if self.alarms.begin(peer.alarm_rev.as_deref(), now) {
                let (me, apply) = (me.clone(), alarms.apply.clone());
                tell_the_end(&self.tell, What::Alarms, async move {
                    let (revision, records) = pull_alarms(addr, &me).await?;
                    apply(records)?;
                    Ok(revision)
                });
            }
        }
    }

    fn copied(&mut self, what: What, result: Result<String, String>) {
        let status = &mut *lock(&self.pair.status);
        let (mirror, at, error, count) = match what {
            What::Project => (
                &mut self.project,
                &mut status.project_synced_at,
                &mut status.project_sync_error,
                &mut status.project_syncs,
            ),
            What::Alarms => {
                (&mut self.alarms, &mut status.alarm_synced_at, &mut status.alarm_sync_error, &mut status.alarm_syncs)
            }
        };
        mirror.end(&result, Instant::now());
        match (&result, what) {
            (Ok(_), _) => {
                *at = Some(Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true));
                *count += 1;
            }
            (Err(e), What::Project) => warn!(error = %e, "pair.project_sync_failed"),
            (Err(e), What::Alarms) => warn!(error = %e, "pair.alarm_sync_failed"),
        }
        *error = result.err();
        status.project_rev = self.project.ours.clone();
    }

    fn role_changed(&mut self, change: &Change) {
        let now = Instant::now();
        self.role_since = now;
        if change.role == Role::Active {
            if let Err(e) = self.pair.epochs.save(change.epoch) {
                warn!(path = %self.pair.epochs.path().display(), error = %e, "pair.epoch_not_saved");
            }
        }
        if matches!(change.reason, "switchover" | "giveback") {
            self.release = Some((change.epoch, now + RELEASE_ANYWAY));
        }
        let mut status = lock(&self.pair.status);
        status.reason = change.reason.to_string();
        let event = match (change.role, change.reason) {
            (Role::Active, _) => {
                status.takeovers += 1;
                "pair.takeover"
            }
            (Role::Isolated, _) => "pair.isolated",
            (Role::Standby, "peer_has_higher_epoch" | "lease_lost") => {
                status.demotions += 1;
                "pair.demoted"
            }
            (Role::Standby, "switchover" | "giveback") => {
                status.switchovers += 1;
                "pair.switchover"
            }
            _ => "pair.standby",
        };
        drop(status);
        info!(role = change.role.as_str(), epoch = change.epoch, reason = change.reason, event, "pair.role_changed");
        // tell the peer at once
        self.next_beat = now;
        let _ = self.pair.role.send(RoleInfo { role: change.role, epoch: change.epoch });
    }

    /// The channel workers send nothing once the lease may have run out.
    fn set_the_fence(&self) {
        let until = match self.pair.machine.poll_until(Instant::now()) {
            PollUntil::Open => u64::MAX,
            PollUntil::Until(end) => fence_in(end.saturating_duration_since(Instant::now())),
            PollUntil::Closed => 0,
        };
        self.pair.fence.store(until, Relaxed);
    }

    fn show(&self) {
        let now = Instant::now();
        let machine = &self.pair.machine;
        let mut status = lock(&self.pair.status);
        status.role = Some(machine.role());
        status.epoch = machine.epoch();
        status.since_ms = now.duration_since(self.role_since).as_millis() as u64;
        status.witness_ok = machine.witness_ok();
        status.lease_holder = machine.lease_holder().and_then(|(holder, _)| holder);
        if let Some(peer) = machine.peer() {
            status.peer_node = Some(peer.node.clone());
            status.peer_role = Some(peer.role);
            status.peer_epoch = Some(peer.epoch);
            status.peer_silent_for_ms = Some(now.duration_since(peer.at).as_millis() as u64);
            status.peer_up = is_up(peer, now, self.pair.timing);
        }
    }
}

/// The peer was heard within a takeover time.
fn is_up(peer: &PeerSeen, now: Instant, timing: Timing) -> bool {
    now.duration_since(peer.at) < timing.takeover
}

/// Run a copy on a task of its own and tell how it ended.
fn tell_the_end(
    tell: &mpsc::Sender<Event>,
    what: What,
    copy: impl Future<Output = Result<String, String>> + Send + 'static,
) {
    let tell = tell.clone();
    tokio::spawn(async move {
        let result = copy.await;
        let _ = tell.send(Event::Copied(what, result)).await;
    });
}
