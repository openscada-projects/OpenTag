//! The push path: values a driver delivers between scans (D-460, ADR-0004 amendment of 2026-12-10).
//!
//! A driver that subscribes (OPC UA monitored items, BACnet COV, ADS notifications) or receives unsolicited
//! data (DNP3 events, SNMP traps) gets a [`PushSink`] from the worker in [`Driver::subscribe`]. The sink is a
//! handle to a bounded queue; the worker's pump takes what is in it and writes it to the tag store through the
//! same code as polled values. Nothing here can send anything to a device: a sink only takes values in.
//!
//! - **Never blocks.** `push` takes a short lock and returns; it is safe inside a protocol stack's callback.
//! - **One sink per connection.** [`PushQueue::open`] closes every sink handed out before, so a notification
//!   from a session the worker has given up cannot reach the store after the tags went `bad_comm`, or mix with
//!   the next session's values.
//! - **Bounded, newest value kept.** The queue holds `capacity` updates in arrival order. When it is full, a
//!   further update waits in a one-per-tag overflow slot: a later update of the same tag replaces it, and that
//!   replaced value is what is lost and counted. So the store always ends at the newest value of every tag, and
//!   only intermediate values of a tag can be dropped. Memory is at most `2 x capacity` updates.
//! - **Liveness.** `alive` (a keep-alive) and every `push` record that the subscription is alive; `lost` says
//!   it is not. The worker reads both to decide whether subscribed tags are fresh and whether to reconnect.
//!
//! [`Driver::subscribe`]: crate::driver::Driver::subscribe

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use tokio::sync::Notify;

use crate::value::{mono, now_utc, Clock, Quality, TagValue};

/// One value a driver delivers between scans: the tag's name and its raw value (the worker scales it).
#[derive(Debug, Clone, PartialEq)]
pub struct PushUpdate {
    pub tag: String,
    pub value: TagValue,
}

/// The smallest queue a device gets, and the largest that "four updates a tag" asks for.
pub const PUSH_QUEUE_MIN: usize = 1024;
pub const PUSH_QUEUE_MAX: usize = 65_536;

/// The queue of a device with `tags` tags: four updates a tag, so the initial values of a new subscription
/// and a burst after them fit, within [`PUSH_QUEUE_MIN`] and [`PUSH_QUEUE_MAX`], and never fewer than one a
/// tag: the overflow slots (one a tag, as many as the capacity) then hold every tag of the device, so the
/// newest value of each is kept however large the device is.
pub fn queue_capacity(tags: usize) -> usize {
    tags.saturating_mul(4).clamp(PUSH_QUEUE_MIN, PUSH_QUEUE_MAX).max(tags)
}

#[derive(Default)]
struct Inner {
    /// The sink of this number is the open one; 0 = none was opened yet.
    epoch: u64,
    open: bool,
    items: VecDeque<PushUpdate>,
    /// The newest value of a tag that found the queue full (see the module docs).
    spill: IndexMap<String, TagValue>,
    /// `mono()` of the last sign of life of the open sink.
    alive_at: f64,
    lost: Option<String>,
    /// The driver asked for a `Driver::service` call now (`PushSink::request_service`, D-492).
    service: bool,
}

/// The bounded queue between a driver's [`PushSink`] and the worker.
pub struct PushQueue {
    inner: Mutex<Inner>,
    capacity: usize,
    notify: Notify,
    accepted: AtomicU64,
    dropped: AtomicU64,
    clock: Option<Clock>,
}

impl std::fmt::Debug for PushQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushQueue").field("capacity", &self.capacity).field("len", &self.len()).finish()
    }
}

impl PushQueue {
    pub fn new(capacity: usize) -> Arc<Self> {
        Self::with_clock(capacity, None)
    }

    /// `clock` stamps a good value that comes without a `source_ts` (tests inject a fixed one).
    pub fn with_clock(capacity: usize, clock: Option<Clock>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner::default()),
            capacity: capacity.max(1),
            notify: Notify::new(),
            accepted: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            clock,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Updates waiting to be taken.
    pub fn len(&self) -> usize {
        let g = self.lock();
        g.items.len() + g.spill.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A sink for a new connection. Every sink handed out before is closed: its pushes are refused. What the
    /// old sink delivered and nobody took yet stays in the queue (call [`shut`](Self::shut) first to take it).
    pub fn open(self: &Arc<Self>) -> PushSink {
        let mut g = self.lock();
        g.epoch += 1;
        g.open = true;
        g.lost = None;
        g.service = false;
        g.alive_at = mono();
        PushSink { queue: self.clone(), epoch: g.epoch }
    }

    /// Close the open sink and take what it delivered, in one step: no update of the closed sink can arrive
    /// after this returns.
    pub fn shut(&self) -> Vec<PushUpdate> {
        let mut g = self.lock();
        g.open = false;
        g.lost = None;
        g.service = false;
        g.epoch += 1;
        Self::drain(&mut g)
    }

    /// Take everything delivered so far: the queue in arrival order, then the overflow slots (each is newer
    /// than every queued update of its tag).
    pub fn take(&self) -> Vec<PushUpdate> {
        Self::drain(&mut self.lock())
    }

    fn drain(g: &mut Inner) -> Vec<PushUpdate> {
        let mut out: Vec<PushUpdate> = g.items.drain(..).collect();
        out.extend(g.spill.drain(..).map(|(tag, value)| PushUpdate { tag, value }));
        out
    }

    /// Wait until a sink pushed something or reported `lost` since the last call.
    pub async fn changed(&self) {
        self.notify.notified().await;
    }

    /// True while a sink is open.
    pub fn is_open(&self) -> bool {
        self.lock().open
    }

    /// Why the open sink's driver said its subscription is gone, if it did.
    pub fn lost(&self) -> Option<String> {
        self.lock().lost.clone()
    }

    /// True when the open sink's driver asked for a service call that has not been made yet.
    pub fn service_wanted(&self) -> bool {
        let g = self.lock();
        g.open && g.service
    }

    /// Take the request for a service call: true if there was one. Called by the worker just before it calls
    /// `Driver::service`, so a request made during the call is not lost.
    pub fn take_service(&self) -> bool {
        let mut g = self.lock();
        std::mem::take(&mut g.service) && g.open
    }

    /// Seconds since the open sink last showed a sign of life (`alive`, a push, or being opened); `None`
    /// when no sink is open.
    pub fn silent_for(&self) -> Option<f64> {
        let g = self.lock();
        g.open.then(|| (mono() - g.alive_at).max(0.0))
    }

    /// Updates accepted since the queue was made.
    pub fn accepted_total(&self) -> u64 {
        self.accepted.load(Ordering::Relaxed)
    }

    /// Updates dropped because the queue was full, since the queue was made.
    pub fn dropped_total(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    fn stamp(&self, value: &mut TagValue) {
        if value.source_ts.is_none() && value.quality == Quality::Good {
            value.source_ts = Some(self.clock.as_ref().map_or_else(now_utc, |c| c()));
        }
    }

    /// Returns how many of `updates` were accepted (the rest: closed sink, or lost to a full queue).
    fn push(&self, epoch: u64, updates: impl IntoIterator<Item = PushUpdate>) -> usize {
        let mut updates = updates.into_iter().peekable();
        if updates.peek().is_none() {
            return 0;
        }
        let (mut accepted, mut dropped) = (0usize, 0u64);
        {
            let mut g = self.lock();
            if !g.open || g.epoch != epoch {
                return 0;
            }
            g.alive_at = mono();
            for mut u in updates {
                self.stamp(&mut u.value);
                if let Some(slot) = g.spill.get_mut(&u.tag) {
                    // the tag already waits behind a full queue: its older value is the one lost
                    *slot = u.value;
                    accepted += 1;
                    dropped += 1;
                } else if g.items.len() < self.capacity {
                    g.items.push_back(u);
                    accepted += 1;
                } else if g.spill.len() < self.capacity {
                    g.spill.insert(u.tag, u.value);
                    accepted += 1;
                } else {
                    dropped += 1; // more distinct tags than the queue is sized for
                }
            }
        }
        self.accepted.fetch_add(accepted as u64, Ordering::Relaxed);
        if dropped > 0 {
            self.dropped.fetch_add(dropped, Ordering::Relaxed);
        }
        self.notify.notify_one();
        accepted
    }
}

/// What a driver holds to deliver values between scans. Cheap to clone, usable from any task or thread, and
/// it never blocks. It has no way to send anything to a device (ADR-0008).
#[derive(Clone)]
pub struct PushSink {
    queue: Arc<PushQueue>,
    epoch: u64,
}

impl std::fmt::Debug for PushSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushSink").field("epoch", &self.epoch).field("open", &self.is_open()).finish()
    }
}

impl PushSink {
    /// Deliver one value of `tag` (the raw value: the worker scales it). A good value without a `source_ts`
    /// is stamped with the time of this call. Returns false when the value was not taken: the worker closed
    /// this sink (the connection it belongs to is gone), or the queue had no room left for it.
    pub fn push(&self, tag: impl Into<String>, value: TagValue) -> bool {
        self.queue.push(self.epoch, [PushUpdate { tag: tag.into(), value }]) == 1
    }

    /// Deliver several values under one lock, in order (several values of one tag stay in order). Returns how
    /// many were taken.
    pub fn push_all(&self, updates: impl IntoIterator<Item = PushUpdate>) -> usize {
        self.queue.push(self.epoch, updates)
    }

    /// The subscription is alive although it has nothing to report (a keep-alive arrived).
    pub fn alive(&self) {
        let mut g = self.queue.lock();
        if g.open && g.epoch == self.epoch {
            g.alive_at = mono();
        }
    }

    /// The subscription is gone (the server deleted it, the listener died): the worker closes the connection
    /// and connects and subscribes again, as after a lost connection on a read.
    pub fn lost(&self, reason: impl Into<String>) {
        {
            let mut g = self.queue.lock();
            if !g.open || g.epoch != self.epoch || g.lost.is_some() {
                return;
            }
            g.lost = Some(reason.into());
        }
        self.queue.notify.notify_one();
    }

    /// The driver has wire work to do now that cannot wait for the time it gave in `Subscribed::service_in`: a
    /// confirmation a device is waiting for, a reading that a received value made necessary (D-492). The worker
    /// calls `Driver::service` as soon as the channel's wire is free and no request of the device is on it.
    /// Never blocks; does nothing on a closed sink.
    pub fn request_service(&self) {
        {
            let mut g = self.queue.lock();
            if !g.open || g.epoch != self.epoch {
                return;
            }
            g.service = true;
        }
        self.queue.notify.notify_one();
    }

    /// False once the worker closed this sink: stop delivering.
    pub fn is_open(&self) -> bool {
        let g = self.queue.lock();
        g.open && g.epoch == self.epoch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Value;

    fn good(v: i64) -> TagValue {
        TagValue::new(Some(Value::Int(v)), Quality::Good, None)
    }

    fn ints(updates: &[PushUpdate]) -> Vec<(String, i64)> {
        updates
            .iter()
            .map(|u| match u.value.value {
                Some(Value::Int(i)) => (u.tag.clone(), i),
                ref other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn updates_come_out_in_order_and_are_stamped() {
        let q = PushQueue::new(8);
        let sink = q.open();
        assert!(sink.push("A", good(1)));
        assert_eq!(sink.push_all([PushUpdate { tag: "A".into(), value: good(2) }]), 1);
        assert!(sink.push("B", TagValue::bad(Quality::BadComm, None)));
        let got = q.take();
        assert_eq!(got.len(), 3);
        assert_eq!(ints(&got[..2]), vec![("A".to_string(), 1), ("A".to_string(), 2)]);
        assert!(got[0].value.source_ts.is_some(), "a good value without a time gets the arrival time");
        assert!(got[0].value.source_ts <= got[1].value.source_ts);
        assert_eq!(got[2].value.source_ts, None, "a bad value keeps no time of its own");
        assert!(q.is_empty());
        assert_eq!((q.accepted_total(), q.dropped_total()), (3, 0));
    }

    #[test]
    fn a_full_queue_keeps_the_newest_value_of_every_tag_and_counts_what_it_drops() {
        let q = PushQueue::new(2);
        let sink = q.open();
        assert!(sink.push("A", good(1)));
        assert!(sink.push("A", good(2)));
        // full: B and A wait in their overflow slots, nothing is lost yet
        assert!(sink.push("B", good(10)));
        assert!(sink.push("A", good(3)));
        assert_eq!(q.dropped_total(), 0);
        // further values replace the waiting ones: those are the dropped ones
        assert!(sink.push("A", good(4)));
        assert!(sink.push("B", good(11)));
        assert_eq!(q.dropped_total(), 2);
        assert_eq!(q.len(), 4, "never more than twice the capacity");
        let got = ints(&q.take());
        assert_eq!(
            got,
            vec![("A".to_string(), 1), ("A".to_string(), 2), ("B".to_string(), 11), ("A".to_string(), 4)],
            "per tag in order, and each tag ends at its newest value"
        );
        // after a take the queue has room again
        assert!(sink.push("A", good(5)));
        assert_eq!(ints(&q.take()), vec![("A".to_string(), 5)]);
    }

    #[test]
    fn more_distinct_tags_than_the_queue_holds_are_dropped_and_counted() {
        let q = PushQueue::new(1);
        let sink = q.open();
        assert!(sink.push("A", good(1)));
        assert!(sink.push("B", good(2)));
        assert!(!sink.push("C", good(3)), "queue and overflow slots are both full");
        assert_eq!(q.dropped_total(), 1);
        assert_eq!(q.len(), 2);
    }

    #[test]
    fn opening_a_new_sink_or_shutting_closes_the_old_one() {
        let q = PushQueue::new(8);
        let old = q.open();
        assert!(old.push("A", good(1)));
        assert_eq!(ints(&q.shut()), vec![("A".to_string(), 1)]);
        assert!(!old.is_open() && !q.is_open());
        assert!(!old.push("A", good(2)), "a closed sink delivers nothing");
        assert_eq!(q.silent_for(), None);
        let new = q.open();
        assert!(!old.push("A", good(3)), "and stays closed when a new one opens");
        old.lost("late");
        assert_eq!(q.lost(), None, "a closed sink cannot report a loss either");
        assert!(new.push("A", good(4)));
        assert_eq!(ints(&q.take()), vec![("A".to_string(), 4)]);
        assert_eq!(q.dropped_total(), 0, "refused by a closed sink is not an overflow");
    }

    #[test]
    fn liveness_and_loss() {
        let q = PushQueue::new(8);
        assert_eq!(q.silent_for(), None);
        let sink = q.open();
        assert!(q.silent_for().unwrap() < 5.0);
        sink.alive();
        sink.lost("subscription deleted");
        sink.lost("second report");
        assert_eq!(q.lost().as_deref(), Some("subscription deleted"));
        q.shut();
        assert_eq!(q.lost(), None);
    }

    #[test]
    fn a_service_request_is_taken_once_and_dies_with_its_sink() {
        let q = PushQueue::new(8);
        let old = q.open();
        assert!(!q.service_wanted());
        old.request_service();
        old.request_service();
        assert!(q.service_wanted());
        assert!(q.take_service());
        assert!(!q.take_service(), "taken: one call for any number of requests");
        old.request_service();
        let new = q.open();
        assert!(!q.service_wanted(), "a request of an earlier connection is gone");
        old.request_service();
        assert!(!q.service_wanted(), "and a closed sink cannot make one");
        new.request_service();
        assert!(q.service_wanted());
        q.shut();
        assert!(!q.service_wanted() && !q.take_service());
    }

    #[tokio::test]
    async fn a_push_wakes_the_waiter_even_when_it_came_first() {
        let q = PushQueue::new(8);
        let sink = q.open();
        sink.push("A", good(1));
        tokio::time::timeout(std::time::Duration::from_secs(5), q.changed()).await.expect("a stored wake-up");
        sink.lost("gone");
        tokio::time::timeout(std::time::Duration::from_secs(5), q.changed()).await.expect("loss wakes too");
    }

    #[test]
    fn capacity_follows_the_tag_count_within_bounds() {
        assert_eq!(queue_capacity(0), PUSH_QUEUE_MIN);
        assert_eq!(queue_capacity(1000), 4000);
        assert_eq!(queue_capacity(20_000), PUSH_QUEUE_MAX);
        assert_eq!(queue_capacity(1_000_000), 1_000_000, "never fewer than one a tag");
    }
}
