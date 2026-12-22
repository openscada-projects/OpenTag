//! A BACnet/IP device on a loopback UDP port: Who-Is/I-Am, ReadProperty, ReadPropertyMultiple (per-property
//! errors), SubscribeCOV with notifications (unconfirmed, or confirmed and then counted when acknowledged, sent at
//! any time by `set`/`notify`, refused per object, cut short by a lifetime cap, forgotten by `restart`),
//! segmented replies, and, when asked, a BBMD or a router in front of the device. Every confirmed service that is not one of the three reads is counted and rejected, so a test can
//! show that none was sent.
//!
//! It frames its answers itself and shares only the value encoding with the codec under test, so the driver is
//! also tested against another implementation (`engine/peers/bacnet`) and frames captured from a third
//! (`tests/conformance/bacnet_ip/`).

use std::collections::{BTreeMap, HashMap};
use std::net::{SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use opentag_bacnet::apdu::{self, Apdu};
use opentag_bacnet::bvlc::{self, function, Bvlc};
use opentag_bacnet::names::{self, error_class, error_code, property};
use opentag_bacnet::npdu::{self, Address};
use opentag_bacnet::service::{self, confirmed, segmentation, IAm, PropertyRef, Request};
use opentag_bacnet::tag::Writer;
use opentag_bacnet::{BacValue, BitString, ObjectId};

/// Segments the device proposes to send between two acknowledgements.
const WINDOW: u8 = 3;

#[derive(Debug, Clone, PartialEq)]
pub enum Prop {
    One(BacValue),
    Array(Vec<BacValue>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacnetOptions {
    pub instance: u32,
    /// Max-APDU-Length-Accepted of the device.
    pub max_apdu: u16,
    pub segmentation: u32,
    /// The device sits behind a router (the same socket) at this network number and MAC address.
    pub routed: Option<(u16, Vec<u8>)>,
}

impl Default for BacnetOptions {
    fn default() -> Self {
        Self { instance: 1234, max_apdu: 1476, segmentation: segmentation::BOTH, routed: None }
    }
}

/// Switches a test flips while the device runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Faults {
    /// Nothing is answered.
    pub mute: bool,
    /// Who-Is is ignored (as when I-Am is broadcast to a port the client does not listen on).
    pub silent_who_is: bool,
    /// ReadPropertyMultiple is rejected as unrecognized.
    pub no_read_property_multiple: bool,
    /// A ReadPropertyMultiple naming an unknown object fails as a whole.
    pub whole_error_for_unknown_object: bool,
    /// SubscribeCOV is answered with an error.
    pub refuse_cov: bool,
    /// SubscribeCOV of these objects is answered with an error.
    pub refuse_cov_for: Vec<ObjectId>,
    /// Notifications are sent as ConfirmedCOVNotification (whatever the subscriber asked for, as some devices
    /// do); an acknowledgement is counted in `Counters::cov_acks`.
    pub confirmed_notifications: bool,
    /// A subscription ends after this long at most, whatever lifetime was asked for (a device that grants less).
    pub lifetime_cap: Option<Duration>,
    /// Subscriptions are accepted but nothing is ever notified.
    pub never_notify: bool,
    /// Foreign device registration is refused.
    pub refuse_registration: bool,
    /// The segment with this number is lost, once.
    pub lose_segment: Option<u8>,
    /// Every answer waits this long.
    pub delay: Option<Duration>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    pub who_is: usize,
    pub read_property: usize,
    pub read_property_multiple: usize,
    pub subscribe: usize,
    pub cancel: usize,
    /// confirmed requests with any other service: a write, a device command, ...
    pub other_services: usize,
    pub segments_sent: usize,
    pub segment_acks: usize,
    pub negative_acks: usize,
    pub registrations: usize,
    pub notifications: usize,
    /// SimpleACKs of confirmed COV notifications that came back
    pub cov_acks: usize,
    /// the most requests that waited for their answer at once (counted only while `Faults::delay` is set: every
    /// answer then waits, so a client that sends a second request before the first is answered shows 2)
    pub max_outstanding: usize,
    /// the most property references one ReadPropertyMultiple named
    pub largest_batch: usize,
    /// the longest request APDU
    pub largest_request: usize,
}

#[derive(Debug, Clone)]
struct Subscription {
    to: SocketAddrV4,
    process: u32,
    object: ObjectId,
    until: Instant,
    lifetime: u32,
}

struct Transfer {
    service: u8,
    chunks: Vec<Vec<u8>>,
}

struct State {
    options: BacnetOptions,
    faults: Faults,
    counters: Counters,
    order: Vec<ObjectId>,
    objects: BTreeMap<ObjectId, BTreeMap<u32, Prop>>,
    subscriptions: Vec<Subscription>,
    transfers: HashMap<(SocketAddrV4, u8), Transfer>,
    foreign: Vec<SocketAddrV4>,
    /// requests waiting for their delayed answer now
    outstanding: usize,
    /// invoke id of the next confirmed notification
    notice_invoke: u8,
    /// the invoke ids of confirmed notifications sent and not yet acknowledged
    unacked: Vec<u8>,
}

pub struct BacnetSim {
    addr: SocketAddr,
    socket: Arc<UdpSocket>,
    state: Arc<Mutex<State>>,
    task: JoinHandle<()>,
}

impl Drop for BacnetSim {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn text(s: &str) -> Prop {
    Prop::One(BacValue::Text(s.to_string()))
}

fn flags(bits: [bool; 4]) -> Prop {
    Prop::One(BacValue::Bits(BitString::from_bools(&bits)))
}

impl State {
    fn source(&self) -> Option<Address> {
        self.options.routed.as_ref().map(|(network, mac)| Address { network: *network, mac: mac.clone() })
    }

    /// Is an NPDU with this destination for the device?
    fn for_me(&self, destination: Option<&Address>) -> bool {
        match (&self.options.routed, destination) {
            (None, None) => true,
            (_, Some(d)) if d.network == npdu::GLOBAL_BROADCAST => true,
            (None, Some(_)) => false,
            (Some(_), None) => false,
            (Some((n, mac)), Some(d)) => d.network == *n && (d.mac.is_empty() || d.mac == *mac),
        }
    }

    fn datagram(&self, apdu: &[u8]) -> Vec<u8> {
        bvlc::frame(function::ORIGINAL_UNICAST, &npdu::encode(None, self.source().as_ref(), false, apdu))
    }

    /// A datagram that wants an answer (a confirmed request of the device's own).
    fn datagram_expecting_reply(&self, apdu: &[u8]) -> Vec<u8> {
        bvlc::frame(function::ORIGINAL_UNICAST, &npdu::encode(None, self.source().as_ref(), true, apdu))
    }

    fn resolve(&self, object: ObjectId) -> ObjectId {
        if object == ObjectId::device(4_194_303) {
            ObjectId::device(self.options.instance)
        } else {
            object
        }
    }

    fn device_property(&self, id: u32) -> Option<Prop> {
        let one = |v| Some(Prop::One(v));
        match id {
            property::OBJECT_IDENTIFIER => one(BacValue::ObjectId(ObjectId::device(self.options.instance))),
            property::OBJECT_NAME => Some(text("SimDevice")),
            property::VENDOR_NAME => Some(text("opentag testkit")),
            property::MODEL_NAME => Some(text("bacnet-sim")),
            property::FIRMWARE_REVISION => Some(text("1.0")),
            property::MAX_APDU_LENGTH_ACCEPTED => one(BacValue::Unsigned(u64::from(self.options.max_apdu))),
            property::SEGMENTATION_SUPPORTED => one(BacValue::Enumerated(self.options.segmentation)),
            property::OBJECT_LIST => Some(Prop::Array(
                std::iter::once(ObjectId::device(self.options.instance))
                    .chain(self.order.iter().copied())
                    .map(BacValue::ObjectId)
                    .collect(),
            )),
            _ => None,
        }
    }

    /// The values of a property, or (class, code).
    fn property(&self, object: ObjectId, p: PropertyRef) -> Result<Vec<BacValue>, (u32, u32)> {
        let found = if object == ObjectId::device(self.options.instance) {
            self.device_property(p.property)
        } else {
            let o = self.objects.get(&object).ok_or((error_class::OBJECT, error_code::UNKNOWN_OBJECT))?;
            o.get(&p.property).cloned()
        };
        let found = found.ok_or((error_class::PROPERTY, error_code::UNKNOWN_PROPERTY))?;
        match (found, p.index) {
            (Prop::One(v), None) => Ok(vec![v]),
            (Prop::One(_), Some(_)) => Err((error_class::PROPERTY, error_code::PROPERTY_IS_NOT_AN_ARRAY)),
            (Prop::Array(v), None) => Ok(v),
            (Prop::Array(v), Some(0)) => Ok(vec![BacValue::Unsigned(v.len() as u64)]),
            (Prop::Array(v), Some(i)) => v
                .get(i as usize - 1)
                .map(|x| vec![x.clone()])
                .ok_or((error_class::PROPERTY, error_code::INVALID_ARRAY_INDEX)),
        }
    }

    fn error_pdu(invoke: u8, service: u8, class: u32, code: u32) -> Vec<u8> {
        let mut w = Writer::new();
        w.value(&BacValue::Enumerated(class));
        w.value(&BacValue::Enumerated(code));
        let mut out = vec![apdu::pdu::ERROR << 4, invoke, service];
        out.extend_from_slice(&w.0);
        out
    }

    fn simple_ack(invoke: u8, service: u8) -> Vec<u8> {
        vec![apdu::pdu::SIMPLE_ACK << 4, invoke, service]
    }

    fn segment(&mut self, key: (SocketAddrV4, u8), index: usize) -> Option<Vec<u8>> {
        let t = self.transfers.get(&key)?;
        let chunk = t.chunks.get(index)?;
        let more = index + 1 < t.chunks.len();
        let mut pdu = vec![
            (apdu::pdu::COMPLEX_ACK << 4) | 0x08 | if more { 0x04 } else { 0 },
            key.1,
            index as u8,
            WINDOW,
            t.service,
        ];
        pdu.extend_from_slice(chunk);
        if self.faults.lose_segment == Some(index as u8) {
            self.faults.lose_segment = None;
            return Some(Vec::new());
        }
        self.counters.segments_sent += 1;
        Some(self.datagram(&pdu))
    }

    /// The datagrams that answer a request whose reply data is `data`.
    #[allow(clippy::too_many_arguments)]
    fn answer(
        &mut self,
        from: SocketAddrV4,
        invoke: u8,
        service: u8,
        data: Vec<u8>,
        accepts_segments: bool,
        limits: u8,
    ) -> Vec<Vec<u8>> {
        let theirs = apdu::APDU_SIZES[usize::from(limits & 0x0F).min(5)];
        let size = usize::from(theirs.min(self.options.max_apdu));
        if data.len() + 3 <= size {
            let mut pdu = vec![apdu::pdu::COMPLEX_ACK << 4, invoke, service];
            pdu.extend_from_slice(&data);
            return vec![self.datagram(&pdu)];
        }
        let sends = matches!(self.options.segmentation, segmentation::BOTH | segmentation::TRANSMIT);
        if !sends || !accepts_segments {
            let abort = [(apdu::pdu::ABORT << 4) | 0x01, invoke, names::abort::SEGMENTATION_NOT_SUPPORTED];
            return vec![self.datagram(&abort)];
        }
        let chunks: Vec<Vec<u8>> = data.chunks(size - 5).map(<[u8]>::to_vec).collect();
        self.transfers.insert((from, invoke), Transfer { service, chunks });
        self.segment((from, invoke), 0).into_iter().collect()
    }

    fn notification(&mut self, s: &Subscription) -> Option<Vec<u8>> {
        let object = self.objects.get(&s.object)?;
        let values = [property::PRESENT_VALUE, property::STATUS_FLAGS]
            .into_iter()
            .filter_map(|id| match object.get(&id) {
                Some(Prop::One(v)) => Some((PropertyRef::new(id), vec![v.clone()])),
                _ => None,
            })
            .collect();
        let n = service::CovNotification {
            process: s.process,
            device: ObjectId::device(self.options.instance),
            object: s.object,
            remaining: s.until.saturating_duration_since(Instant::now()).as_secs().min(u64::from(s.lifetime)) as u32,
            values,
        };
        if self.faults.confirmed_notifications {
            self.notice_invoke = self.notice_invoke.wrapping_add(1);
            let invoke = self.notice_invoke;
            self.unacked.push(invoke);
            let mut pdu = vec![apdu::pdu::CONFIRMED_REQUEST << 4, apdu::apdu_size_code(1476), invoke];
            pdu.push(confirmed::CONFIRMED_COV_NOTIFICATION);
            pdu.extend_from_slice(&n.encode());
            return Some(self.datagram_expecting_reply(&pdu));
        }
        Some(self.datagram(&apdu::unconfirmed(service::unconfirmed::COV_NOTIFICATION, &n.encode())))
    }

    /// A notification of `object` for each live subscription of it (none while the device is mute or never
    /// notifies).
    fn notifications_of(&mut self, object: ObjectId) -> Vec<(SocketAddrV4, Vec<u8>)> {
        if self.faults.never_notify || self.faults.mute {
            return Vec::new();
        }
        let now = Instant::now();
        let live: Vec<Subscription> =
            self.subscriptions.iter().filter(|x| x.object == object && x.until > now).cloned().collect();
        let out: Vec<_> = live.iter().filter_map(|x| self.notification(x).map(|d| (x.to, d))).collect();
        self.counters.notifications += out.len();
        out
    }

    /// What to send back for one confirmed request.
    fn confirmed(&mut self, from: SocketAddrV4, parsed: &Apdu<'_>, length: usize) -> Vec<Vec<u8>> {
        let Apdu::ConfirmedRequest { invoke, service, accepts_segments, limits, .. } = parsed else { return vec![] };
        let (invoke, service, accepts_segments, limits) = (*invoke, *service, *accepts_segments, *limits);
        self.counters.largest_request = self.counters.largest_request.max(length);
        let Ok(request) = Request::decode(parsed) else {
            self.counters.other_services += 1;
            let reject = [apdu::pdu::REJECT << 4, invoke, names::reject::UNRECOGNIZED_SERVICE];
            return vec![self.datagram(&reject)];
        };
        if length > usize::from(self.options.max_apdu) {
            let abort = [(apdu::pdu::ABORT << 4) | 0x01, invoke, names::abort::APDU_TOO_LONG];
            return vec![self.datagram(&abort)];
        }
        match request {
            Request::ReadProperty { object, property: p } => {
                self.counters.read_property += 1;
                let object = self.resolve(object);
                match self.property(object, p) {
                    Err((class, code)) => vec![self.datagram(&Self::error_pdu(invoke, service, class, code))],
                    Ok(values) => {
                        let mut w = Writer::new();
                        w.context_object(0, object);
                        w.context_unsigned(1, u64::from(p.property));
                        if let Some(i) = p.index {
                            w.context_unsigned(2, u64::from(i));
                        }
                        w.opening(3);
                        for v in &values {
                            w.value(v);
                        }
                        w.closing(3);
                        self.answer(from, invoke, service, w.0, accepts_segments, limits)
                    }
                }
            }
            Request::ReadPropertyMultiple(specs) => {
                self.counters.read_property_multiple += 1;
                if self.faults.no_read_property_multiple {
                    let reject = [apdu::pdu::REJECT << 4, invoke, names::reject::UNRECOGNIZED_SERVICE];
                    return vec![self.datagram(&reject)];
                }
                let count: usize = specs.iter().map(|s| s.properties.len()).sum();
                self.counters.largest_batch = self.counters.largest_batch.max(count);
                let mut w = Writer::new();
                for spec in &specs {
                    let object = self.resolve(spec.object);
                    let known = object == ObjectId::device(self.options.instance) || self.objects.contains_key(&object);
                    if !known && self.faults.whole_error_for_unknown_object {
                        let e = Self::error_pdu(invoke, service, error_class::OBJECT, error_code::UNKNOWN_OBJECT);
                        return vec![self.datagram(&e)];
                    }
                    w.context_object(0, object);
                    w.opening(1);
                    for p in &spec.properties {
                        w.context_unsigned(2, u64::from(p.property));
                        if let Some(i) = p.index {
                            w.context_unsigned(3, u64::from(i));
                        }
                        match self.property(object, *p) {
                            Ok(values) => {
                                w.opening(4);
                                for v in &values {
                                    w.value(v);
                                }
                                w.closing(4);
                            }
                            Err((class, code)) => {
                                w.opening(5);
                                w.value(&BacValue::Enumerated(class));
                                w.value(&BacValue::Enumerated(code));
                                w.closing(5);
                            }
                        }
                    }
                    w.closing(1);
                }
                self.answer(from, invoke, service, w.0, accepts_segments, limits)
            }
            Request::SubscribeCov { process, object, lifetime } => {
                self.subscriptions.retain(|s| !(s.to == from && s.process == process && s.object == object));
                let Some(lifetime) = lifetime else {
                    self.counters.cancel += 1;
                    return vec![self.datagram(&Self::simple_ack(invoke, confirmed::SUBSCRIBE_COV))];
                };
                self.counters.subscribe += 1;
                let refused = if !self.objects.contains_key(&object) {
                    Some((error_class::OBJECT, error_code::UNKNOWN_OBJECT))
                } else {
                    (self.faults.refuse_cov || self.faults.refuse_cov_for.contains(&object))
                        .then_some((error_class::SERVICES, error_code::COV_SUBSCRIPTION_FAILED))
                };
                if let Some((class, code)) = refused {
                    return vec![self.datagram(&Self::error_pdu(invoke, service, class, code))];
                }
                let granted = Duration::from_secs(u64::from(lifetime));
                let until = Instant::now() + self.faults.lifetime_cap.map_or(granted, |cap| cap.min(granted));
                let subscription = Subscription { to: from, process, object, until, lifetime };
                let mut out = vec![self.datagram(&Self::simple_ack(invoke, service))];
                if !self.faults.never_notify {
                    if let Some(n) = self.notification(&subscription) {
                        self.counters.notifications += 1;
                        out.push(n);
                    }
                }
                self.subscriptions.push(subscription);
                out
            }
        }
    }

    fn segment_ack(
        &mut self,
        from: SocketAddrV4,
        invoke: u8,
        sequence: u8,
        window: u8,
        negative: bool,
    ) -> Vec<Vec<u8>> {
        self.counters.segment_acks += 1;
        self.counters.negative_acks += usize::from(negative);
        let key = (from, invoke);
        let Some(total) = self.transfers.get(&key).map(|t| t.chunks.len()) else { return vec![] };
        let next = usize::from(sequence) + 1;
        if next >= total {
            self.transfers.remove(&key);
            return vec![];
        }
        (next..total.min(next + usize::from(window))).filter_map(|i| self.segment(key, i)).collect()
    }

    /// The datagrams to send (each with its destination) for one received.
    fn handle(&mut self, from: SocketAddrV4, datagram: &[u8], own: SocketAddrV4) -> Vec<(SocketAddrV4, Vec<u8>)> {
        let result = |code: u16| vec![(from, bvlc::frame(function::RESULT, &code.to_be_bytes()))];
        let Ok(link) = bvlc::parse(datagram) else { return vec![] };
        let distributed = matches!(link, Bvlc::DistributeBroadcast(_));
        match link {
            Bvlc::RegisterForeignDevice { .. } => {
                self.counters.registrations += 1;
                if self.faults.refuse_registration {
                    return result(bvlc::result::REGISTER_FOREIGN_DEVICE_NAK);
                }
                if !self.foreign.contains(&from) {
                    self.foreign.push(from);
                }
                return result(bvlc::result::SUCCESS);
            }
            Bvlc::DistributeBroadcast(_) if !self.foreign.contains(&from) => {
                return result(bvlc::result::DISTRIBUTE_BROADCAST_NAK)
            }
            _ => {}
        }
        let Some(Ok(network)) = link.npdu().map(npdu::parse) else { return vec![] };
        if !self.for_me(network.destination.as_ref()) {
            return vec![];
        }
        let Ok(parsed) = apdu::parse(network.apdu) else { return vec![] };
        let replies = match &parsed {
            Apdu::Unconfirmed { service: service::unconfirmed::WHO_IS, data } => {
                self.counters.who_is += 1;
                let instance = self.options.instance;
                let asked = match service::parse_who_is(data) {
                    Ok(Some((low, high))) => (low..=high).contains(&instance),
                    Ok(None) => true,
                    Err(_) => false,
                };
                if !asked || self.faults.silent_who_is || self.faults.mute {
                    return vec![];
                }
                let i_am = IAm {
                    device: ObjectId::device(instance),
                    max_apdu: u32::from(self.options.max_apdu),
                    segmentation: self.options.segmentation,
                    vendor: 999,
                };
                let apdu = apdu::unconfirmed(service::unconfirmed::I_AM, &i_am.encode());
                if distributed {
                    // as the BBMD forwards the device's broadcast I-Am to the foreign device
                    let mut body = own.ip().octets().to_vec();
                    body.extend_from_slice(&own.port().to_be_bytes());
                    body.extend_from_slice(&npdu::encode(None, self.source().as_ref(), false, &apdu));
                    vec![bvlc::frame(function::FORWARDED_NPDU, &body)]
                } else {
                    vec![self.datagram(&apdu)]
                }
            }
            _ if self.faults.mute => return vec![],
            Apdu::ConfirmedRequest { .. } => self.confirmed(from, &parsed, network.apdu.len()),
            Apdu::SimpleAck { invoke, service } if *service == confirmed::CONFIRMED_COV_NOTIFICATION => {
                if let Some(at) = self.unacked.iter().position(|i| i == invoke) {
                    self.unacked.remove(at);
                    self.counters.cov_acks += 1;
                }
                vec![]
            }
            Apdu::SegmentAck { negative, invoke, sequence, window, .. } => {
                self.segment_ack(from, *invoke, *sequence, *window, *negative)
            }
            _ => vec![],
        };
        replies.into_iter().filter(|r| !r.is_empty()).map(|r| (from, r)).collect()
    }
}

impl BacnetSim {
    pub async fn start(options: BacnetOptions) -> std::io::Result<Self> {
        let socket = Arc::new(UdpSocket::bind(("127.0.0.1", 0)).await?);
        let addr = socket.local_addr()?;
        let SocketAddr::V4(own) = addr else { return Err(std::io::Error::other("no IPv4 address")) };
        let state = Arc::new(Mutex::new(State {
            options,
            faults: Faults::default(),
            counters: Counters::default(),
            order: Vec::new(),
            objects: BTreeMap::new(),
            subscriptions: Vec::new(),
            transfers: HashMap::new(),
            foreign: Vec::new(),
            outstanding: 0,
            notice_invoke: 0,
            unacked: Vec::new(),
        }));
        let (s, st) = (socket.clone(), state.clone());
        let task = tokio::spawn(async move {
            let mut buffer = vec![0u8; 2048];
            loop {
                let Ok((n, SocketAddr::V4(from))) = s.recv_from(&mut buffer).await else {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                };
                let (replies, delay) = {
                    let mut state = lock(&st);
                    let replies = state.handle(from, &buffer[..n], own);
                    let delay = state.faults.delay;
                    if delay.is_some() && !replies.is_empty() {
                        state.outstanding += 1;
                        state.counters.max_outstanding = state.counters.max_outstanding.max(state.outstanding);
                    }
                    (replies, delay)
                };
                match delay {
                    // each answer waits on its own, so a request sent before the last one was answered is seen
                    Some(d) if !replies.is_empty() => {
                        let (s, st) = (s.clone(), st.clone());
                        tokio::spawn(async move {
                            tokio::time::sleep(d).await;
                            for (to, reply) in replies {
                                let _ = s.send_to(&reply, to).await;
                            }
                            lock(&st).outstanding -= 1;
                        });
                    }
                    _ => {
                        for (to, reply) in replies {
                            let _ = s.send_to(&reply, to).await;
                        }
                    }
                }
            }
        });
        Ok(Self { addr, socket, state, task })
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn counters(&self) -> Counters {
        lock(&self.state).counters
    }

    pub fn faults(&self, change: impl FnOnce(&mut Faults)) {
        change(&mut lock(&self.state).faults);
    }

    /// The live subscriptions.
    pub fn subscriptions(&self) -> usize {
        let now = Instant::now();
        lock(&self.state).subscriptions.iter().filter(|s| s.until > now).count()
    }

    /// As after a power cycle: subscriptions, registrations and transfers are gone.
    pub fn restart(&self) {
        let mut s = lock(&self.state);
        s.subscriptions.clear();
        s.transfers.clear();
        s.foreign.clear();
        s.unacked.clear();
    }

    pub fn add(&self, object: ObjectId, properties: impl IntoIterator<Item = (u32, Prop)>) {
        let mut s = lock(&self.state);
        if !s.objects.contains_key(&object) {
            s.order.push(object);
        }
        s.objects.entry(object).or_default().extend(properties);
    }

    fn point(&self, object: ObjectId, name: &str, value: BacValue, more: Vec<(u32, Prop)>) {
        let mut properties = vec![
            (property::OBJECT_NAME, text(name)),
            (property::PRESENT_VALUE, Prop::One(value)),
            (property::STATUS_FLAGS, flags([false; 4])),
            (property::RELIABILITY, Prop::One(BacValue::Enumerated(0))),
            (property::OUT_OF_SERVICE, Prop::One(BacValue::Boolean(false))),
        ];
        properties.extend(more);
        self.add(object, properties);
    }

    pub fn analog(&self, object_type: u16, instance: u32, name: &str, value: f32, units: u32) {
        let more = vec![
            (property::UNITS, Prop::One(BacValue::Enumerated(units))),
            (property::DESCRIPTION, text(&format!("{name} description"))),
        ];
        self.point(ObjectId::new(object_type, instance), name, BacValue::Real(value), more);
    }

    pub fn binary(&self, object_type: u16, instance: u32, name: &str, on: bool) {
        self.point(ObjectId::new(object_type, instance), name, BacValue::Enumerated(u32::from(on)), vec![]);
    }

    pub fn multistate(&self, object_type: u16, instance: u32, name: &str, state: u32, states: &[&str]) {
        let more = vec![
            (property::NUMBER_OF_STATES, Prop::One(BacValue::Unsigned(states.len() as u64))),
            (property::STATE_TEXT, Prop::Array(states.iter().map(|s| BacValue::Text((*s).to_string())).collect())),
        ];
        self.point(ObjectId::new(object_type, instance), name, BacValue::Unsigned(u64::from(state)), more);
    }

    /// Change a property; subscribers of the object hear of a new present value or new flags.
    pub fn set(&self, object: ObjectId, id: u32, value: Prop) {
        let send: Vec<(SocketAddrV4, Vec<u8>)> = {
            let mut s = lock(&self.state);
            s.objects.entry(object).or_default().insert(id, value);
            let notified = matches!(id, property::PRESENT_VALUE | property::STATUS_FLAGS);
            if !notified {
                Vec::new()
            } else {
                s.notifications_of(object)
            }
        };
        for (to, datagram) in send {
            let _ = self.socket.try_send_to(&datagram, SocketAddr::V4(to));
        }
    }

    /// Send every subscriber of `object` a notification of its present state although nothing changed (a device
    /// may do that at any time).
    pub fn notify(&self, object: ObjectId) {
        let send = lock(&self.state).notifications_of(object);
        for (to, datagram) in send {
            let _ = self.socket.try_send_to(&datagram, SocketAddr::V4(to));
        }
    }

    pub fn remove(&self, object: ObjectId, id: u32) {
        if let Some(o) = lock(&self.state).objects.get_mut(&object) {
            o.remove(&id);
        }
    }

    pub fn present_value(&self, object: ObjectId, value: BacValue) {
        self.set(object, property::PRESENT_VALUE, Prop::One(value));
    }

    /// StatusFlags: in-alarm, fault, overridden, out-of-service.
    pub fn status(&self, object: ObjectId, bits: [bool; 4]) {
        self.set(object, property::STATUS_FLAGS, flags(bits));
    }

    pub fn reliability(&self, object: ObjectId, reliability: u32) {
        self.set(object, property::RELIABILITY, Prop::One(BacValue::Enumerated(reliability)));
    }
}
