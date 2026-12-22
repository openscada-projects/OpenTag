//! A small ADS device (a TwinCAT PLC's ADS server over TCP on loopback) for tests: memory in index groups that answers
//! Read, a symbol table and a data type table that it uploads (index groups 0xF00F, 0xF00B, 0xF00E), the symbol version
//! (0xF008), ReadDeviceInfo and ReadState, and faults (requests never answered, delays, refused services, router
//! errors, a connection that is closed). It has **its own AMS codec and table encoders**, written from Beckhoff's
//! documentation and not shared with the driver, so the two can disagree; `drivers/ads/tests/oracle.rs` also runs the
//! independent `ads` crate against it.
//!
//! The device cannot be changed from the network: Write, ReadWrite and WriteControl are counted and refused with
//! `service not supported` (0x701). The counters and `commands()` (every command id received, with how many) say what a
//! client sent.
//!
//! **Notifications (D-497).** AddDeviceNotification (6) and DeleteDeviceNotification (7) are served like a TwinCAT does:
//! a notification belongs to a connection, the current value is sent right after it is added (`set_initial_notification`),
//! and every change of the notified bytes (by `set_memory` and its relatives, as the PLC's program would change them)
//! is sent at once as a DeviceNotification (8) frame that can hold several stamps and several samples
//! (`change_batch`). It can refuse a place (`refuse_notification_at`), run out of handles (`set_max_notifications`),
//! forget every handle while the connection stays (`forget_notifications`, a restarted runtime), have no notifications
//! at all (`refuse_notifications`), and send frames of the test's own making (`send_notification`, `send_raw`).

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Index groups the device knows.
pub const GROUP_MEMORY: u32 = 0x4020;
pub const GROUP_DATA: u32 = 0x4040;
pub const GROUP_SYMBOL_VERSION: u32 = 0xF008;
pub const GROUP_SYMBOL_UPLOAD: u32 = 0xF00B;
pub const GROUP_DATATYPE_UPLOAD: u32 = 0xF00E;
pub const GROUP_SYMBOL_UPLOAD_INFO2: u32 = 0xF00F;

/// ADS data types.
pub const ADST_INT16: u32 = 2;
pub const ADST_INT32: u32 = 3;
pub const ADST_REAL32: u32 = 4;
pub const ADST_REAL64: u32 = 5;
pub const ADST_UINT8: u32 = 17;
pub const ADST_UINT16: u32 = 18;
pub const ADST_UINT32: u32 = 19;
pub const ADST_INT64: u32 = 20;
pub const ADST_UINT64: u32 = 21;
pub const ADST_STRING: u32 = 30;
pub const ADST_BIT: u32 = 33;
pub const ADST_BIGTYPE: u32 = 65;

#[derive(Debug, Clone)]
pub struct AdsOptions {
    /// The device's AMS NetId; a request for another NetId is answered with the router error "target machine not found".
    pub net_id: [u8; 6],
    /// The service's AMS port; a request for another one is answered "target port not found".
    pub port: u16,
    pub device_name: String,
    pub version: (u8, u8, u16),
    /// ADS state (5 = Run).
    pub ads_state: u16,
}

impl Default for AdsOptions {
    fn default() -> Self {
        Self {
            net_id: [127, 0, 0, 1, 1, 1],
            port: 851,
            device_name: "Plc30 App".into(),
            version: (3, 1, 4024),
            ads_state: 5,
        }
    }
}

/// A variable of the symbol table.
#[derive(Debug, Clone)]
pub struct SimSymbol {
    pub name: String,
    pub type_name: String,
    pub group: u32,
    pub offset: u32,
    pub size: u32,
    pub base: u32,
    pub flags: u16,
    pub comment: String,
}

impl SimSymbol {
    pub fn new(name: &str, type_name: &str, group: u32, offset: u32, size: u32, base: u32) -> Self {
        Self {
            name: name.into(),
            type_name: type_name.into(),
            group,
            offset,
            size,
            base,
            flags: 0,
            comment: String::new(),
        }
    }

    pub fn comment(mut self, c: &str) -> Self {
        self.comment = c.into();
        self
    }
}

/// A member of a structure type.
#[derive(Debug, Clone)]
pub struct SimField {
    pub name: String,
    /// The member's type; for an array member its element type.
    pub type_name: String,
    pub offset: u32,
    pub size: u32,
    pub base: u32,
    pub dims: Vec<(i32, u32)>,
}

impl SimField {
    pub fn new(name: &str, type_name: &str, offset: u32, size: u32, base: u32) -> Self {
        Self { name: name.into(), type_name: type_name.into(), offset, size, base, dims: Vec::new() }
    }

    pub fn array(mut self, lower: i32, count: u32) -> Self {
        self.dims.push((lower, count));
        self
    }
}

/// An entry of the data type table: a structure, or an array type.
#[derive(Debug, Clone)]
pub struct SimType {
    pub name: String,
    /// For an array type its element type.
    pub type_name: String,
    pub size: u32,
    pub base: u32,
    pub dims: Vec<(i32, u32)>,
    pub fields: Vec<SimField>,
}

impl SimType {
    pub fn structure(name: &str, size: u32, fields: Vec<SimField>) -> Self {
        Self { name: name.into(), type_name: String::new(), size, base: ADST_BIGTYPE, dims: Vec::new(), fields }
    }

    pub fn array(name: &str, element: &str, size: u32, dims: &[(i32, u32)]) -> Self {
        Self {
            name: name.into(),
            type_name: element.into(),
            size,
            base: ADST_BIGTYPE,
            dims: dims.to_vec(),
            fields: Vec::new(),
        }
    }
}

/// How many requests of each kind the device has seen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    pub device_info: u64,
    pub read: u64,
    pub read_state: u64,
    /// AddDeviceNotification (command 6).
    pub add_notification: u64,
    /// DeleteDeviceNotification (command 7).
    pub delete_notification: u64,
    /// Write: the driver never sends one; the device refuses it.
    pub write: u64,
    pub write_control: u64,
    pub read_write: u64,
    /// Any other command id.
    pub other: u64,
    /// Requests for another AMS NetId or port, answered with a router error.
    pub misrouted: u64,
}

impl Counters {
    /// Everything but the three reads (so also the notification commands).
    pub fn not_reads(&self) -> u64 {
        self.forbidden() + self.add_notification + self.delete_notification
    }

    /// Commands that can change a PLC or its state, or that ADS has no use for here: Write, WriteControl, ReadWrite and
    /// anything not named. AddDeviceNotification and DeleteDeviceNotification are not in it (D-497).
    pub fn forbidden(&self) -> u64 {
        self.write + self.write_control + self.read_write + self.other
    }
}

/// One request as it arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logged {
    pub command: u16,
    /// For Read and AddDeviceNotification: index group, offset and length. 0 for the others.
    pub group: u32,
    pub offset: u32,
    pub length: u32,
    pub source_port: u16,
}

/// A notification a client made: its place, and the bytes last sent (or the bytes at the time it was made).
#[derive(Debug, Clone)]
struct Notif {
    group: u32,
    offset: u32,
    length: u32,
    last: Vec<u8>,
}

/// An open connection and its notifications. Notifications belong to a connection, as they do to an ADS port.
struct Client {
    id: u64,
    tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    notifs: BTreeMap<u32, Notif>,
    /// The AMS address the client's requests came from: where notifications go.
    source: ([u8; 6], u16),
}

struct State {
    memory: HashMap<u32, Vec<u8>>,
    symbols: Vec<SimSymbol>,
    types: Vec<SimType>,
    sym_version: u8,
    drop_next: usize,
    errors: BTreeMap<(u32, u32), u32>,
    refuse_upload: bool,
    ams_error: Option<u32>,
    ads_state: u16,
    counters: Counters,
    /// Every command id received, with how many.
    by_command: BTreeMap<u16, u64>,
    log: Vec<Logged>,
    clients: Vec<Client>,
    next_client: u64,
    next_handle: u32,
    next_invoke: u32,
    /// Answer AddDeviceNotification with "service not supported" (a device without notifications).
    refuse_notifications: bool,
    /// Answer AddDeviceNotification for this place with this ADS error.
    notification_errors: BTreeMap<(u32, u32), u32>,
    /// At most this many notifications per connection; the next is refused with "no more notification handles".
    max_notifications: Option<usize>,
    /// Send the current value right after a notification is added, as TwinCAT does.
    initial_notification: bool,
    /// DeviceNotification frames sent.
    frames_sent: u64,
}

impl State {
    fn new(opts: &AdsOptions) -> Self {
        Self {
            memory: HashMap::new(),
            symbols: Vec::new(),
            types: Vec::new(),
            sym_version: 0,
            drop_next: 0,
            errors: BTreeMap::new(),
            refuse_upload: false,
            ams_error: None,
            ads_state: opts.ads_state,
            counters: Counters::default(),
            by_command: BTreeMap::new(),
            log: Vec::new(),
            clients: Vec::new(),
            next_client: 1,
            next_handle: 0x100,
            next_invoke: 1,
            refuse_notifications: false,
            notification_errors: BTreeMap::new(),
            max_notifications: None,
            initial_notification: true,
            frames_sent: 0,
        }
    }
}

pub struct AdsSim {
    state: Arc<Mutex<State>>,
    opts: AdsOptions,
    port: u16,
    delay_ms: Arc<AtomicU64>,
    /// Bumped to close every open connection.
    epoch: tokio::sync::watch::Sender<u64>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for AdsSim {
    fn drop(&mut self) {
        self.task.abort();
    }
}

// --------------------------------------------------------------------------------------------------------- encoders

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn symbol_entry(s: &SimSymbol) -> Vec<u8> {
    let len = 30 + s.name.len() + 1 + s.type_name.len() + 1 + s.comment.len() + 1;
    let mut e = Vec::with_capacity(len);
    for v in [len as u32, s.group, s.offset, s.size, s.base] {
        put_u32(&mut e, v);
    }
    put_u16(&mut e, s.flags);
    put_u16(&mut e, 0);
    for l in [s.name.len(), s.type_name.len(), s.comment.len()] {
        put_u16(&mut e, l as u16);
    }
    for text in [&s.name, &s.type_name, &s.comment] {
        e.extend_from_slice(text.as_bytes());
        e.push(0);
    }
    e
}

fn type_entry(
    name: &str,
    type_name: &str,
    size: u32,
    offset: u32,
    base: u32,
    dims: &[(i32, u32)],
    subs: &[Vec<u8>],
) -> Vec<u8> {
    let mut body = Vec::new();
    for l in [name.len(), type_name.len(), 0, dims.len(), subs.len()] {
        put_u16(&mut body, l as u16);
    }
    for text in [name, type_name, ""] {
        body.extend_from_slice(text.as_bytes());
        body.push(0);
    }
    for (lower, count) in dims {
        body.extend_from_slice(&lower.to_le_bytes());
        put_u32(&mut body, *count);
    }
    for s in subs {
        body.extend_from_slice(s);
    }
    let mut e = Vec::new();
    put_u32(&mut e, (4 + 4 * 7 + body.len()) as u32);
    for v in [1u32, 0, 0, size, offset, base, 0] {
        put_u32(&mut e, v);
    }
    e.extend_from_slice(&body);
    e
}

fn symbol_table(state: &State) -> Vec<u8> {
    state.symbols.iter().flat_map(symbol_entry).collect()
}

fn type_table(state: &State) -> Vec<u8> {
    let mut out = Vec::new();
    for t in &state.types {
        let subs: Vec<Vec<u8>> = t
            .fields
            .iter()
            .map(|f| type_entry(&f.name, &f.type_name, f.size, f.offset, f.base, &f.dims, &[]))
            .collect();
        out.extend(type_entry(&t.name, &t.type_name, t.size, 0, t.base, &t.dims, &subs));
    }
    out
}

fn reply_frame(request: &[u8], error: u32, data: &[u8]) -> Vec<u8> {
    // request: AMS header at 6..38; swap target and source
    let mut f = Vec::with_capacity(38 + data.len());
    f.extend_from_slice(&[0, 0]);
    put_u32(&mut f, (32 + data.len()) as u32);
    f.extend_from_slice(&request[6 + 8..6 + 14]);
    f.extend_from_slice(&request[6 + 14..6 + 16]);
    f.extend_from_slice(&request[6..6 + 6]);
    f.extend_from_slice(&request[6 + 6..6 + 8]);
    f.extend_from_slice(&request[6 + 16..6 + 18]);
    put_u16(&mut f, 0x0005);
    put_u32(&mut f, data.len() as u32);
    put_u32(&mut f, error);
    f.extend_from_slice(&request[6 + 28..6 + 32]);
    f.extend_from_slice(data);
    f
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

// ---------------------------------------------------------------------------------------------------------- server

/// What the device does with one request: bytes to send, or nothing (a dropped request).
enum Action {
    Reply(Vec<u8>),
    Drop,
}

/// What a request makes the device do: the action, and frames that follow the reply (the first sample of a notification).
struct Outcome {
    action: Action,
    after: Vec<Vec<u8>>,
}

fn reply_only(action: Action) -> Outcome {
    Outcome { action, after: Vec::new() }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// One stamp of a DeviceNotification: its FILETIME and the samples (handle, bytes) under it.
pub type StampSpec = (u64, Vec<(u32, Vec<u8>)>);

/// A Windows FILETIME for a time in milliseconds since 1970.
pub fn filetime_of_unix_ms(ms: u64) -> u64 {
    ms * 10_000 + 116_444_736_000_000_000
}

/// A DeviceNotification frame (command 8) for the client at `to`: stamps (FILETIME), each with its samples.
fn notification_frame(opts: &AdsOptions, to: ([u8; 6], u16), invoke: u32, stamps: &[StampSpec]) -> Vec<u8> {
    let mut body = Vec::new();
    put_u32(&mut body, stamps.len() as u32);
    for (filetime, samples) in stamps {
        body.extend_from_slice(&filetime.to_le_bytes());
        put_u32(&mut body, samples.len() as u32);
        for (handle, bytes) in samples {
            put_u32(&mut body, *handle);
            put_u32(&mut body, bytes.len() as u32);
            body.extend_from_slice(bytes);
        }
    }
    let mut data = Vec::new();
    put_u32(&mut data, body.len() as u32);
    data.extend_from_slice(&body);
    let mut f = Vec::with_capacity(38 + data.len());
    f.extend_from_slice(&[0, 0]);
    put_u32(&mut f, (32 + data.len()) as u32);
    f.extend_from_slice(&to.0);
    put_u16(&mut f, to.1);
    f.extend_from_slice(&opts.net_id);
    put_u16(&mut f, opts.port);
    put_u16(&mut f, 8);
    put_u16(&mut f, 0x0004);
    put_u32(&mut f, data.len() as u32);
    put_u32(&mut f, 0);
    put_u32(&mut f, invoke);
    f.extend_from_slice(&data);
    f
}

/// The bytes of a notified place now, or `None` when the memory does not reach that far.
fn place_bytes(memory: &HashMap<u32, Vec<u8>>, group: u32, offset: u32, length: u32) -> Option<Vec<u8>> {
    let m = memory.get(&group)?;
    let start = offset as usize;
    let end = start.checked_add(length as usize)?;
    (end <= m.len()).then(|| m[start..end].to_vec())
}

/// Put the bytes into memory and send every client the notifications for what changed, one DeviceNotification frame for
/// each client with a stamp for each distinct time and a sample for each changed place, in the order of the changes.
fn apply_changes(state: &mut State, opts: &AdsOptions, changes: &[(u32, u32, Vec<u8>, u64)]) {
    let mut per_client: Vec<Vec<StampSpec>> = vec![Vec::new(); state.clients.len()];
    for (group, offset, bytes, ms) in changes {
        let m = state.memory.entry(*group).or_default();
        let end = *offset as usize + bytes.len();
        if m.len() < end {
            m.resize(end, 0);
        }
        m[*offset as usize..end].copy_from_slice(bytes);
        let filetime = filetime_of_unix_ms(*ms);
        for (ci, client) in state.clients.iter_mut().enumerate() {
            for (handle, n) in client.notifs.iter_mut() {
                if n.group != *group {
                    continue;
                }
                let Some(now) = place_bytes(&state.memory, n.group, n.offset, n.length) else { continue };
                if now == n.last {
                    continue;
                }
                n.last = now.clone();
                match per_client[ci].last_mut() {
                    Some((ft, samples)) if *ft == filetime => samples.push((*handle, now)),
                    _ => per_client[ci].push((filetime, vec![(*handle, now)])),
                }
            }
        }
    }
    for (ci, stamps) in per_client.iter().enumerate() {
        if stamps.is_empty() {
            continue;
        }
        let client = &state.clients[ci];
        let frame = notification_frame(opts, client.source, state.next_invoke, stamps);
        state.next_invoke = state.next_invoke.wrapping_add(1);
        state.frames_sent += 1;
        let _ = client.tx.send(frame);
    }
}

fn handle(state: &mut State, opts: &AdsOptions, client_id: u64, frame: &[u8]) -> Outcome {
    let target_net: [u8; 6] = frame[6..12].try_into().expect("6 bytes");
    let target_port = u16::from_le_bytes([frame[12], frame[13]]);
    let source_net: [u8; 6] = frame[14..20].try_into().expect("6 bytes");
    let source_port = u16::from_le_bytes([frame[20], frame[21]]);
    let command = u16::from_le_bytes([frame[22], frame[23]]);
    let data = &frame[38..];
    let mut logged = Logged { command, group: 0, offset: 0, length: 0, source_port };
    if (command == 2 && data.len() >= 12) || (command == 6 && data.len() >= 12) {
        logged.group = u32_at(data, 0);
        logged.offset = u32_at(data, 4);
        logged.length = u32_at(data, 8);
    }
    state.log.push(logged.clone());
    *state.by_command.entry(command).or_default() += 1;
    match command {
        1 => state.counters.device_info += 1,
        2 => state.counters.read += 1,
        4 => state.counters.read_state += 1,
        3 => state.counters.write += 1,
        5 => state.counters.write_control += 1,
        9 => state.counters.read_write += 1,
        6 => state.counters.add_notification += 1,
        7 => state.counters.delete_notification += 1,
        _ => state.counters.other += 1,
    }
    if let Some(c) = state.clients.iter_mut().find(|c| c.id == client_id) {
        c.source = (source_net, source_port);
    }
    if state.drop_next > 0 {
        state.drop_next -= 1;
        return reply_only(Action::Drop);
    }
    if let Some(code) = state.ams_error {
        return reply_only(Action::Reply(reply_frame(frame, code, &[])));
    }
    if target_net != opts.net_id {
        state.counters.misrouted += 1;
        return reply_only(Action::Reply(reply_frame(frame, 7, &[])));
    }
    if target_port != opts.port {
        state.counters.misrouted += 1;
        return reply_only(Action::Reply(reply_frame(frame, 6, &[])));
    }
    let result = |code: u32| {
        let mut d = Vec::new();
        put_u32(&mut d, code);
        reply_only(Action::Reply(reply_frame(frame, 0, &d)))
    };
    match command {
        1 => {
            let mut d = Vec::new();
            put_u32(&mut d, 0);
            d.push(opts.version.0);
            d.push(opts.version.1);
            put_u16(&mut d, opts.version.2);
            let mut name = opts.device_name.as_bytes().to_vec();
            name.resize(16, 0);
            d.extend_from_slice(&name[..16]);
            reply_only(Action::Reply(reply_frame(frame, 0, &d)))
        }
        4 => {
            let mut d = Vec::new();
            put_u32(&mut d, 0);
            put_u16(&mut d, state.ads_state);
            put_u16(&mut d, 0);
            reply_only(Action::Reply(reply_frame(frame, 0, &d)))
        }
        2 => {
            if data.len() < 12 {
                return result(0x705);
            }
            let (group, offset, length) = (logged.group, logged.offset, logged.length as usize);
            if let Some(code) = state.errors.get(&(group, offset)) {
                return result(*code);
            }
            let bytes: Option<Vec<u8>> = match group {
                GROUP_SYMBOL_UPLOAD_INFO2 | GROUP_SYMBOL_UPLOAD | GROUP_DATATYPE_UPLOAD | GROUP_SYMBOL_VERSION
                    if state.refuse_upload =>
                {
                    return result(0x702);
                }
                GROUP_SYMBOL_UPLOAD_INFO2 => {
                    let (syms, types) = (symbol_table(state), type_table(state));
                    let mut d = Vec::new();
                    for v in [
                        state.symbols.len() as u32,
                        syms.len() as u32,
                        state.types.len() as u32,
                        types.len() as u32,
                        0,
                        0,
                    ] {
                        put_u32(&mut d, v);
                    }
                    // the record is 24 bytes in Beckhoff's header; ads-rs reads 64 from real PLCs, which hold zeros after it
                    d.resize(64, 0);
                    Some(d)
                }
                GROUP_SYMBOL_UPLOAD => Some(symbol_table(state)),
                GROUP_DATATYPE_UPLOAD => Some(type_table(state)),
                GROUP_SYMBOL_VERSION => Some(vec![state.sym_version]),
                g => match state.memory.get(&g) {
                    None => return result(0x702),
                    Some(m) => {
                        let start = offset as usize;
                        match start.checked_add(length) {
                            Some(end) if end <= m.len() => Some(m[start..end].to_vec()),
                            _ => return result(0x703),
                        }
                    }
                },
            };
            let mut bytes = bytes.expect("set above");
            if matches!(
                group,
                GROUP_SYMBOL_UPLOAD_INFO2 | GROUP_SYMBOL_UPLOAD | GROUP_DATATYPE_UPLOAD | GROUP_SYMBOL_VERSION
            ) {
                if offset != 0 {
                    return result(0x703);
                }
                bytes.truncate(length);
            }
            let mut d = Vec::with_capacity(8 + bytes.len());
            put_u32(&mut d, 0);
            put_u32(&mut d, bytes.len() as u32);
            d.extend_from_slice(&bytes);
            reply_only(Action::Reply(reply_frame(frame, 0, &d)))
        }
        // AddDeviceNotification: group, offset, length, transmission mode, max delay, cycle time, 16 reserved bytes
        6 => {
            if state.refuse_notifications {
                return result(0x701);
            }
            if data.len() != 40 {
                return result(0x705);
            }
            let (group, offset, length) = (logged.group, logged.offset, logged.length);
            if let Some(code) = state.notification_errors.get(&(group, offset)) {
                return result(*code);
            }
            if !matches!(u32_at(data, 12), 1..=6 | 10) {
                return result(0x713);
            }
            let Some(now) = place_bytes(&state.memory, group, offset, length) else {
                return result(if state.memory.contains_key(&group) { 0x703 } else { 0x702 });
            };
            let handle = state.next_handle;
            let at = state.clients.iter().position(|c| c.id == client_id);
            let Some(at) = at else { return result(0x715) };
            if state.max_notifications.is_some_and(|m| state.clients[at].notifs.len() >= m) {
                return result(0x716);
            }
            state.next_handle += 1;
            state.clients[at].notifs.insert(handle, Notif { group, offset, length, last: now.clone() });
            let mut d = Vec::new();
            put_u32(&mut d, 0);
            put_u32(&mut d, handle);
            let mut after = Vec::new();
            if state.initial_notification {
                let to = state.clients[at].source;
                after.push(notification_frame(
                    opts,
                    to,
                    state.next_invoke,
                    &[(filetime_of_unix_ms(now_ms()), vec![(handle, now)])],
                ));
                state.next_invoke = state.next_invoke.wrapping_add(1);
                state.frames_sent += 1;
            }
            Outcome { action: Action::Reply(reply_frame(frame, 0, &d)), after }
        }
        // DeleteDeviceNotification: the handle
        7 => {
            if data.len() != 4 {
                return result(0x705);
            }
            let handle = u32_at(data, 0);
            let removed = state
                .clients
                .iter_mut()
                .find(|c| c.id == client_id)
                .is_some_and(|c| c.notifs.remove(&handle).is_some());
            result(if removed { 0 } else { 0x714 })
        }
        // nothing that changes the device is done
        _ => result(0x701),
    }
}

async fn serve(
    stream: TcpStream,
    state: Arc<Mutex<State>>,
    opts: AdsOptions,
    delay_ms: Arc<AtomicU64>,
    mut epoch: tokio::sync::watch::Receiver<u64>,
) {
    let (mut read, mut write) = stream.into_split();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let id = {
        let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
        let id = s.next_client;
        s.next_client += 1;
        s.clients.push(Client { id, tx: tx.clone(), notifs: BTreeMap::new(), source: ([0; 6], 0) });
        id
    };
    let writer = tokio::spawn(async move {
        while let Some(bytes) = rx.recv().await {
            if write.write_all(&bytes).await.is_err() {
                return;
            }
        }
    });
    epoch.borrow_and_update();
    loop {
        let mut head = [0u8; 6];
        tokio::select! {
            r = read.read_exact(&mut head) => if r.is_err() { break },
            _ = epoch.changed() => break,
        }
        let len = u32::from_le_bytes([head[2], head[3], head[4], head[5]]) as usize;
        if !(32..=1 << 20).contains(&len) {
            break;
        }
        let mut body = vec![0u8; len];
        if read.read_exact(&mut body).await.is_err() {
            break;
        }
        let mut frame = head.to_vec();
        frame.extend(body);
        let outcome = {
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            handle(&mut s, &opts, id, &frame)
        };
        let delay = delay_ms.load(Ordering::Relaxed);
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        if let Action::Reply(bytes) = outcome.action {
            let _ = tx.send(bytes);
            for f in outcome.after {
                let _ = tx.send(f);
            }
        }
    }
    state.lock().unwrap_or_else(|e| e.into_inner()).clients.retain(|c| c.id != id);
    writer.abort();
}

impl AdsSim {
    pub async fn start(opts: AdsOptions) -> std::io::Result<AdsSim> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(Mutex::new(State::new(&opts)));
        let delay_ms = Arc::new(AtomicU64::new(0));
        let (epoch, _) = tokio::sync::watch::channel(0u64);
        let (st, d, o, e) = (state.clone(), delay_ms.clone(), opts.clone(), epoch.clone());
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { continue };
                let _ = stream.set_nodelay(true);
                tokio::spawn(serve(stream, st.clone(), o.clone(), d.clone(), e.subscribe()));
            }
        });
        Ok(AdsSim { state, opts, port, delay_ms, epoch, task })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        f(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Put bytes into an index group's memory (it grows to hold them). A client that has a notification on a place that
    /// changed is sent it, at once, stamped with the current time.
    pub fn set_memory(&self, group: u32, offset: u32, bytes: &[u8]) {
        self.set_memory_at(group, offset, bytes, now_ms());
    }

    /// [`set_memory`](Self::set_memory) with the time stamp the PLC puts on the notification (milliseconds since 1970).
    pub fn set_memory_at(&self, group: u32, offset: u32, bytes: &[u8], unix_ms: u64) {
        self.change_batch(&[(group, offset, bytes.to_vec(), unix_ms)]);
    }

    /// Several changes that one DeviceNotification frame reports: one stamp for each distinct time (changes with the same
    /// time share a stamp) and one sample for each place that changed, in the order given.
    pub fn change_batch(&self, changes: &[(u32, u32, Vec<u8>, u64)]) {
        let opts = self.opts.clone();
        self.with(|s| apply_changes(s, &opts, changes));
    }

    pub fn memory(&self, group: u32, offset: u32, len: usize) -> Vec<u8> {
        self.with(|s| {
            let m = s.memory.get(&group).cloned().unwrap_or_default();
            let start = (offset as usize).min(m.len());
            m[start..(start + len).min(m.len())].to_vec()
        })
    }

    pub fn set_u16(&self, group: u32, offset: u32, v: u16) {
        self.set_memory(group, offset, &v.to_le_bytes());
    }

    pub fn set_u32(&self, group: u32, offset: u32, v: u32) {
        self.set_memory(group, offset, &v.to_le_bytes());
    }

    pub fn set_f32(&self, group: u32, offset: u32, v: f32) {
        self.set_memory(group, offset, &v.to_le_bytes());
    }

    /// A string in a field of `len` bytes, padded with zeros.
    pub fn set_string(&self, group: u32, offset: u32, text: &str, len: usize) {
        let mut b = text.as_bytes().to_vec();
        b.resize(len, 0);
        self.set_memory(group, offset, &b);
    }

    pub fn add_symbol(&self, s: SimSymbol) {
        self.with(|st| st.symbols.push(s));
    }

    pub fn add_type(&self, t: SimType) {
        self.with(|st| st.types.push(t));
    }

    /// Forget the symbols and types and change the symbol version, as a new program download does.
    pub fn clear_symbols(&self) {
        self.with(|s| {
            s.symbols.clear();
            s.types.clear();
            s.sym_version = s.sym_version.wrapping_add(1);
        });
    }

    pub fn bump_symbol_version(&self) {
        self.with(|s| s.sym_version = s.sym_version.wrapping_add(1));
    }

    /// Do not answer the next `n` requests.
    pub fn drop_next(&self, n: usize) {
        self.with(|s| s.drop_next = n);
    }

    pub fn set_delay_ms(&self, ms: u64) {
        self.delay_ms.store(ms, Ordering::Relaxed);
    }

    /// Answer a Read of this place with an ADS error code.
    pub fn fail_at(&self, group: u32, offset: u32, code: u32) {
        self.with(|s| {
            s.errors.insert((group, offset), code);
        });
    }

    pub fn clear_failures(&self) {
        self.with(|s| s.errors.clear());
    }

    /// Answer the symbol and data type tables and the version with "invalid index group", as a device without symbols does.
    pub fn refuse_symbol_upload(&self, yes: bool) {
        self.with(|s| s.refuse_upload = yes);
    }

    /// Answer every request with this error in the AMS header (a router that cannot deliver).
    pub fn set_ams_error(&self, code: Option<u32>) {
        self.with(|s| s.ams_error = code);
    }

    pub fn set_ads_state(&self, state: u16) {
        self.with(|s| s.ads_state = state);
    }

    /// Close every open connection at once (the device restarts); the notifications of the connections go with them.
    pub fn disconnect_clients(&self) {
        self.epoch.send_modify(|e| *e += 1);
    }

    pub fn counters(&self) -> Counters {
        self.with(|s| s.counters)
    }

    /// Every command id received since the log was cleared, with how many of each.
    pub fn commands(&self) -> BTreeMap<u16, u64> {
        self.with(|s| s.by_command.clone())
    }

    /// Every request, in order.
    pub fn requests(&self) -> Vec<Logged> {
        self.with(|s| s.log.clone())
    }

    pub fn clear_log(&self) {
        self.with(|s| {
            s.log.clear();
            s.by_command.clear();
            s.counters = Counters::default();
        });
    }

    /// The Reads of memory (not the table uploads) seen since the log was cleared.
    pub fn memory_reads(&self) -> Vec<Logged> {
        self.requests()
            .into_iter()
            .filter(|l| {
                l.command == 2
                    && !matches!(
                        l.group,
                        GROUP_SYMBOL_UPLOAD_INFO2 | GROUP_SYMBOL_UPLOAD | GROUP_DATATYPE_UPLOAD | GROUP_SYMBOL_VERSION
                    )
            })
            .collect()
    }

    // ------------------------------------------------------------------------------------------------ notifications

    /// Refuse every AddDeviceNotification with "service not supported" (a device that has no notifications).
    pub fn refuse_notifications(&self, yes: bool) {
        self.with(|s| s.refuse_notifications = yes);
    }

    /// Refuse AddDeviceNotification for this place with this ADS error (the variable cannot be notified).
    pub fn refuse_notification_at(&self, group: u32, offset: u32, code: u32) {
        self.with(|s| {
            s.notification_errors.insert((group, offset), code);
        });
    }

    /// At most `n` notifications for each connection (TwinCAT has a limit); the next is refused with 0x716.
    pub fn set_max_notifications(&self, n: Option<usize>) {
        self.with(|s| s.max_notifications = n);
    }

    /// Whether the current value is sent right after a notification is added (TwinCAT does; the default).
    pub fn set_initial_notification(&self, yes: bool) {
        self.with(|s| s.initial_notification = yes);
    }

    /// The notifications that exist now, over every connection: handle, index group, offset and length.
    pub fn notifications(&self) -> Vec<(u32, u32, u32, u32)> {
        self.with(|s| {
            let mut v: Vec<_> = s
                .clients
                .iter()
                .flat_map(|c| c.notifs.iter().map(|(h, n)| (*h, n.group, n.offset, n.length)))
                .collect();
            v.sort();
            v
        })
    }

    /// The router forgets every notification and keeps the connections (a PLC runtime that restarted).
    pub fn forget_notifications(&self) {
        self.with(|s| s.clients.iter_mut().for_each(|c| c.notifs.clear()));
    }

    /// Send every connection a DeviceNotification of your own making: stamps as (FILETIME, samples of (handle, bytes)).
    pub fn send_notification(&self, stamps: &[StampSpec]) {
        let opts = self.opts.clone();
        self.with(|s| {
            for i in 0..s.clients.len() {
                let frame = notification_frame(&opts, s.clients[i].source, s.next_invoke, stamps);
                s.next_invoke = s.next_invoke.wrapping_add(1);
                s.frames_sent += 1;
                let _ = s.clients[i].tx.send(frame);
            }
        });
    }

    /// Send every connection these bytes as they are (a frame that is not what it should be).
    pub fn send_raw(&self, bytes: &[u8]) {
        self.with(|s| s.clients.iter().for_each(|c| drop(c.tx.send(bytes.to_vec()))));
    }

    /// DeviceNotification frames the device has sent.
    pub fn frames_sent(&self) -> u64 {
        self.with(|s| s.frames_sent)
    }

    /// Connections that are open.
    pub fn open_connections(&self) -> usize {
        self.with(|s| s.clients.len())
    }
}
