//! The witness of a pair that is its MQTT broker.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use opentag_core::sync::lock;
use opentag_north::mqtt::{client_options, password_of};
use serde::{Deserialize, Serialize};

use super::witness::{Call, Reply, Witness};

/// The lease as it travels on the broker: one retained message per pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct LeaseMsg {
    holder: String,
    epoch: u64,
    /// Counts the holder's renewals; a message that changes nothing but this is a renewal.
    seq: u64,
    /// The holder gave the lease up (a planned switchover).
    released: bool,
    ttl_ms: u64,
    /// Identifies one publication, so a node knows which message it sees echoed.
    nonce: u64,
}

#[derive(Default)]
struct BrokerState {
    connected: bool,
    /// The last lease message, and when this node saw it (its own clock: a message that was retained for hours is
    /// treated as fresh when it arrives, so a node never takes a lease it cannot be sure ran out).
    latest: Option<(LeaseMsg, Instant)>,
    /// The highest epoch ever seen on the topic.
    epoch_seen: u64,
}

/// The witness is the MQTT broker (RFC 0003 §5, the default): the lease is a retained message on
/// `<prefix>/_pair/<pair>/lease`. A broker has no compare-and-set, so a claim is *publish, wait for it to come back, wait a
/// moment for a rival's claim, read what is last*: best effort, no stronger than the broker. Two nodes that claim in the
/// same instant both read the later message, and the one that does not find itself in it is refused. A host witness is
/// the strong choice.
pub struct MqttWitness {
    client: rumqttc::AsyncClient,
    topic: String,
    node: String,
    state: Arc<Mutex<BrokerState>>,
    changed: Arc<tokio::sync::Notify>,
    /// How long a publication may take to come back, and how long a claim waits for a rival.
    wait: Duration,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MqttWitness {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MqttWitness {
    pub fn new(
        cfg: &opentag_core::config::MqttCfg,
        pair: &str,
        node: &str,
        wait: Duration,
    ) -> Result<MqttWitness, String> {
        let topic = format!("{}/_pair/{pair}/lease", cfg.topic_prefix);
        let client_id = format!("{}-pair", opentag_core::config::slug(node));
        let password = password_of(cfg);
        let mut opts = client_options(cfg, &client_id, password.as_deref())?;
        opts.set_keep_alive(Duration::from_secs(5));
        let (client, mut eventloop) = rumqttc::AsyncClient::new(opts, 16);
        let state = Arc::new(Mutex::new(BrokerState::default()));
        let changed = Arc::new(tokio::sync::Notify::new());
        let (st, ch, cl, tp) = (state.clone(), changed.clone(), client.clone(), topic.clone());
        let cfg = cfg.clone();
        let task = tokio::spawn(async move {
            loop {
                match eventloop.poll().await {
                    Ok(rumqttc::Event::Incoming(rumqttc::Packet::ConnAck(_))) => {
                        let _ = cl.subscribe(&tp, rumqttc::QoS::AtLeastOnce).await;
                        lock(&st).connected = true;
                        ch.notify_waiters();
                    }
                    Ok(rumqttc::Event::Incoming(rumqttc::Packet::Publish(p))) if p.topic == tp => {
                        let Ok(m) = serde_json::from_slice::<LeaseMsg>(&p.payload) else { continue };
                        let mut s = lock(&st);
                        s.epoch_seen = s.epoch_seen.max(m.epoch);
                        s.latest = Some((m, Instant::now()));
                        drop(s);
                        ch.notify_waiters();
                    }
                    Ok(_) => {}
                    Err(_) => {
                        lock(&st).connected = false;
                        ch.notify_waiters();
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        // a certificate may have been renewed; while its files are not usable the last good ones stay
                        if let (true, Ok(now)) = (cfg.tls, client_options(&cfg, &client_id, password.as_deref())) {
                            eventloop.mqtt_options.set_transport(now.transport());
                        }
                    }
                }
            }
        });
        Ok(MqttWitness { client, topic, node: node.to_string(), state, changed, wait, task })
    }

    /// Who holds the lease by now, at which epoch, for how long more.
    fn snapshot(&self, now: Instant) -> (Option<LeaseMsg>, u64, u64) {
        let s = lock(&self.state);
        match &s.latest {
            Some((m, seen)) => {
                let until = *seen + Duration::from_millis(m.ttl_ms);
                let live = !m.released && now < until;
                let remaining = if live { until.duration_since(now).as_millis() as u64 } else { 0 };
                (live.then(|| m.clone()), s.epoch_seen, remaining)
            }
            None => (None, s.epoch_seen, 0),
        }
    }

    fn connected(&self) -> bool {
        lock(&self.state).connected
    }

    async fn publish(&self, msg: &LeaseMsg) -> Result<(), String> {
        let body = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
        self.client
            .publish(&self.topic, rumqttc::QoS::AtLeastOnce, true, body)
            .await
            .map_err(|e| format!("publish: {e}"))
    }

    /// Wait until the message with `nonce` is the latest one we see (our own publication came back), or `wait` is over.
    async fn echoed(&self, nonce: u64) -> bool {
        let seen = || lock(&self.state).latest.as_ref().is_some_and(|(m, _)| m.nonce == nonce);
        let deadline = tokio::time::Instant::now() + self.wait;
        loop {
            let notified = self.changed.notified();
            if seen() {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return seen();
            }
        }
    }
}

#[async_trait]
impl Witness for MqttWitness {
    async fn call(&self, call: Call, epoch: u64, ttl: Duration) -> Reply {
        let unreachable = |why: &str| Reply::Unreachable { why: why.to_string() };
        if !self.connected() {
            return unreachable("not connected to the broker");
        }
        let now = Instant::now();
        let (live, epoch_seen, remaining) = self.snapshot(now);
        let held = |m: &Option<LeaseMsg>, remaining_ms: u64, epoch_seen: u64| Reply::Held {
            holder: m.as_ref().map(|m| m.holder.clone()),
            epoch: m.as_ref().map_or(epoch_seen, |m| m.epoch),
            remaining_ms,
        };
        let mine = live.as_ref().is_some_and(|m| m.holder == self.node);
        let nonce: u64 = rand::random();
        let ttl_ms = ttl.as_millis() as u64;
        match call {
            Call::Read => held(&live, remaining, epoch_seen),
            Call::Claim => {
                if live.is_some() && !mine {
                    return held(&live, remaining, epoch_seen);
                }
                // a new holder is a new epoch; the holder claiming again keeps its own
                let new_epoch = if mine { live.as_ref().map_or(1, |m| m.epoch) } else { epoch_seen + 1 };
                let msg =
                    LeaseMsg { holder: self.node.clone(), epoch: new_epoch, seq: 1, released: false, ttl_ms, nonce };
                if let Err(e) = self.publish(&msg).await {
                    return unreachable(&e);
                }
                if !self.echoed(nonce).await {
                    return unreachable("the broker did not return the claim");
                }
                // a rival that claimed in the same instant lands now; whoever is last is the holder
                tokio::time::sleep(self.wait / 3).await;
                let (after, epoch_seen, remaining) = self.snapshot(Instant::now());
                match after {
                    Some(m) if m.holder == self.node && m.nonce == nonce => {
                        Reply::Granted { epoch: m.epoch, ttl_left_ms: ttl_ms }
                    }
                    other => held(&other, remaining, epoch_seen),
                }
            }
            Call::Renew => {
                // the holder renews its epoch; a broker that lost the message (a restart) has nobody who could have taken
                // it, so the node that holds the latest epoch carries on
                let current = match &live {
                    Some(m) => m.holder == self.node && m.epoch == epoch,
                    None => epoch >= epoch_seen && epoch > 0,
                };
                if !current {
                    return held(&live, remaining, epoch_seen);
                }
                let seq = live.as_ref().map_or(1, |m| m.seq + 1);
                let msg = LeaseMsg { holder: self.node.clone(), epoch, seq, released: false, ttl_ms, nonce };
                if let Err(e) = self.publish(&msg).await {
                    return unreachable(&e);
                }
                if !self.echoed(nonce).await {
                    return unreachable("the broker did not return the renewal");
                }
                let (after, epoch_seen, remaining) = self.snapshot(Instant::now());
                match after {
                    Some(m) if m.holder == self.node && m.nonce == nonce => {
                        Reply::Granted { epoch, ttl_left_ms: ttl_ms }
                    }
                    other => held(&other, remaining, epoch_seen),
                }
            }
            Call::Release => {
                if !(mine && live.as_ref().is_some_and(|m| m.epoch == epoch)) {
                    return held(&live, remaining, epoch_seen);
                }
                let msg = LeaseMsg { holder: self.node.clone(), epoch, seq: 0, released: true, ttl_ms, nonce };
                if let Err(e) = self.publish(&msg).await {
                    return unreachable(&e);
                }
                let _ = self.echoed(nonce).await;
                Reply::Granted { epoch, ttl_left_ms: 0 }
            }
        }
    }
}
