//! The witness of a pair (RFC 0003 §5, phase R2): the third party that turns "I cannot hear my peer" into "my peer is
//! dead" or "the network is split". It holds one **lease** (`holder`, `epoch`, an expiry on its own clock) and answers
//! four calls: `claim`, `renew`, `read` and `release`. Because one arbiter decides, a claim is atomic and the epoch only
//! grows.
//!
//! - [`LeaseTable`]: the lease and its rules, pure and clock-injected (every rule is a test that does not sleep);
//! - [`serve`]: `opentag-engine witness`, a small UDP service around a table (HMAC-signed requests and answers, the
//!   epoch kept in a file so a restart of the witness never gives one out twice);
//! - [`HostWitness`]: the client a node of the pair uses to reach it. [`super::witness_mqtt`] is the other kind.

use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;
use tracing::{info, warn};

use super::epoch::EpochFile;
use super::wire::{self, open, seal, Member};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Call {
    /// Take the lease if it is free, expired or already mine.
    Claim,
    /// Keep the lease I hold.
    Renew,
    /// Who holds it?
    Read,
    /// Give it up now (a planned switchover, after the node stopped polling).
    Release,
}

/// One request to the witness.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub v: u8,
    pub pair: String,
    pub call: Call,
    pub node: String,
    /// The epoch the caller holds (`renew`, `release`).
    pub epoch: u64,
    /// How long the lease lasts after this call, in milliseconds (`claim`, `renew`).
    pub ttl_ms: u64,
    /// Echoed in the answer: an answer that is replayed or meant for another request is refused.
    pub nonce: u64,
}

/// What the witness answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reply {
    /// The lease is the caller's, at this epoch, for `ttl_left_ms` more.
    Granted { epoch: u64, ttl_left_ms: u64 },
    /// The lease is somebody else's (or nobody's: `holder` is `None`), at this epoch, for `remaining_ms` more.
    Held { holder: Option<String>, epoch: u64, remaining_ms: u64 },
    /// The witness did not answer (the client's own result, never sent on the wire).
    Unreachable { why: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Answer {
    nonce: u64,
    reply: Reply,
}

// ------------------------------------------------------------------------------------------------------- lease

/// The lease: who, at which epoch, until when. The epoch is the number of changes of holder, ever.
#[derive(Debug, Clone, Default)]
pub struct LeaseTable {
    holder: Option<String>,
    epoch: u64,
    expires: Option<Instant>,
}

impl LeaseTable {
    pub fn with_epoch(epoch: u64) -> LeaseTable {
        LeaseTable { holder: None, epoch, expires: None }
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    fn live(&self, now: Instant) -> bool {
        self.holder.is_some() && self.expires.is_some_and(|e| now < e)
    }

    fn held(&self, now: Instant) -> Reply {
        let remaining = self.expires.filter(|_| self.live(now)).map_or(0, |e| e.duration_since(now).as_millis() as u64);
        Reply::Held {
            holder: if self.live(now) { self.holder.clone() } else { None },
            epoch: self.epoch,
            remaining_ms: remaining,
        }
    }

    /// Apply a request. Returns the answer and whether the epoch changed (the caller saves it).
    pub fn apply(&mut self, now: Instant, r: &Request) -> (Reply, bool) {
        let ttl = Duration::from_millis(r.ttl_ms.clamp(100, 600_000));
        let mine = self.holder.as_deref() == Some(r.node.as_str());
        match r.call {
            Call::Read => (self.held(now), false),
            Call::Claim => {
                if self.live(now) && !mine {
                    return (self.held(now), false);
                }
                // free, expired, or mine: a new holder is a new epoch, the same holder keeps its own
                let changed = !(mine && self.live(now));
                if changed {
                    self.epoch += 1;
                    self.holder = Some(r.node.clone());
                }
                self.expires = Some(now + ttl);
                (Reply::Granted { epoch: self.epoch, ttl_left_ms: ttl.as_millis() as u64 }, changed)
            }
            Call::Renew => {
                // the holder renews at its epoch, also after the lease ran out as long as nobody else took it. A witness
                // that restarted has no holder but still has the latest epoch (it is saved): the one node that was
                // granted that epoch is the holder, and takes the lease up again
                let restored = self.holder.is_none() && self.epoch > 0 && r.epoch == self.epoch;
                if (mine || restored) && r.epoch == self.epoch {
                    self.holder = Some(r.node.clone());
                    self.expires = Some(now + ttl);
                    (Reply::Granted { epoch: self.epoch, ttl_left_ms: ttl.as_millis() as u64 }, false)
                } else {
                    (self.held(now), false)
                }
            }
            Call::Release => {
                if mine && r.epoch == self.epoch {
                    self.expires = Some(now);
                    (Reply::Granted { epoch: self.epoch, ttl_left_ms: 0 }, false)
                } else {
                    (self.held(now), false)
                }
            }
        }
    }
}

// ----------------------------------------------------------------------------------------------------- the service

/// The pause after a receive that failed.
const RECEIVE_RETRY: Duration = Duration::from_millis(100);

/// `opentag-engine witness`: serve the lease of one pair until the process stops.
pub async fn serve(listen: &str, pair: &str, secret_env: &str, state_dir: &Path) -> Result<(), String> {
    let secret = wire::secret("witness", secret_env)?;
    let socket = UdpSocket::bind(listen).await.map_err(|e| format!("witness: cannot listen on {listen}: {e}"))?;
    let epochs = EpochFile::new(state_dir, "witness", pair);
    let table = LeaseTable::with_epoch(epochs.read());
    info!(listen, pair, epoch = table.epoch(), "witness.started");
    answer(socket, pair, &secret, table, epochs).await;
    Ok(())
}

/// Answer the nodes of `pair` on `socket` until the task is dropped.
async fn answer(socket: UdpSocket, pair: &str, secret: &[u8], mut table: LeaseTable, epochs: EpochFile) {
    let mut buf = vec![0u8; wire::DATAGRAM];
    loop {
        let (n, from) = match socket.recv_from(&mut buf).await {
            Ok(got) => got,
            Err(e) => {
                // on Windows this is how an answer to a node that has gone comes back; the other node still needs the witness
                warn!(error = %e, "witness.receive_failed");
                tokio::time::sleep(RECEIVE_RETRY).await;
                continue;
            }
        };
        let req = match open::<Request>(&buf[..n], secret) {
            Ok(req) => req,
            Err(e) => {
                warn!(from = %from, error = %e.of("a request"), "witness.bad_mac");
                continue;
            }
        };
        if req.pair != pair || req.v != wire::VERSION {
            warn!(from = %from, pair = %req.pair, "witness.other_pair");
            continue;
        }
        let (reply, changed) = table.apply(Instant::now(), &req);
        if changed {
            // the epoch is saved before it is given out: a restart of the witness never repeats one
            if let Err(e) = epochs.save(table.epoch()) {
                warn!(error = %e, "witness.epoch_not_saved");
                continue;
            }
            info!(holder = %req.node, epoch = table.epoch(), "witness.lease_changed");
        }
        let _ = socket.send_to(&seal(&Answer { nonce: req.nonce, reply }, secret), from).await;
    }
}

// --------------------------------------------------------------------------------------------------- the client

/// How a node asks the witness.
#[async_trait]
pub trait Witness: Send + Sync {
    async fn call(&self, call: Call, epoch: u64, ttl: Duration) -> Reply;
}

/// The witness on a host of its own (`opentag-engine witness`).
pub struct HostWitness {
    socket: UdpSocket,
    addr: SocketAddr,
    me: Member,
    timeout: Duration,
}

impl HostWitness {
    pub async fn new(spec: &str, me: Member, timeout: Duration) -> Result<HostWitness, String> {
        let addr = wire::resolve("the witness ", spec).await?;
        let socket = UdpSocket::bind(if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })
            .await
            .map_err(|e| format!("redundancy: {e}"))?;
        Ok(HostWitness { socket, addr, me, timeout })
    }
}

#[async_trait]
impl Witness for HostWitness {
    async fn call(&self, call: Call, epoch: u64, ttl: Duration) -> Reply {
        let nonce: u64 = rand::random();
        let req = Request {
            v: wire::VERSION,
            pair: self.me.pair.clone(),
            call,
            node: self.me.node.clone(),
            epoch,
            ttl_ms: ttl.as_millis() as u64,
            nonce,
        };
        let unreachable = |why: String| Reply::Unreachable { why };
        if let Err(e) = self.socket.send_to(&seal(&req, &self.me.secret), self.addr).await {
            return unreachable(format!("send: {e}"));
        }
        let mut buf = vec![0u8; wire::DATAGRAM];
        let deadline = tokio::time::Instant::now() + self.timeout;
        loop {
            match tokio::time::timeout_at(deadline, self.socket.recv_from(&mut buf)).await {
                Err(_) => return unreachable("the witness did not answer".into()),
                Ok(Err(e)) => return unreachable(format!("receive: {e}")),
                Ok(Ok((n, from))) => {
                    if from != self.addr {
                        continue;
                    }
                    let Ok(answer) = open::<Answer>(&buf[..n], &self.me.secret) else { continue };
                    // an answer to an earlier request (a late one) is not this request's
                    if answer.nonce == nonce {
                        return answer.reply;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(call: Call, node: &str, epoch: u64) -> Request {
        Request { v: 1, pair: "p".into(), call, node: node.into(), epoch, ttl_ms: 1000, nonce: 1 }
    }

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[tokio::test]
    async fn a_datagram_too_long_and_a_node_that_has_gone_do_not_end_the_witness() {
        let dir = std::env::temp_dir().join(format!("opentag-witness-{}", std::process::id()));
        let local = || UdpSocket::bind("127.0.0.1:0");
        let (socket, stray, gone) = (local().await.unwrap(), local().await.unwrap(), local().await.unwrap());
        let addr = socket.local_addr().unwrap();
        let epochs = EpochFile::new(&dir, "witness", "p");
        let table = LeaseTable::with_epoch(epochs.read());
        let service = tokio::spawn(async move { answer(socket, "p", b"secret", table, epochs).await });
        // Windows reports each of the two as an error of the next receive
        stray.send_to(&[0; 9000], addr).await.unwrap();
        gone.send_to(&seal(&req(Call::Read, "b", 0), b"secret"), addr).await.unwrap();
        drop(gone);
        let me = Member { pair: "p".into(), node: "a".into(), secret: b"secret".to_vec() };
        let witness = HostWitness::new(&addr.to_string(), me, Duration::from_secs(5)).await.unwrap();
        let reply = witness.call(Call::Claim, 0, Duration::from_secs(1)).await;
        assert_eq!(reply, Reply::Granted { epoch: 1, ttl_left_ms: 1000 });
        assert!(!service.is_finished());
        service.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_free_lease_is_claimed_once_and_the_epoch_counts_changes_of_holder() {
        let t0 = Instant::now();
        let mut l = LeaseTable::default();
        assert_eq!(l.apply(t0, &req(Call::Read, "a", 0)).0, Reply::Held { holder: None, epoch: 0, remaining_ms: 0 });
        assert_eq!(l.apply(t0, &req(Call::Claim, "a", 0)), (Reply::Granted { epoch: 1, ttl_left_ms: 1000 }, true));
        // the other node is refused while the lease lives, and sees who holds it and for how long
        let (r, changed) = l.apply(at(t0, 400), &req(Call::Claim, "b", 0));
        assert_eq!((r, changed), (Reply::Held { holder: Some("a".into()), epoch: 1, remaining_ms: 600 }, false));
        // the holder claiming again keeps its epoch (a restart inside the lease)
        assert_eq!(
            l.apply(at(t0, 500), &req(Call::Claim, "a", 0)),
            (Reply::Granted { epoch: 1, ttl_left_ms: 1000 }, false)
        );
        // after the expiry the other node takes it, at the next epoch
        assert_eq!(
            l.apply(at(t0, 1600), &req(Call::Claim, "b", 0)),
            (Reply::Granted { epoch: 2, ttl_left_ms: 1000 }, true)
        );
    }

    #[test]
    fn renewing_is_for_the_holder_at_its_epoch_and_a_lost_lease_is_told() {
        let t0 = Instant::now();
        let mut l = LeaseTable::default();
        l.apply(t0, &req(Call::Claim, "a", 0));
        assert!(matches!(l.apply(at(t0, 500), &req(Call::Renew, "a", 1)).0, Reply::Granted { epoch: 1, .. }));
        // a renewal that is late but unchallenged still works: nobody took the lease
        assert!(matches!(l.apply(at(t0, 5000), &req(Call::Renew, "a", 1)).0, Reply::Granted { epoch: 1, .. }));
        // the wrong epoch is refused
        assert!(matches!(l.apply(at(t0, 5100), &req(Call::Renew, "a", 0)).0, Reply::Held { .. }));
        // b takes it after a's lease ran out; a's next renewal is refused and names b
        l.apply(at(t0, 7000), &req(Call::Claim, "b", 0));
        let (r, _) = l.apply(at(t0, 7100), &req(Call::Renew, "a", 1));
        assert_eq!(r, Reply::Held { holder: Some("b".into()), epoch: 2, remaining_ms: 900 });
    }

    #[test]
    fn a_witness_that_restarted_lets_the_holder_of_the_latest_epoch_keep_its_lease() {
        let t0 = Instant::now();
        // the witness restarted: it knows the epoch (saved) and not the holder
        let mut l = LeaseTable::with_epoch(7);
        // the node that was granted epoch 7 renews and keeps it
        assert!(matches!(l.apply(t0, &req(Call::Renew, "a", 7)).0, Reply::Granted { epoch: 7, .. }));
        // and the other node is refused: it cannot claim while a's lease runs
        assert!(matches!(l.apply(at(t0, 100), &req(Call::Claim, "b", 0)).0, Reply::Held { .. }));
        // a node with an older epoch is not the holder
        let mut l = LeaseTable::with_epoch(7);
        assert!(matches!(l.apply(t0, &req(Call::Renew, "b", 6)).0, Reply::Held { holder: None, epoch: 7, .. }));
    }

    #[test]
    fn a_release_frees_the_lease_at_once_for_the_other_node_only_when_the_holder_asks() {
        let t0 = Instant::now();
        let mut l = LeaseTable::default();
        l.apply(t0, &req(Call::Claim, "a", 0));
        // b cannot release a's lease, nor a at the wrong epoch
        assert!(matches!(l.apply(at(t0, 100), &req(Call::Release, "b", 1)).0, Reply::Held { .. }));
        assert!(matches!(l.apply(at(t0, 100), &req(Call::Release, "a", 9)).0, Reply::Held { .. }));
        assert!(matches!(l.apply(at(t0, 100), &req(Call::Release, "a", 1)).0, Reply::Granted { .. }));
        assert_eq!(
            l.apply(at(t0, 101), &req(Call::Read, "b", 0)).0,
            Reply::Held { holder: None, epoch: 1, remaining_ms: 0 }
        );
        assert_eq!(
            l.apply(at(t0, 102), &req(Call::Claim, "b", 0)),
            (Reply::Granted { epoch: 2, ttl_left_ms: 1000 }, true)
        );
    }

    #[test]
    fn the_epoch_never_goes_back_after_the_witness_restarts() {
        let t0 = Instant::now();
        let mut l = LeaseTable::with_epoch(41);
        assert_eq!(l.apply(t0, &req(Call::Claim, "a", 0)).0, Reply::Granted { epoch: 42, ttl_left_ms: 1000 });
    }
}
