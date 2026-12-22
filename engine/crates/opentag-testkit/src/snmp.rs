//! A small SNMP agent (v1 and v2c, over UDP on loopback) for tests: an object tree that answers GET, GETNEXT and
//! GETBULK, with SNMPv1's `noSuchName` and v2c's `noSuchObject`, `noSuchInstance` and `endOfMibView`, `tooBig` when a
//! reply would not fit `max_message`, and faults (requests that are never answered). It has **its own BER codec**,
//! written from RFC 3416 and X.690 and not shared with the driver's `snmp2`, so the two can disagree. A SET is
//! counted and refused (`notWritable`): the agent has no way to change its own objects from the network.
//!
//! The agent's other direction is [`notify`]: datagrams of SNMP notifications (v1 traps, v2c traps, informs) and a sender
//! that sends them to a manager, so a manager can be tested on what it receives (D-500). They are encoded here, from the
//! RFCs, not by the library the driver uses.
//!
//! SNMPv3 is not simulated (USM needs a real second implementation): the driver is run against net-snmp's `snmpd`
//! for it (`drivers/snmp/tests/snmpd_peer.rs`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::net::UdpSocket;

/// What an object holds.
#[derive(Debug, Clone, PartialEq)]
pub enum SimValue {
    Integer(i64),
    Counter32(u32),
    Gauge32(u32),
    TimeTicks(u32),
    Counter64(u64),
    Octets(Vec<u8>),
    Ip([u8; 4]),
    Oid(Vec<u32>),
    Opaque(Vec<u8>),
}

impl SimValue {
    pub fn text(s: &str) -> Self {
        SimValue::Octets(s.as_bytes().to_vec())
    }
}

#[derive(Debug, Clone)]
pub struct SnmpOptions {
    pub community: String,
    /// A reply longer than this is answered `tooBig` (1472 fits an Ethernet UDP datagram).
    pub max_message: usize,
    /// Answer SNMPv1 requests (a v2c-only agent drops them).
    pub v1: bool,
}

impl Default for SnmpOptions {
    fn default() -> Self {
        Self { community: "public".into(), max_message: 1472, v1: true }
    }
}

/// How many requests of each kind the agent has seen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    pub get: u64,
    pub get_next: u64,
    pub get_bulk: u64,
    /// SET requests: the driver never sends one, and the agent refuses it.
    pub set: u64,
    /// Any other PDU (a trap, an inform, a response).
    pub other: u64,
    /// Requests with a community that is not the agent's; they are not answered.
    pub wrong_community: u64,
    /// Requests that were not SNMP, or not v1 or v2c.
    pub malformed: u64,
    /// Objects returned by GET, GETNEXT and GETBULK in all.
    pub objects: u64,
}

struct State {
    objects: BTreeMap<Vec<u32>, SimValue>,
    /// Do not answer the next n requests.
    drop_next: usize,
}

pub struct SnmpSim {
    state: Arc<Mutex<State>>,
    counters: Arc<Mutex<Counters>>,
    port: u16,
    delay_ms: Arc<AtomicU64>,
    handled: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for SnmpSim {
    fn drop(&mut self) {
        self.task.abort();
    }
}

// ---------------------------------------------------------------------------------------------------------------- BER

const T_INTEGER: u8 = 0x02;
const T_OCTETS: u8 = 0x04;
const T_NULL: u8 = 0x05;
const T_OID: u8 = 0x06;
const T_SEQUENCE: u8 = 0x30;
const T_IP: u8 = 0x40;
const T_COUNTER32: u8 = 0x41;
const T_GAUGE32: u8 = 0x42;
const T_TIMETICKS: u8 = 0x43;
const T_OPAQUE: u8 = 0x44;
const T_COUNTER64: u8 = 0x46;
const T_NO_SUCH_OBJECT: u8 = 0x80;
const T_NO_SUCH_INSTANCE: u8 = 0x81;
const T_END_OF_MIB_VIEW: u8 = 0x82;
const PDU_GET: u8 = 0xa0;
const PDU_GET_NEXT: u8 = 0xa1;
const PDU_RESPONSE: u8 = 0xa2;
const PDU_SET: u8 = 0xa3;
const PDU_GET_BULK: u8 = 0xa5;

fn length(out: &mut Vec<u8>, n: usize) {
    if n < 128 {
        out.push(n as u8);
    } else {
        let bytes: Vec<u8> = n.to_be_bytes().iter().copied().skip_while(|b| *b == 0).collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
}

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    length(&mut out, content.len());
    out.extend_from_slice(content);
    out
}

fn signed(v: i64) -> Vec<u8> {
    let mut b: Vec<u8> = v.to_be_bytes().to_vec();
    while b.len() > 1 && ((b[0] == 0 && b[1] & 0x80 == 0) || (b[0] == 0xff && b[1] & 0x80 != 0)) {
        b.remove(0);
    }
    b
}

fn unsigned(v: u64) -> Vec<u8> {
    let mut b: Vec<u8> = v.to_be_bytes().iter().copied().skip_while(|x| *x == 0).collect();
    if b.is_empty() || b[0] & 0x80 != 0 {
        b.insert(0, 0);
    }
    b
}

fn oid_bytes(oid: &[u32]) -> Vec<u8> {
    let mut out = Vec::new();
    let sub = |out: &mut Vec<u8>, mut v: u64| {
        let mut chunk = vec![(v & 0x7f) as u8];
        v >>= 7;
        while v > 0 {
            chunk.push((v & 0x7f) as u8 | 0x80);
            v >>= 7;
        }
        chunk.reverse();
        out.extend(chunk);
    };
    if oid.len() >= 2 {
        sub(&mut out, u64::from(oid[0]) * 40 + u64::from(oid[1]));
        for a in &oid[2..] {
            sub(&mut out, u64::from(*a));
        }
    }
    out
}

fn encode_value(v: &SimValue) -> Vec<u8> {
    match v {
        SimValue::Integer(i) => tlv(T_INTEGER, &signed(*i)),
        SimValue::Counter32(n) => tlv(T_COUNTER32, &unsigned(u64::from(*n))),
        SimValue::Gauge32(n) => tlv(T_GAUGE32, &unsigned(u64::from(*n))),
        SimValue::TimeTicks(n) => tlv(T_TIMETICKS, &unsigned(u64::from(*n))),
        SimValue::Counter64(n) => tlv(T_COUNTER64, &unsigned(*n)),
        SimValue::Octets(b) => tlv(T_OCTETS, b),
        SimValue::Ip(a) => tlv(T_IP, a),
        SimValue::Oid(o) => tlv(T_OID, &oid_bytes(o)),
        SimValue::Opaque(b) => tlv(T_OPAQUE, b),
    }
}

/// A BER reader over one slice.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn tlv(&mut self) -> Option<(u8, &'a [u8])> {
        let (&tag, rest) = self.0.split_first()?;
        let (&first, rest) = rest.split_first()?;
        let (len, rest) = if first < 128 {
            (usize::from(first), rest)
        } else {
            let n = usize::from(first & 0x7f);
            if n == 0 || n > 4 || rest.len() < n {
                return None;
            }
            (rest[..n].iter().fold(0usize, |a, b| (a << 8) | usize::from(*b)), &rest[n..])
        };
        if rest.len() < len {
            return None;
        }
        self.0 = &rest[len..];
        Some((tag, &rest[..len]))
    }

    fn expect(&mut self, tag: u8) -> Option<&'a [u8]> {
        self.tlv().filter(|(t, _)| *t == tag).map(|(_, c)| c)
    }

    fn integer(&mut self) -> Option<i64> {
        let c = self.expect(T_INTEGER)?;
        if c.is_empty() || c.len() > 8 {
            return None;
        }
        let neg = c[0] & 0x80 != 0;
        Some(c.iter().fold(if neg { -1i64 } else { 0 }, |a, b| (a << 8) | i64::from(*b)))
    }
}

fn decode_oid(c: &[u8]) -> Option<Vec<u32>> {
    let mut subs: Vec<u64> = Vec::new();
    let mut acc: u64 = 0;
    for (i, b) in c.iter().enumerate() {
        acc = acc.checked_mul(128)?.checked_add(u64::from(b & 0x7f))?;
        if b & 0x80 == 0 {
            subs.push(acc);
            acc = 0;
        } else if i == c.len() - 1 {
            return None;
        }
    }
    let first = *subs.first()?;
    let mut out: Vec<u32> =
        if first < 80 { vec![(first / 40) as u32, (first % 40) as u32] } else { vec![2, (first - 80) as u32] };
    for s in &subs[1..] {
        out.push(u32::try_from(*s).ok()?);
    }
    Some(out)
}

struct Request {
    version: i64,
    community: Vec<u8>,
    pdu: u8,
    id: i64,
    /// error-status / non-repeaters
    a: i64,
    /// error-index / max-repetitions
    b: i64,
    oids: Vec<Vec<u32>>,
}

fn parse(datagram: &[u8]) -> Option<Request> {
    let mut top = Reader(datagram);
    let mut msg = Reader(top.expect(T_SEQUENCE)?);
    let version = msg.integer()?;
    let community = msg.expect(T_OCTETS)?.to_vec();
    let (pdu, body) = msg.tlv()?;
    let mut body = Reader(body);
    let id = body.integer()?;
    let a = body.integer()?;
    let b = body.integer()?;
    let mut list = Reader(body.expect(T_SEQUENCE)?);
    let mut oids = Vec::new();
    while !list.0.is_empty() {
        let mut vb = Reader(list.expect(T_SEQUENCE)?);
        oids.push(decode_oid(vb.expect(T_OID)?)?);
    }
    Some(Request { version, community, pdu, id, a, b, oids })
}

/// What one variable binding of a reply holds.
enum Cell {
    Value(SimValue),
    NoSuchObject,
    NoSuchInstance,
    EndOfMibView,
    Null,
}

fn varbind(oid: &[u32], cell: &Cell) -> Vec<u8> {
    let value = match cell {
        Cell::Value(v) => encode_value(v),
        Cell::NoSuchObject => tlv(T_NO_SUCH_OBJECT, &[]),
        Cell::NoSuchInstance => tlv(T_NO_SUCH_INSTANCE, &[]),
        Cell::EndOfMibView => tlv(T_END_OF_MIB_VIEW, &[]),
        Cell::Null => tlv(T_NULL, &[]),
    };
    tlv(T_SEQUENCE, &[tlv(T_OID, &oid_bytes(oid)), value].concat())
}

fn response(req: &Request, status: i64, index: i64, binds: &[(Vec<u32>, Cell)]) -> Vec<u8> {
    let list: Vec<u8> = binds.iter().flat_map(|(o, c)| varbind(o, c)).collect();
    let pdu = tlv(
        PDU_RESPONSE,
        &[
            tlv(T_INTEGER, &signed(req.id)),
            tlv(T_INTEGER, &signed(status)),
            tlv(T_INTEGER, &signed(index)),
            tlv(T_SEQUENCE, &list),
        ]
        .concat(),
    );
    tlv(T_SEQUENCE, &[tlv(T_INTEGER, &signed(req.version)), tlv(T_OCTETS, &req.community), pdu].concat())
}

// ------------------------------------------------------------------------------------------------------------- agent

impl State {
    fn next_after(&self, oid: &[u32]) -> Option<(&Vec<u32>, &SimValue)> {
        use std::ops::Bound::{Excluded, Unbounded};
        self.objects.range::<[u32], _>((Excluded(oid), Unbounded)).next()
    }

    fn get_cell(&self, oid: &[u32]) -> Cell {
        match self.objects.get(oid) {
            Some(v) => Cell::Value(v.clone()),
            None if self.objects.keys().any(|k| k.len() == oid.len() && k[..k.len() - 1] == oid[..oid.len() - 1]) => {
                Cell::NoSuchInstance
            }
            None => Cell::NoSuchObject,
        }
    }
}

fn handle(state: &Mutex<State>, counters: &Mutex<Counters>, options: &SnmpOptions, datagram: &[u8]) -> Option<Vec<u8>> {
    let Some(req) = parse(datagram) else {
        counters.lock().unwrap().malformed += 1;
        return None;
    };
    let v1 = req.version == 0;
    if !(req.version == 1 || (v1 && options.v1)) {
        counters.lock().unwrap().malformed += 1;
        return None;
    }
    if req.community != options.community.as_bytes() {
        counters.lock().unwrap().wrong_community += 1;
        return None;
    }
    let mut state = state.lock().unwrap();
    if state.drop_next > 0 {
        state.drop_next -= 1;
        return None;
    }
    let mut c = counters.lock().unwrap();
    let mut binds: Vec<(Vec<u32>, Cell)> = Vec::new();
    // v1 has no exception values and no Counter64: the whole request fails with noSuchName at the first such object
    let v1_ok = |v: &SimValue| !matches!(v, SimValue::Counter64(_));
    match req.pdu {
        PDU_GET => {
            c.get += 1;
            for (i, oid) in req.oids.iter().enumerate() {
                let cell = state.get_cell(oid);
                match cell {
                    Cell::Value(ref v) if v1 && !v1_ok(v) => return Some(reply_error(&req, 2, i as i64 + 1)),
                    Cell::Value(_) => binds.push((oid.clone(), cell)),
                    _ if v1 => return Some(reply_error(&req, 2, i as i64 + 1)),
                    _ => binds.push((oid.clone(), cell)),
                }
            }
        }
        PDU_GET_NEXT => {
            c.get_next += 1;
            for (i, oid) in req.oids.iter().enumerate() {
                match state.next_after(oid) {
                    Some((o, v)) if !v1 || v1_ok(v) => binds.push((o.clone(), Cell::Value(v.clone()))),
                    None if !v1 => binds.push((oid.clone(), Cell::EndOfMibView)),
                    _ => return Some(reply_error(&req, 2, i as i64 + 1)),
                }
            }
        }
        PDU_GET_BULK if !v1 => {
            c.get_bulk += 1;
            let non_repeaters = req.a.clamp(0, req.oids.len() as i64) as usize;
            for oid in &req.oids[..non_repeaters] {
                match state.next_after(oid) {
                    Some((o, v)) => binds.push((o.clone(), Cell::Value(v.clone()))),
                    None => binds.push((oid.clone(), Cell::EndOfMibView)),
                }
            }
            let mut cursors: Vec<Vec<u32>> = req.oids[non_repeaters..].to_vec();
            'rows: for _ in 0..req.b.clamp(0, 1000) {
                let mut any = false;
                for cursor in &mut cursors {
                    match state.next_after(cursor).map(|(o, v)| (o.clone(), v.clone())) {
                        Some((o, v)) => {
                            *cursor = o.clone();
                            binds.push((o, Cell::Value(v)));
                            any = true;
                        }
                        None => binds.push((cursor.clone(), Cell::EndOfMibView)),
                    }
                }
                if !any {
                    break 'rows;
                }
            }
        }
        PDU_SET => {
            // refused, whatever it holds: notWritable (v2c) or noSuchName (v1)
            c.set += 1;
            return Some(reply_error(&req, if v1 { 2 } else { 17 }, 1));
        }
        _ => {
            c.other += 1;
            return None;
        }
    }
    c.objects += binds.iter().filter(|(_, cell)| matches!(cell, Cell::Value(_))).count() as u64;
    let out = response(&req, 0, 0, &binds);
    if out.len() > options.max_message {
        return Some(reply_error(&req, 1, 0));
    }
    Some(out)
}

/// An error reply echoes the request's bindings, with NULL values, as RFC 3416 asks.
fn reply_error(req: &Request, status: i64, index: i64) -> Vec<u8> {
    let binds: Vec<(Vec<u32>, Cell)> =
        if status == 1 { Vec::new() } else { req.oids.iter().map(|o| (o.clone(), Cell::Null)).collect() };
    response(req, status, index, &binds)
}

fn oid_of(text: &str) -> Vec<u32> {
    text.trim_start_matches('.').split('.').map(|p| p.parse().expect("a number in an OID")).collect()
}

impl SnmpSim {
    pub async fn start(options: SnmpOptions) -> std::io::Result<Self> {
        Self::start_on(options, "127.0.0.1").await
    }

    /// An agent on another loopback address (`127.0.0.2`): a second agent whose notifications come from an address of its
    /// own.
    pub async fn start_on(options: SnmpOptions, ip: &str) -> std::io::Result<Self> {
        let socket = UdpSocket::bind((ip, 0)).await?;
        let port = socket.local_addr()?.port();
        let state = Arc::new(Mutex::new(State { objects: BTreeMap::new(), drop_next: 0 }));
        let counters = Arc::new(Mutex::new(Counters::default()));
        let delay_ms = Arc::new(AtomicU64::new(0));
        let handled = Arc::new(AtomicUsize::new(0));
        let (s, c, d, h) = (state.clone(), counters.clone(), delay_ms.clone(), handled.clone());
        let task = tokio::spawn(async move {
            let mut buf = vec![0u8; 65_535];
            loop {
                // Windows reports an ICMP port-unreachable (a client that closed its socket) as a receive error: carry on
                let Ok((n, from)) = socket.recv_from(&mut buf).await else { continue };
                let answer = handle(&s, &c, &options, &buf[..n]);
                h.fetch_add(1, Ordering::Relaxed);
                if let Some(bytes) = answer {
                    let wait = d.load(Ordering::Relaxed);
                    if wait > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                    }
                    let _: Result<usize, _> = socket.send_to(&bytes, from).await;
                }
            }
        });
        Ok(Self { state, counters, port, delay_ms, handled, task })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn counters(&self) -> Counters {
        *self.counters.lock().unwrap()
    }

    /// Requests received so far (answered or not).
    pub fn received(&self) -> usize {
        self.handled.load(Ordering::Relaxed)
    }

    /// Put an object in the tree: `sim.set("1.3.6.1.2.1.1.5.0", SimValue::text("agent"))`. A change from the test is
    /// the only way an object changes (the network cannot).
    pub fn set(&self, oid: &str, value: SimValue) {
        self.state.lock().unwrap().objects.insert(oid_of(oid), value);
    }

    pub fn remove(&self, oid: &str) {
        self.state.lock().unwrap().objects.remove(&oid_of(oid));
    }

    /// Do not answer the next `n` requests (a lost datagram).
    pub fn drop_next(&self, n: usize) {
        self.state.lock().unwrap().drop_next = n;
    }

    /// Wait this long before every answer.
    pub fn delay_answers(&self, ms: u64) {
        self.delay_ms.store(ms, Ordering::Relaxed);
    }

    /// The system group, as a small agent has it.
    pub fn with_system(self, descr: &str, name: &str) -> Self {
        self.set("1.3.6.1.2.1.1.1.0", SimValue::text(descr));
        self.set("1.3.6.1.2.1.1.2.0", SimValue::Oid(oid_of("1.3.6.1.4.1.8072.3.2.10")));
        self.set("1.3.6.1.2.1.1.3.0", SimValue::TimeTicks(123_456));
        self.set("1.3.6.1.2.1.1.4.0", SimValue::text("ops@example.invalid"));
        self.set("1.3.6.1.2.1.1.5.0", SimValue::text(name));
        self.set("1.3.6.1.2.1.1.6.0", SimValue::text("Rack 4"));
        self
    }
}

/// Notifications an agent sends: v1 traps, v2c traps and informs, and the socket that sends them (D-500).
pub mod notify {
    use super::*;

    const PDU_TRAP_V1: u8 = 0xa4;
    const PDU_INFORM: u8 = 0xa6;
    const PDU_TRAP_V2: u8 = 0xa7;
    const SYS_UP_TIME: &str = "1.3.6.1.2.1.1.3.0";
    const SNMP_TRAP_OID: &str = "1.3.6.1.6.3.1.1.4.1.0";

    fn message(version: i64, community: &str, pdu: Vec<u8>) -> Vec<u8> {
        tlv(T_SEQUENCE, &[tlv(T_INTEGER, &signed(version)), tlv(T_OCTETS, community.as_bytes()), pdu].concat())
    }

    fn bindings(binds: &[(&str, SimValue)]) -> Vec<u8> {
        let list: Vec<u8> = binds
            .iter()
            .flat_map(|(o, v)| tlv(T_SEQUENCE, &[tlv(T_OID, &oid_bytes(&oid_of(o))), encode_value(v)].concat()))
            .collect();
        tlv(T_SEQUENCE, &list)
    }

    /// The bindings of a v2 notification: `sysUpTime.0`, `snmpTrapOID.0`, then `binds`.
    fn v2_bindings(binds: &[(&str, SimValue)], trap_oid: &str, uptime: u32) -> Vec<u8> {
        let mut all: Vec<(&str, SimValue)> =
            vec![(SYS_UP_TIME, SimValue::TimeTicks(uptime)), (SNMP_TRAP_OID, SimValue::Oid(oid_of(trap_oid)))];
        all.extend(binds.iter().map(|(o, v)| (*o, v.clone())));
        bindings(&all)
    }

    fn v2_pdu(tag: u8, request_id: i32, status: i64, index: i64, list: Vec<u8>) -> Vec<u8> {
        tlv(
            tag,
            &[
                tlv(T_INTEGER, &signed(i64::from(request_id))),
                tlv(T_INTEGER, &signed(status)),
                tlv(T_INTEGER, &signed(index)),
                list,
            ]
            .concat(),
        )
    }

    /// An SNMPv2c trap.
    pub fn v2c_trap(
        community: &str,
        request_id: i32,
        binds: &[(&str, SimValue)],
        trap_oid: &str,
        uptime: u32,
    ) -> Vec<u8> {
        message(1, community, v2_pdu(PDU_TRAP_V2, request_id, 0, 0, v2_bindings(binds, trap_oid, uptime)))
    }

    /// An SNMPv2c InformRequest.
    pub fn v2c_inform(
        community: &str,
        request_id: i32,
        binds: &[(&str, SimValue)],
        trap_oid: &str,
        uptime: u32,
    ) -> Vec<u8> {
        message(1, community, v2_pdu(PDU_INFORM, request_id, 0, 0, v2_bindings(binds, trap_oid, uptime)))
    }

    /// An SNMPv1 Trap-PDU (RFC 1157 section 4.1.6).
    pub fn v1_trap(
        community: &str,
        enterprise: &str,
        agent_addr: [u8; 4],
        generic: i64,
        specific: i64,
        uptime: u32,
        binds: &[(&str, SimValue)],
    ) -> Vec<u8> {
        let pdu = tlv(
            PDU_TRAP_V1,
            &[
                tlv(T_OID, &oid_bytes(&oid_of(enterprise))),
                tlv(T_IP, &agent_addr),
                tlv(T_INTEGER, &signed(generic)),
                tlv(T_INTEGER, &signed(specific)),
                tlv(T_TIMETICKS, &unsigned(u64::from(uptime))),
                bindings(binds),
            ]
            .concat(),
        );
        message(0, community, pdu)
    }

    /// What a datagram is, read independently of the manager under test.
    #[derive(Debug, Clone, PartialEq)]
    pub struct Decoded {
        pub version: i64,
        pub community: Vec<u8>,
        /// The PDU's type byte (0xa2 = Response, 0xa6 = InformRequest, ...).
        pub pdu: u8,
        pub request_id: i64,
        pub error_status: i64,
        pub error_index: i64,
        /// Each variable binding as its encoded bytes.
        pub bindings: Vec<Vec<u8>>,
    }

    pub fn decode(datagram: &[u8]) -> Option<Decoded> {
        let mut top = Reader(datagram);
        let mut msg = Reader(top.expect(T_SEQUENCE)?);
        let version = msg.integer()?;
        let community = msg.expect(T_OCTETS)?.to_vec();
        let (pdu, body) = msg.tlv()?;
        let mut body = Reader(body);
        let request_id = body.integer()?;
        let error_status = body.integer()?;
        let error_index = body.integer()?;
        let mut list = Reader(body.expect(T_SEQUENCE)?);
        let mut bindings = Vec::new();
        while !list.0.is_empty() {
            let before = list.0;
            list.expect(T_SEQUENCE)?;
            bindings.push(before[..before.len() - list.0.len()].to_vec());
        }
        Some(Decoded { version, community, pdu, request_id, error_status, error_index, bindings })
    }

    /// A UDP socket that sends datagrams to a manager from an address of its own (`127.0.0.1`, or `127.0.0.2` for a second
    /// agent: the manager routes by source address) and receives what comes back.
    pub struct Sender {
        socket: UdpSocket,
    }

    impl Sender {
        pub async fn bind(ip: &str) -> std::io::Result<Self> {
            Ok(Self { socket: UdpSocket::bind((ip, 0)).await? })
        }

        pub async fn send(&self, manager_port: u16, datagram: &[u8]) -> std::io::Result<()> {
            self.socket.send_to(datagram, ("127.0.0.1", manager_port)).await.map(|_| ())
        }

        pub async fn send_to(&self, manager: std::net::SocketAddr, datagram: &[u8]) -> std::io::Result<()> {
            self.socket.send_to(datagram, manager).await.map(|_| ())
        }

        /// The next datagram that comes back within `ms`, if any.
        pub async fn receive(&self, ms: u64) -> Option<Vec<u8>> {
            let mut buf = vec![0u8; 65_535];
            match tokio::time::timeout(std::time::Duration::from_millis(ms), self.socket.recv_from(&mut buf)).await {
                Ok(Ok((n, _))) => Some(buf[..n].to_vec()),
                _ => None,
            }
        }

        pub fn local_port(&self) -> u16 {
            self.socket.local_addr().map(|a| a.port()).unwrap_or(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifications_are_encoded_and_decoded() {
        let t =
            notify::v2c_trap("c", 7, &[("1.3.6.1.4.1.54321.1.0", SimValue::Integer(-3))], "1.3.6.1.4.1.54321.0.1", 99);
        let d = notify::decode(&t).unwrap();
        assert_eq!((d.version, d.pdu, d.request_id, d.bindings.len()), (1, 0xa7, 7, 3));
        let i = notify::v2c_inform("c", 8, &[], "1.3.6.1.4.1.54321.0.1", 99);
        assert_eq!(notify::decode(&i).unwrap().pdu, 0xa6);
        // the v1 form decodes as a trap PDU whose first field is not a request id: only the framing is checked
        let v1 = notify::v1_trap("c", "1.3.6.1.4.1.54321", [192, 0, 2, 7], 6, 17, 5, &[]);
        assert_eq!(v1[0], 0x30);
        assert!(notify::decode(&v1).is_none());
    }

    #[test]
    fn ber_round_trips() {
        for v in [0i64, 1, 127, 128, -1, -128, -129, 255, 256, 65_535, i64::MAX, i64::MIN] {
            let enc = tlv(T_INTEGER, &signed(v));
            assert_eq!(Reader(&enc).integer(), Some(v), "{v}");
        }
        assert_eq!(unsigned(0), [0]);
        assert_eq!(unsigned(128), [0, 128]);
        assert_eq!(unsigned(u64::MAX).len(), 9);
        for oid in ["1.3.6.1.2.1.1.1.0", "1.3.6.1.4.1.8072.3.2.10", "2.100.3", "1.3.6.1.4.1.4294967295.1"] {
            let o = oid_of(oid);
            assert_eq!(decode_oid(&oid_bytes(&o)), Some(o), "{oid}");
        }
        let mut long = Vec::new();
        length(&mut long, 300);
        assert_eq!(long, [0x82, 0x01, 0x2c]);
    }

    /// What `snmpget -d -v2c -c opencapRO` sent and net-snmp's `snmpd` answered, byte for byte: sysUpTime.0 and an
    /// object the agent does not have.
    #[test]
    fn a_request_captured_from_net_snmp_parses_and_its_answer_is_reproduced_exactly() {
        let request = hex("303a02010104096f70656e636170524fa02a02046637b10d020100020100301c300c06082b060102010103000500300c06082b060102010163000500");
        let r = parse(&request).expect("parse");
        assert_eq!((r.version, r.pdu, r.id, r.community.as_slice()), (1, PDU_GET, 0x6637b10d, &b"opencapRO"[..]));
        assert_eq!(r.oids, [oid_of("1.3.6.1.2.1.1.3.0"), oid_of("1.3.6.1.2.1.1.99.0")]);
        let binds = [
            (oid_of("1.3.6.1.2.1.1.3.0"), Cell::Value(SimValue::TimeTicks(206))),
            (oid_of("1.3.6.1.2.1.1.99.0"), Cell::NoSuchObject),
        ];
        let ours = response(&r, 0, 0, &binds);
        let theirs = hex("303c02010104096f70656e636170524fa22c02046637b10d020100020100301e300e06082b060102010103004302 00ce300c06082b060102010163008000".replace(' ', "").as_str());
        assert_eq!(ours, theirs, "the encoder and snmpd disagree");
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
}
