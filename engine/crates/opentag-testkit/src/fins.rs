//! A small Omron CJ2 for tests: FINS over TCP (with the node address handshake) and over UDP, both on one port number, as an
//! Ethernet unit has them. It answers MEMORY AREA READ (0101), MULTIPLE MEMORY AREA READ (0104), CPU UNIT DATA READ (0501)
//! and MEMORY AREA WRITE (0102). Every frame is parsed here from the layouts of the manuals (docs/protocols/omron-fins.md),
//! independent of the driver under test; what is wrong with a request is answered with the end code the manual gives for it,
//! and any other command is end code 0401 (undefined command). Behaviours let a test make it refuse, swallow or ignore
//! writes, or answer late. Loopback only.

use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::task::JoinHandle;

use crate::lock;

/// The node of the unit, reported in the handshake.
pub const NODE: u8 = 10;
/// The EM banks this CPU has.
const EM_BANKS: u8 = 3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FinsBehaviour {
    #[default]
    Normal,
    /// Every write is answered with this end code (nothing is stored).
    RejectWrites(u16),
    /// Writes are stored and never answered (the client sees a timeout after sending).
    SwallowWriteReplies,
    /// Writes are stored, then the connection is closed without a reply (over UDP: not answered).
    DropOnWrite,
    /// Writes are neither stored nor answered (the CPU never took the value).
    DiscardWrites,
    /// Writes are answered with end code 0 and not stored (a CPU that ignores them silently).
    AcknowledgeWithoutStoring,
}

/// A request as it came: the command and what the header says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinsRequest {
    pub command: u16,
    pub da1: u8,
    pub sa1: u8,
    pub sid: u8,
}

#[derive(Default)]
struct State {
    /// By word code of the area and word.
    words: HashMap<(u8, u16), u16>,
    /// By flag code (09 timers and counters, 06 tasks) and number.
    flags: HashMap<(u8, u16), bool>,
    /// Index registers by number.
    index: HashMap<u16, u32>,
    behaviour: FinsBehaviour,
    no_multi_read: bool,
    /// The next reply waits, and goes out before the one after it.
    hold_next: bool,
    held: Option<Vec<u8>>,
    log: Vec<FinsRequest>,
    /// Client nodes with a TCP connection.
    nodes: BTreeSet<u8>,
    connections: usize,
}

pub struct FinsSim {
    addr: SocketAddr,
    state: Arc<Mutex<State>>,
    tasks: [JoinHandle<()>; 2],
}

impl FinsSim {
    pub async fn start() -> std::io::Result<Self> {
        let (listener, socket) = one_port().await?;
        let addr = listener.local_addr()?;
        let state = Arc::new(Mutex::new(State::default()));
        let (st, su) = (state.clone(), state.clone());
        let tcp = tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                lock(&st).connections += 1;
                tokio::spawn(serve_tcp(sock, st.clone()));
            }
        });
        let udp = tokio::spawn(serve_udp(socket, su));
        Ok(Self { addr, state, tasks: [tcp, udp] })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut lock(&self.state))
    }

    pub fn set_behaviour(&self, b: FinsBehaviour) {
        self.with(|s| s.behaviour = b);
    }

    /// A CPU without 0104: it answers that with end code 0401 (undefined command).
    pub fn without_multi_read(&self) {
        self.with(|s| s.no_multi_read = true);
    }

    /// The reply to the next request comes late: just before the reply to the request after it.
    pub fn hold_next_reply(&self) {
        self.with(|s| s.hold_next = true);
    }

    /// A word by the word code of its area (0x82 is DM).
    pub fn word(&self, code: u8, word: u16) -> u16 {
        self.with(|s| s.words.get(&(code, word)).copied().unwrap_or(0))
    }

    pub fn set_word(&self, code: u8, word: u16, v: u16) {
        self.with(|s| s.words.insert((code, word), v));
    }

    /// A completion flag (code 0x09; counters from 0x8000) or a task flag (0x06).
    pub fn set_flag(&self, code: u8, number: u16, on: bool) {
        self.with(|s| s.flags.insert((code, number), on));
    }

    pub fn set_index_register(&self, number: u16, v: u32) {
        self.with(|s| s.index.insert(number, v));
    }

    /// Every request so far, in order.
    pub fn requests(&self) -> Vec<FinsRequest> {
        self.with(|s| s.log.clone())
    }

    /// The command of every request so far.
    pub fn commands(&self) -> Vec<u16> {
        self.requests().into_iter().map(|r| r.command).collect()
    }

    pub fn connections(&self) -> usize {
        self.with(|s| s.connections)
    }
}

impl Drop for FinsSim {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

/// A free port for both protocols: the one TCP got may be taken for UDP.
async fn one_port() -> std::io::Result<(TcpListener, UdpSocket)> {
    let mut last = None;
    for _ in 0..20 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        match UdpSocket::bind(listener.local_addr()?).await {
            Ok(socket) => return Ok((listener, socket)),
            Err(e) => last = Some(e),
        }
    }
    Err(last.expect("a refusal"))
}

// ---------------------------------------------------------------------------------------------------------- transports

fn tcp_message(command: u32, error: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = b"FINS".to_vec();
    out.extend_from_slice(&(8 + payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&command.to_be_bytes());
    out.extend_from_slice(&error.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

async fn serve_tcp(mut sock: TcpStream, st: Arc<Mutex<State>>) {
    let mut node = None;
    while let Some(out) = tcp_turn(&mut sock, &st, &mut node).await {
        // in two pieces: a reply may arrive split
        let (first, rest) = out.split_at(out.len().min(9));
        if sock.write_all(first).await.is_err() || sock.flush().await.is_err() || sock.write_all(rest).await.is_err() {
            break;
        }
    }
    if let Some(node) = node {
        lock(&st).nodes.remove(&node);
    }
}

/// Read one message; what is to be sent for it. `None` closes the connection.
async fn tcp_turn(sock: &mut TcpStream, st: &Mutex<State>, node: &mut Option<u8>) -> Option<Vec<u8>> {
    let mut head = [0u8; 16];
    sock.read_exact(&mut head).await.ok()?;
    let field = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    let (len, command) = (field(4) as usize, field(8));
    if &head[..4] != b"FINS" || !(8..=8 + 2012).contains(&len) {
        return None;
    }
    let mut payload = vec![0u8; len - 8];
    sock.read_exact(&mut payload).await.ok()?;
    match (command, *node) {
        // node address data send: the client's node, or 0 to be given one from 239 to 254
        (0, None) if payload.len() == 4 => {
            let mut s = lock(st);
            let wanted = payload[3];
            let given = if wanted != 0 { Some(wanted) } else { (239..=254).find(|n| !s.nodes.contains(n)) };
            let error = match given {
                None => 0x25,
                Some(n) if n == NODE => 0x24,
                Some(n) if s.nodes.contains(&n) => 0x21,
                Some(n) => {
                    s.nodes.insert(n);
                    *node = Some(n);
                    0
                }
            };
            Some(tcp_message(1, error, &[0, 0, 0, given.unwrap_or(0), 0, 0, 0, NODE]))
        }
        (2, Some(_)) => {
            let answer = lock(st).answer(&payload);
            match answer {
                Answer::Send(frames) => Some(frames.iter().flat_map(|f| tcp_message(2, 0, f)).collect()),
                Answer::Nothing => Some(Vec::new()),
                Answer::Close => None,
            }
        }
        // a frame before the handshake, a second handshake, any other command
        _ => Some(tcp_message(3, 3, &[])),
    }
}

async fn serve_udp(socket: UdpSocket, st: Arc<Mutex<State>>) {
    let mut buf = vec![0u8; 2048];
    while let Ok((n, from)) = socket.recv_from(&mut buf).await {
        let answer = lock(&st).answer(&buf[..n]);
        if let Answer::Send(frames) = answer {
            for f in frames {
                let _ = socket.send_to(&f, from).await;
            }
        }
    }
}

// ------------------------------------------------------------------------------------------------------------ the CPU

enum Answer {
    Send(Vec<Vec<u8>>),
    Nothing,
    Close,
}

type Done = Result<Vec<u8>, u16>;

const UNDEFINED: u16 = 0x0401;
const TOO_SHORT: u16 = 0x1002;
const ITEMS_AND_DATA: u16 = 0x1003;
const NO_SUCH_AREA: u16 = 0x1101;
const FIRST_OUTSIDE: u16 = 0x1103;
const LAST_OUTSIDE: u16 = 0x1104;
const READ_ONLY: u16 = 0x2101;

/// What a memory area code reaches.
#[derive(Clone, Copy)]
enum Element {
    Word(u8),
    /// A bit of the area with this word code.
    Bit(u8),
    Flag(u8),
    /// IR (4 bytes each), addressed from 0100.
    Index,
}

impl Element {
    fn of(code: u8) -> Option<Self> {
        Some(match code {
            0xB0..=0xB3 | 0x82 | 0x98 | 0x89 => Self::Word(code),
            0xA0..=0xAF if code - 0xA0 < EM_BANKS => Self::Word(code),
            0x30..=0x33 => Self::Bit(code + 0x80),
            0x02 => Self::Bit(0x82),
            0x0A => Self::Bit(0x98),
            0x20..=0x2F if code - 0x20 < EM_BANKS => Self::Bit(code + 0x80),
            0x09 | 0x06 => Self::Flag(code),
            0xDC => Self::Index,
            _ => return None,
        })
    }

    fn width(self) -> usize {
        match self {
            Self::Word(_) => 2,
            Self::Bit(_) | Self::Flag(_) => 1,
            Self::Index => 4,
        }
    }

    /// The first and the last FINS address of the block of the area `address` is in, when it is in one.
    fn block(self, address: u16) -> Option<(u16, u16)> {
        let blocks: &[(u16, u16)] = match self {
            Self::Word(0xB0) | Self::Bit(0xB0) => &[(0, 6143)],
            Self::Word(0xB1) | Self::Bit(0xB1) => &[(0, 511)],
            Self::Word(0xB2) | Self::Bit(0xB2) => &[(0, 1535)],
            Self::Word(0xB3) | Self::Bit(0xB3) => &[(0, 1471), (10_000, 11_535)],
            // timers, and counters from 8000
            Self::Word(0x89) | Self::Flag(0x09) => &[(0, 4095), (0x8000, 0x8FFF)],
            Self::Flag(_) => &[(0, 127)],
            Self::Index => &[(0x0100, 0x010F)],
            Self::Word(_) | Self::Bit(_) => &[(0, 32_767)],
        };
        blocks.iter().copied().find(|(first, last)| (*first..=*last).contains(&address))
    }
}

/// The items a request names: the element, the address and bit of each.
fn items(code: u8, address: u16, bit: u8, count: u16) -> Result<(Element, Vec<(u16, u8)>), u16> {
    let element = Element::of(code).ok_or(NO_SUCH_AREA)?;
    let (_, last) = element.block(address).ok_or(FIRST_OUTSIDE)?;
    let is_bit = matches!(element, Element::Bit(_));
    if bit > 15 || (bit > 0 && !is_bit) {
        return Err(FIRST_OUTSIDE);
    }
    let place = |i: u32| -> (u32, u8) {
        if is_bit {
            let n = u32::from(address) * 16 + u32::from(bit) + i;
            (n / 16, (n % 16) as u8)
        } else {
            (u32::from(address) + i, 0)
        }
    };
    let places: Vec<(u32, u8)> = (0..u32::from(count)).map(place).collect();
    if places.last().is_some_and(|(word, _)| *word > u32::from(last)) {
        return Err(LAST_OUTSIDE);
    }
    Ok((element, places.into_iter().map(|(word, bit)| (word as u16, bit)).collect()))
}

impl State {
    /// One FINS frame.
    fn answer(&mut self, frame: &[u8]) -> Answer {
        // a command (ICF bit 6 is 0) with its header, 10 bytes, and command code
        if frame.len() < 12 || frame[0] & 0xC0 != 0x80 {
            return Answer::Nothing;
        }
        let command = u16::from_be_bytes([frame[10], frame[11]]);
        self.log.push(FinsRequest { command, da1: frame[4], sa1: frame[7], sid: frame[9] });
        let done = if is_write(command) {
            match self.behaviour {
                FinsBehaviour::RejectWrites(end) => Err(end),
                FinsBehaviour::DiscardWrites => return Answer::Nothing,
                FinsBehaviour::AcknowledgeWithoutStoring => {
                    let words = self.words.clone();
                    let done = self.execute(command, &frame[12..]);
                    self.words = words;
                    done
                }
                FinsBehaviour::Normal => self.execute(command, &frame[12..]),
                FinsBehaviour::SwallowWriteReplies => {
                    let _ = self.execute(command, &frame[12..]);
                    return Answer::Nothing;
                }
                FinsBehaviour::DropOnWrite => {
                    let _ = self.execute(command, &frame[12..]);
                    return Answer::Close;
                }
            }
        } else {
            self.execute(command, &frame[12..])
        };
        if frame[0] & 0x01 != 0 {
            return Answer::Nothing; // no response required
        }
        let (end, data) = match done {
            Ok(data) => (0, data),
            Err(end) => (end, Vec::new()),
        };
        // the source becomes the destination: network, node and unit
        let mut reply = vec![0xC0, 0x00, 0x02];
        reply.extend_from_slice(&frame[6..9]);
        reply.extend_from_slice(&frame[3..6]);
        reply.extend_from_slice(&frame[9..12]);
        reply.extend_from_slice(&end.to_be_bytes());
        reply.extend_from_slice(&data);
        if std::mem::take(&mut self.hold_next) {
            self.held = Some(reply);
            return Answer::Nothing;
        }
        Answer::Send(self.held.take().into_iter().chain([reply]).collect())
    }

    fn execute(&mut self, command: u16, data: &[u8]) -> Done {
        match command {
            0x0101 => {
                let d: [u8; 6] = data.try_into().map_err(|_| TOO_SHORT)?;
                let (element, places) =
                    items(d[0], u16::from_be_bytes([d[1], d[2]]), d[3], u16::from_be_bytes([d[4], d[5]]))?;
                Ok(places.into_iter().flat_map(|at| self.read(element, at)).collect())
            }
            0x0104 if !self.no_multi_read => {
                if data.is_empty() || data.len() % 4 != 0 {
                    return Err(TOO_SHORT);
                }
                let mut out = Vec::new();
                for d in data.chunks_exact(4) {
                    let (element, places) = items(d[0], u16::from_be_bytes([d[1], d[2]]), d[3], 1)?;
                    out.push(d[0]);
                    out.extend(self.read(element, places[0]));
                }
                Ok(out)
            }
            0x0102 => {
                let (head, values) = data.split_at_checked(6).ok_or(TOO_SHORT)?;
                let count = u16::from_be_bytes([head[4], head[5]]);
                let (element, places) = items(head[0], u16::from_be_bytes([head[1], head[2]]), head[3], count)?;
                if values.len() != places.len() * element.width() {
                    return Err(ITEMS_AND_DATA);
                }
                // A000 to A447 are the system's
                if matches!(element, Element::Word(0xB3) | Element::Bit(0xB3)) && places.iter().any(|(w, _)| *w < 448) {
                    return Err(READ_ONLY);
                }
                for (place, value) in places.into_iter().zip(values.chunks_exact(element.width())) {
                    self.write(element, place, value)?;
                }
                Ok(Vec::new())
            }
            // the CPU: model, version, 40 bytes for the system (the largest EM bank is the second), 12 about the areas
            0x0501 if data == [0x00] => {
                let mut out = format!("{:<20}", "CJ2M-CPU33").into_bytes();
                out.extend_from_slice(b"02.01");
                out.resize(92, 0);
                out[41] = EM_BANKS - 1;
                Ok(out)
            }
            _ => Err(UNDEFINED),
        }
    }

    fn read(&self, element: Element, (address, bit): (u16, u8)) -> Vec<u8> {
        let word = |code: u8| self.words.get(&(code, address)).copied().unwrap_or(0);
        match element {
            Element::Word(code) => word(code).to_be_bytes().to_vec(),
            Element::Bit(code) => vec![(word(code) >> bit & 1) as u8],
            Element::Flag(code) => vec![u8::from(self.flags.get(&(code, address)).copied().unwrap_or(false))],
            Element::Index => self.index.get(&(address - 0x0100)).copied().unwrap_or(0).to_be_bytes().to_vec(),
        }
    }

    fn write(&mut self, element: Element, (address, bit): (u16, u8), value: &[u8]) -> Result<(), u16> {
        match element {
            Element::Word(code) => {
                self.words.insert((code, address), u16::from_be_bytes([value[0], value[1]]));
            }
            Element::Bit(code) => {
                let word = self.words.entry((code, address)).or_default();
                *word = *word & !(1 << bit) | u16::from(value[0] & 1) << bit;
            }
            // completion and task flags, and index registers
            Element::Flag(_) | Element::Index => return Err(READ_ONLY),
        }
        Ok(())
    }
}

/// Is `command` one that changes something in the CPU?
fn is_write(command: u16) -> bool {
    !matches!(command, 0x0101 | 0x0104 | 0x0501)
}
