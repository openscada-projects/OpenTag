//! A small ControlLogix over EtherNet/IP: enough CIP for the opentag Logix driver to connect, upload the tag list, read
//! (single and in a Multiple Service Packet) and write scalar atomic tags. `ab_server` (libplctag's simulator) cannot serve
//! this driver: it has no List Identity, no tag-list service, and it refuses a RegisterSession with a non-zero sender
//! context, which the driver sends. Faults can be injected on writes. Loopback only.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::enip::{list_identity_body, EnipOptions};
use crate::lock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Atomic {
    Bool,
    Int,
    Dint,
    Real,
    Sint,
    Usint,
    Lint,
}

impl Atomic {
    fn code(self) -> u8 {
        match self {
            Atomic::Bool => 0xC1,
            Atomic::Int => 0xC3,
            Atomic::Dint => 0xC4,
            Atomic::Real => 0xCA,
            Atomic::Sint => 0xC2,
            Atomic::Usint => 0xC6,
            Atomic::Lint => 0xC5,
        }
    }
    fn size(self) -> usize {
        match self {
            Atomic::Bool | Atomic::Sint | Atomic::Usint => 1,
            Atomic::Int => 2,
            Atomic::Dint | Atomic::Real => 4,
            Atomic::Lint => 8,
        }
    }
}

/// The most data bytes one read reply carries. A longer value is answered in parts with general status 0x06, as a
/// controller does when a value does not fit its connection; the rest is asked for with Read Tag Fragmented.
pub const REPLY_DATA_MAX: usize = 1000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LogixBehaviour {
    #[default]
    Normal,
    /// A write is answered with this CIP general status (the value is not stored).
    RejectWrites(u8),
    /// A write is stored and never answered.
    SwallowWriteReplies,
    /// A write is stored and the connection is closed without a reply.
    DropOnWrite,
    /// A write is neither stored nor answered.
    DiscardWrites,
}

struct Tag {
    instance: u32,
    kind: Atomic,
    /// Elements of an array (all dimensions); 0 = a scalar.
    elements: u32,
    /// The size of each dimension of an array, the first dimension varying slowest (up to three; empty for a scalar).
    dims: Vec<u32>,
    bytes: Vec<u8>,
}

impl Tag {
    /// The linear element an element path of `indexes` names: `None` when the path has not one index per dimension or an
    /// index is outside its dimension. The LAST index varies fastest, the order in which a Logix controller keeps a
    /// multi-dimensional array in memory (D-509: one-dimensional here; for two and three dimensions the order is the
    /// controller's by CIP, libplctag's `ab_server` computes `i0 * d1 + i1`, and no independent server serves one).
    fn linear(&self, indexes: &[usize]) -> Option<usize> {
        if indexes.len() != self.dims.len() {
            return None;
        }
        let mut at = 0usize;
        for (i, d) in indexes.iter().zip(&self.dims) {
            if *i >= *d as usize {
                return None;
            }
            at = at * *d as usize + i;
        }
        Some(at)
    }

    /// The type word of the symbol upload: the CIP type code, and bits 13 and 14 the number of dimensions.
    fn type_word(&self) -> u16 {
        u16::from(self.kind.code()) | ((self.dims.len() as u16) << 13)
    }
}

#[derive(Default)]
struct State {
    tags: BTreeMap<String, Tag>,
    behaviour: LogixBehaviour,
}

pub struct LogixSim {
    addr: SocketAddr,
    state: Arc<Mutex<State>>,
    task: JoinHandle<()>,
}

impl LogixSim {
    pub async fn start(tags: &[(&str, Atomic)]) -> std::io::Result<Self> {
        Self::start_full(tags, &[]).await
    }

    /// `tags` are scalars; a name `Program:Main.Count` lives in the program scope `Program:Main`. `arrays` are
    /// one-dimensional (`name`, type, elements); an element reads as `Name[i]`, and a read of `Name` or `Name[i]` with
    /// an element count gives that many elements from there.
    pub async fn start_full(tags: &[(&str, Atomic)], arrays: &[(&str, Atomic, u32)]) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let mut st = State::default();
        for (i, (name, kind)) in tags.iter().enumerate() {
            st.tags.insert(
                (*name).to_string(),
                Tag { instance: i as u32 + 1, kind: *kind, elements: 0, dims: Vec::new(), bytes: vec![0; kind.size()] },
            );
        }
        for (i, (name, kind, n)) in arrays.iter().enumerate() {
            st.tags.insert(
                (*name).to_string(),
                Tag {
                    instance: (tags.len() + i) as u32 + 1,
                    kind: *kind,
                    elements: *n,
                    dims: vec![*n],
                    bytes: vec![0; kind.size() * *n as usize],
                },
            );
        }
        let state = Arc::new(Mutex::new(st));
        let shared = state.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else { break };
                let shared = shared.clone();
                tokio::spawn(serve(sock, shared));
            }
        });
        Ok(Self { addr, state, task })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Add an array of up to three dimensions (`dims`, the first varying slowest), zeroed: `Grid[r,c]` is element
    /// `r * dims[1] + c` of the bytes `set_elements` stores, and a read of `Grid` with a count gives that many elements in
    /// that order. The symbol upload reports the dimensions as a controller does.
    pub fn add_grid(&self, name: &str, kind: Atomic, dims: &[u32]) {
        assert!((1..=3).contains(&dims.len()) && dims.iter().all(|d| *d > 0), "one to three dimensions, none empty");
        let elements: u32 = dims.iter().product();
        self.with(|s| {
            let instance = s.tags.values().map(|t| t.instance).max().unwrap_or(0) + 1;
            s.tags.insert(
                name.to_string(),
                Tag { instance, kind, elements, dims: dims.to_vec(), bytes: vec![0; kind.size() * elements as usize] },
            );
        });
    }

    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut lock(&self.state))
    }

    pub fn set_behaviour(&self, b: LogixBehaviour) {
        self.with(|s| s.behaviour = b);
    }

    fn set_bytes(&self, name: &str, bytes: Vec<u8>) {
        self.with(|s| {
            if let Some(t) = s.tags.get_mut(name) {
                t.bytes = bytes;
            }
        });
    }
    fn bytes(&self, name: &str) -> Vec<u8> {
        self.with(|s| s.tags.get(name).map(|t| t.bytes.clone()).unwrap_or_default())
    }

    pub fn set_dint(&self, name: &str, v: i32) {
        self.set_bytes(name, v.to_le_bytes().to_vec());
    }
    pub fn dint(&self, name: &str) -> i32 {
        self.bytes(name).try_into().map(i32::from_le_bytes).unwrap_or(0)
    }
    pub fn set_int(&self, name: &str, v: i16) {
        self.set_bytes(name, v.to_le_bytes().to_vec());
    }
    pub fn int(&self, name: &str) -> i16 {
        self.bytes(name).try_into().map(i16::from_le_bytes).unwrap_or(0)
    }
    pub fn set_real(&self, name: &str, v: f32) {
        self.set_bytes(name, v.to_le_bytes().to_vec());
    }
    pub fn real(&self, name: &str) -> f32 {
        self.bytes(name).try_into().map(f32::from_le_bytes).unwrap_or(0.0)
    }
    /// The one byte of a SINT or USINT.
    pub fn set_byte(&self, name: &str, v: u8) {
        self.set_bytes(name, vec![v]);
    }
    pub fn set_lint(&self, name: &str, v: i64) {
        self.set_bytes(name, v.to_le_bytes().to_vec());
    }
    /// The elements of an array, as their little-endian bytes one after another (the array keeps its size: missing
    /// elements are zero, extra ones are dropped).
    pub fn set_elements(&self, name: &str, bytes: &[u8]) {
        self.with(|s| {
            if let Some(t) = s.tags.get_mut(name) {
                let size = t.bytes.len();
                t.bytes = bytes.iter().copied().chain(std::iter::repeat(0)).take(size).collect();
            }
        });
    }
    pub fn set_bool(&self, name: &str, v: bool) {
        self.set_bytes(name, vec![if v { 0xFF } else { 0 }]);
    }
    pub fn bool(&self, name: &str) -> bool {
        self.bytes(name).first().is_some_and(|b| *b != 0)
    }
}

impl Drop for LogixSim {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The answer to List Identity: a ControlLogix 1756-L83E, revision 32.11, on the port that a device has.
fn identity() -> Vec<u8> {
    let who = EnipOptions {
        vendor_id: 1,
        device_type: 0x0E, // programmable logic controller
        product_code: 0x0089,
        revision: (32, 11),
        status: 0x1060, // keyswitch RUN (bits 12-13 = 1), a connection in run mode
        serial: 0x00A1_B2C3,
        product_name: "1756-L83E/B".into(),
    };
    list_identity_body(&who, SocketAddrV4::new(Ipv4Addr::LOCALHOST, 44818))
}

/// What to do after a request: send these bytes, send nothing, or close the connection.
enum Action {
    Reply(Vec<u8>),
    Silent,
    Close,
}

async fn serve(mut sock: tokio::net::TcpStream, st: Arc<Mutex<State>>) {
    let mut ot_id: u32 = 0;
    loop {
        let mut head = [0u8; 24];
        if sock.read_exact(&mut head).await.is_err() {
            return;
        }
        let command = u16::from_le_bytes([head[0], head[1]]);
        let len = usize::from(u16::from_le_bytes([head[2], head[3]]));
        let mut body = vec![0u8; len];
        if sock.read_exact(&mut body).await.is_err() {
            return;
        }
        let action = match command {
            0x0063 => Action::Reply(identity()),
            0x0065 => {
                let mut h = head;
                h[4..8].copy_from_slice(&0x1234_5678u32.to_le_bytes()); // the session handle
                let mut r = h[..24].to_vec();
                r[2..4].copy_from_slice(&4u16.to_le_bytes());
                r.extend([1, 0, 0, 0]);
                if sock.write_all(&r).await.is_err() {
                    return;
                }
                continue;
            }
            0x0066 => return,
            0x006F | 0x0070 => handle_cpf(command == 0x0070, &body, &st, &mut ot_id),
            _ => Action::Silent,
        };
        match action {
            Action::Silent => {}
            Action::Close => return,
            Action::Reply(payload) => {
                let mut r = head.to_vec();
                r[2..4].copy_from_slice(&(payload.len() as u16).to_le_bytes());
                r.extend(payload);
                if sock.write_all(&r).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// SendRRData (unconnected: Forward Open and Close) or SendUnitData (connected: the tag services).
fn handle_cpf(connected: bool, body: &[u8], st: &Arc<Mutex<State>>, ot_id: &mut u32) -> Action {
    // interface handle (4), timeout (2), item count (2), items
    let mut at = 8;
    let mut data: Option<&[u8]> = None;
    while at + 4 <= body.len() {
        let kind = u16::from_le_bytes([body[at], body[at + 1]]);
        let n = usize::from(u16::from_le_bytes([body[at + 2], body[at + 3]]));
        let item = body.get(at + 4..at + 4 + n).unwrap_or(&[]);
        if kind == 0x00B1 || kind == 0x00B2 {
            data = Some(item);
        }
        at += 4 + n;
    }
    let Some(data) = data else { return Action::Silent };
    let (seq, cip) = if connected && data.len() >= 2 { (Some([data[0], data[1]]), &data[2..]) } else { (None, data) };
    let reply = if connected {
        let mut s = lock(st);
        match cip_request(&mut s, cip) {
            Some(r) => r,
            None => return if s.behaviour == LogixBehaviour::DropOnWrite { Action::Close } else { Action::Silent },
        }
    } else {
        connection_manager(cip, ot_id)
    };
    let mut out = vec![0, 0, 0, 0, 0, 0, 2, 0];
    if let Some(seq) = seq {
        let mut item = seq.to_vec();
        item.extend(&reply);
        out.extend([0xA1, 0, 4, 0, 0x11, 0x22, 0x33, 0x44]);
        out.extend([0xB1, 0]);
        out.extend((item.len() as u16).to_le_bytes());
        out.extend(item);
    } else {
        out.extend([0, 0, 0, 0]);
        out.extend([0xB2, 0]);
        out.extend((reply.len() as u16).to_le_bytes());
        out.extend(reply);
    }
    Action::Reply(out)
}

fn status_reply(service: u8, status: u8) -> Vec<u8> {
    vec![service | 0x80, 0, status, 0]
}

/// Forward Open (standard and large), Forward Close.
fn connection_manager(req: &[u8], ot_id: &mut u32) -> Vec<u8> {
    let service = req.first().copied().unwrap_or(0);
    let path_len = req.get(1).map_or(0, |w| usize::from(*w) * 2);
    let d = req.get(2 + path_len..).unwrap_or(&[]);
    match service {
        0x54 | 0x5B if d.len() >= 20 => {
            *ot_id = 0x0BAD_F00D;
            let mut r = status_reply(service, 0);
            r.extend(ot_id.to_le_bytes());
            r.extend(&d[2 + 4..2 + 8]); // the originator's T->O connection id
            r.extend(&d[10..12]); // connection serial
            r.extend(&d[12..14]); // vendor
            r.extend(&d[14..18]); // originator serial
            r.extend(2_000_000u32.to_le_bytes());
            r.extend(2_000_000u32.to_le_bytes());
            r.extend([0, 0]);
            r
        }
        0x4E if d.len() >= 10 => {
            let mut r = status_reply(service, 0);
            r.extend(&d[2..4]);
            r.extend(&d[4..6]);
            r.extend(&d[6..10]);
            r.extend([0, 0]);
            r
        }
        _ => status_reply(service, 0x08),
    }
}

/// The symbolic name of a request path (`0x91 len name [pad]` segments joined by dots, `Program:Main.Count`), the
/// index of the array element it names (a `0x28 index` member segment after the names) and the bytes after the path.
fn symbolic(req: &[u8]) -> Option<(String, Vec<usize>, &[u8])> {
    let path_len = usize::from(*req.get(1)?) * 2;
    let path = req.get(2..2 + path_len)?;
    let rest = req.get(2 + path_len..)?;
    let (mut names, mut at) = (Vec::new(), 0);
    while path.get(at) == Some(&0x91) {
        let n = usize::from(*path.get(at + 1)?);
        names.push(String::from_utf8_lossy(path.get(at + 2..at + 2 + n)?).to_string());
        at += 2 + n + n % 2;
    }
    if names.is_empty() {
        return None;
    }
    // one member segment per dimension: 0x28 index, 0x29 pad lo hi, 0x2A pad four bytes
    let mut element = Vec::new();
    loop {
        match path.get(at..) {
            Some([0x28, i, ..]) => {
                element.push(usize::from(*i));
                at += 2;
            }
            Some([0x29, _, lo, hi, ..]) => {
                element.push(usize::from(u16::from_le_bytes([*lo, *hi])));
                at += 4;
            }
            Some([0x2A, _, a, b, c, d, ..]) => {
                element.push(u32::from_le_bytes([*a, *b, *c, *d]) as usize);
                at += 6;
            }
            _ => break,
        }
    }
    Some((names.join("."), element, rest))
}

/// One connected CIP request; `None` means "send nothing" (or close, for the drop fault).
fn cip_request(s: &mut State, req: &[u8]) -> Option<Vec<u8>> {
    let service = *req.first()?;
    match service {
        // Get Attributes All on the Program Name object: not there
        0x01 => Some(status_reply(service, 0x05)),
        // Get Instance Attribute List on the Symbol class: every symbol of the scope (the path starts with the program's
        // symbol segment, or not) from the instance asked for
        0x55 => {
            let path_len = usize::from(*req.get(1)?) * 2;
            let path = req.get(2..2 + path_len)?;
            let (mut scope, mut at) = (None, 0);
            if path.first() == Some(&0x91) {
                let n = usize::from(*path.get(1)?);
                scope = Some(String::from_utf8_lossy(path.get(2..2 + n)?).to_string());
                at = 2 + n + n % 2;
            }
            let from = match path.get(at + 2..)? {
                [0x24, i, ..] => u32::from(*i),
                [0x25, _, lo, hi, ..] => u32::from(u16::from_le_bytes([*lo, *hi])),
                _ => 0,
            };
            let mut out = status_reply(service, 0);
            let mut entry = |instance: u32, name: &str, type_word: u16, dims: &[u32]| {
                out.extend(instance.to_le_bytes());
                out.extend((name.len() as u16).to_le_bytes());
                out.extend(name.as_bytes());
                out.extend(type_word.to_le_bytes());
                out.extend([0; 12]); // symbol address, object address, software control
                for i in 0..3 {
                    out.extend(dims.get(i).copied().unwrap_or(0).to_le_bytes());
                }
                out.push(0); // External Access: read/write
            };
            match &scope {
                None => {
                    let mut programs: Vec<&str> =
                        s.tags.keys().filter_map(|n| n.strip_prefix("Program:")?.split('.').next()).collect();
                    programs.dedup();
                    for (i, p) in programs.iter().enumerate() {
                        let instance = 1000 + i as u32;
                        if instance >= from {
                            entry(instance, &format!("Program:{p}"), 0x0068, &[]);
                        }
                    }
                    for (name, t) in s.tags.iter().filter(|(n, t)| !n.starts_with("Program:") && t.instance >= from) {
                        entry(t.instance, name, t.type_word(), &t.dims);
                    }
                }
                Some(scope) => {
                    let prefix = format!("{scope}.");
                    for (name, t) in s.tags.iter().filter(|(n, t)| n.starts_with(&prefix) && t.instance >= from) {
                        entry(t.instance, &name[prefix.len()..], t.type_word(), &t.dims);
                    }
                }
            }
            Some(out)
        }
        0x4C | 0x52 => Some(read_tag(s, req)),
        0x0A => {
            let path_len = usize::from(*req.get(1)?) * 2;
            let data = req.get(2 + path_len..)?;
            let n = usize::from(u16::from_le_bytes([*data.first()?, *data.get(1)?]));
            let offsets: Vec<usize> = (0..n)
                .filter_map(|i| data.get(2 + 2 * i..4 + 2 * i).map(|b| usize::from(u16::from_le_bytes([b[0], b[1]]))))
                .collect();
            let replies: Vec<Vec<u8>> = offsets
                .iter()
                .enumerate()
                .map(|(i, start)| {
                    let end = offsets.get(i + 1).copied().unwrap_or(data.len());
                    read_tag(s, data.get(*start..end).unwrap_or(&[]))
                })
                .collect();
            let mut out = status_reply(service, 0);
            out.extend((n as u16).to_le_bytes());
            let mut offset = 2 + 2 * n;
            for r in &replies {
                out.extend((offset as u16).to_le_bytes());
                offset += r.len();
            }
            for r in &replies {
                out.extend(r);
            }
            Some(out)
        }
        0x4D => write_tag(s, req),
        _ => Some(status_reply(service, 0x08)),
    }
}

/// Read Tag (0x4C) and Read Tag Fragmented (0x52): the element count of the request from the element in the path
/// (the first without one), from the byte offset of a fragmented read, at most [`REPLY_DATA_MAX`] bytes a reply.
fn read_tag(s: &State, req: &[u8]) -> Vec<u8> {
    let service = match req.first() {
        Some(0x52) => 0x52,
        _ => 0x4C,
    };
    let Some((name, element, rest)) = symbolic(req) else { return status_reply(service, 0x04) };
    let Some(t) = s.tags.get(&name) else { return status_reply(service, 0x05) };
    let count = rest.get(..2).map_or(1, |b| usize::from(u16::from_le_bytes([b[0], b[1]])));
    let offset = match (service, rest.get(2..6)) {
        (0x52, Some(b)) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize,
        _ => 0,
    };
    let size = t.kind.size();
    let (start, held) = match (t.elements, element.is_empty()) {
        (0, _) => (0, 1),
        (n, true) => (0, n as usize),
        (n, false) => match t.linear(&element) {
            Some(i) => (i, n as usize),
            None => return status_reply(service, 0x05),
        },
    };
    // more elements than there are from the start: general status 0xFF, extended 0x2105, as a controller says it
    if count == 0 || start + count > held {
        return vec![service | 0x80, 0, 0xFF, 1, 0x05, 0x21];
    }
    let Some(data) = t.bytes[start * size..(start + count) * size].get(offset..) else {
        return vec![service | 0x80, 0, 0xFF, 1, 0x05, 0x21];
    };
    let part = &data[..data.len().min(REPLY_DATA_MAX)];
    let mut r = status_reply(service, if part.len() < data.len() { 0x06 } else { 0 });
    r.extend([t.kind.code(), 0]);
    r.extend(part);
    r
}

fn write_tag(s: &mut State, req: &[u8]) -> Option<Vec<u8>> {
    let (name, _element, rest) = symbolic(req)?;
    let reject = |status: u8| Some(status_reply(0x4D, status));
    let Some(t) = s.tags.get(&name).filter(|t| t.elements == 0) else { return reject(0x05) };
    if rest.len() < 4 || rest[0] != t.kind.code() {
        return reject(0xFF); // a type mismatch: general status 0xFF, extended 0x2107 in a real controller
    }
    let count = u16::from_le_bytes([rest[2], rest[3]]);
    let value = &rest[4..];
    if count != 1 || value.len() != t.kind.size() {
        return reject(0x13);
    }
    match s.behaviour {
        LogixBehaviour::RejectWrites(status) => return reject(status),
        LogixBehaviour::DiscardWrites => return None,
        LogixBehaviour::Normal | LogixBehaviour::SwallowWriteReplies | LogixBehaviour::DropOnWrite => {}
    }
    if let Some(t) = s.tags.get_mut(&name) {
        t.bytes = value.to_vec();
    }
    match s.behaviour {
        LogixBehaviour::SwallowWriteReplies | LogixBehaviour::DropOnWrite => None,
        _ => Some(status_reply(0x4D, 0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_to_list_identity_has_each_field_in_its_place_and_byte_order() {
        #[rustfmt::skip]
        let want = [
            1, 0,                                                     // one item
            0x0C, 0, 45, 0,                                           // an identity of 45 bytes
            1, 0,                                                     // version of the protocol
            0, 2, 0xAF, 0x12, 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0,   // AF_INET, port 44818, 127.0.0.1
            1, 0, 0x0E, 0, 0x89, 0,                                   // vendor, device type, product code
            32, 11, 0x60, 0x10, 0xC3, 0xB2, 0xA1, 0,                  // revision, status, serial number
            11, b'1', b'7', b'5', b'6', b'-', b'L', b'8', b'3', b'E', b'/', b'B',
            3,                                                        // state
        ];
        assert_eq!(identity(), want);
    }
}
