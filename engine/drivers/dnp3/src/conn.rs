//! One TCP connection to an outstation, run by its own task, so that link requests and unsolicited responses are
//! answered between two scans.
//!
//! Everything that goes out is either a link-layer reply (ACK, LINK_STATUS, NOT_SUPPORTED) or an application
//! fragment built from [`Request`], which has no way to express a write or a control (ADR-0008).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tracing::{debug, info, warn};

use opentag_core::push::PushSink;
use opentag_core::value::now_utc;
use opentag_dnp3::app::Request;
use opentag_dnp3::link::{self, primary, secondary, Decoder, Frame};
use opentag_dnp3::response::{parse_response, Iin, Response};
use opentag_dnp3::transport::{segment, Reassembler};

use crate::params::DeviceTime;
use crate::station::{Notice, Station};

/// Largest application fragment accepted. DNP3 outstations default to 2048 bytes.
const MAX_FRAGMENT: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct Settings {
    pub device: String,
    pub master: u16,
    pub outstation: u16,
    pub device_time: DeviceTime,
    /// One request: each fragment of its response must arrive within this time of the one before.
    pub timeout: Duration,
}

/// How a request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply {
    /// Every IIN bit seen in the response's fragments.
    pub iin: Iin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExchangeError {
    Timeout,
    Lost(String),
    /// The response cannot be decoded.
    Decode(String),
}

type Answer = Result<Reply, ExchangeError>;

struct Command {
    request: Request,
    reply: oneshot::Sender<Answer>,
}

#[derive(Debug)]
pub struct Session {
    commands: mpsc::Sender<Command>,
    alive: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
    on_end: EndSlot,
}

type EndSlot = Arc<Mutex<Option<PushSink>>>;

impl Drop for Session {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub fn lock(station: &Mutex<Station>) -> std::sync::MutexGuard<'_, Station> {
    station.lock().unwrap_or_else(|e| e.into_inner())
}

impl Session {
    /// One TCP connect attempt.
    pub async fn open(host: &str, port: u16, settings: Settings, station: Arc<Mutex<Station>>) -> Result<Self, String> {
        let stream = match tokio::time::timeout(settings.timeout, TcpStream::connect((host, port))).await {
            Err(_) => return Err(format!("no TCP connection within {} ms", settings.timeout.as_millis())),
            Ok(Err(e)) => return Err(e.to_string()),
            Ok(Ok(s)) => s,
        };
        let _ = stream.set_nodelay(true);
        let (read, write) = stream.into_split();
        let (tx, rx) = mpsc::channel(4);
        let alive = Arc::new(AtomicBool::new(true));
        let on_end = Arc::new(Mutex::new(None));
        let link = Link {
            on_end: on_end.clone(),
            settings,
            station,
            write,
            decoder: Decoder::new(),
            reassembler: Reassembler::new(MAX_FRAGMENT),
            transport_seq: 0,
            app_seq: 0,
            expected_fcb: None,
            last_unsolicited: None,
            pending: None,
            stray_logged: false,
            address_logged: false,
        };
        let flag = alive.clone();
        let task = tokio::spawn(async move {
            link.run(read, rx).await;
            flag.store(false, Ordering::SeqCst);
        });
        Ok(Self { commands: tx, alive, task, on_end })
    }

    /// Tell `sink` when this connection ends (a closed sink of an older connection ignores it).
    pub fn report_end_to(&self, sink: PushSink) {
        *self.on_end.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink);
        if !self.alive() {
            if let Some(sink) = self.on_end.lock().unwrap_or_else(|e| e.into_inner()).take() {
                sink.lost("the connection ended");
            }
        }
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Send one request and wait for the whole response. A CONFIRM is never sent through here: the connection
    /// confirms responses that ask for it itself.
    pub async fn exchange(&self, request: Request) -> Answer {
        let (reply, answer) = oneshot::channel();
        let gone = || ExchangeError::Lost("the connection is closed".into());
        self.commands.send(Command { request, reply }).await.map_err(|_| gone())?;
        answer.await.map_err(|_| gone())?
    }
}

struct Pending {
    reply: oneshot::Sender<Answer>,
    /// Application sequence of the next fragment of the response.
    seq: u8,
    first: bool,
    iin: u16,
    deadline: Instant,
}

struct Link {
    on_end: EndSlot,
    settings: Settings,
    station: Arc<Mutex<Station>>,
    write: OwnedWriteHalf,
    decoder: Decoder,
    reassembler: Reassembler,
    transport_seq: u8,
    app_seq: u8,
    /// Frame count bit the next confirmed user data frame must carry (`None`: take whatever comes).
    expected_fcb: Option<bool>,
    last_unsolicited: Option<Vec<u8>>,
    pending: Option<Pending>,
    stray_logged: bool,
    address_logged: bool,
}

impl Link {
    async fn run(mut self, mut read: OwnedReadHalf, mut commands: mpsc::Receiver<Command>) {
        let mut buf = vec![0u8; 4096];
        let why = loop {
            let deadline = self.pending.as_ref().map(|p| p.deadline);
            tokio::select! {
                command = commands.recv() => {
                    let Some(command) = command else { return };
                    if let Err(e) = self.send_request(command).await {
                        break e;
                    }
                }
                got = read.read(&mut buf) => {
                    match got {
                        Ok(0) => break "closed by peer".to_string(),
                        Err(e) => break e.to_string(),
                        Ok(n) => {
                            self.decoder.push(&buf[..n]);
                            if let Err(e) = self.frames().await {
                                break e;
                            }
                        }
                    }
                }
                () = tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                    self.finish(Err(ExchangeError::Timeout));
                }
            }
        };
        debug!(device = %self.settings.device, reason = %why, "dnp3.connection_ended");
        self.finish(Err(ExchangeError::Lost(why.clone())));
        // a subscribing device's worker looks after the connection at once instead of at the next scan
        if let Some(sink) = self.on_end.lock().unwrap_or_else(|e| e.into_inner()).take() {
            sink.lost(format!("the connection ended: {why}"));
        }
        // answer whatever is already waiting, then refuse the rest by closing the channel
        commands.close();
        while let Some(command) = commands.recv().await {
            let _ = command.reply.send(Err(ExchangeError::Lost(why.clone())));
        }
    }

    fn finish(&mut self, answer: Answer) {
        if let Some(p) = self.pending.take() {
            let _ = p.reply.send(answer);
        }
    }

    async fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        match tokio::time::timeout(self.settings.timeout, self.write.write_all(bytes)).await {
            Err(_) => Err("the outstation takes no data".into()),
            Ok(r) => r.map_err(|e| e.to_string()),
        }
    }

    async fn send_link(&mut self, control: u8, data: Vec<u8>) -> Result<(), String> {
        let frame =
            Frame { control: link::DIR | control, dest: self.settings.outstation, src: self.settings.master, data };
        let bytes = link::encode(&frame).map_err(|e| e.to_string())?;
        self.send(&bytes).await
    }

    async fn send_fragment(&mut self, request: &Request, seq: u8) -> Result<(), String> {
        let mut transport = self.transport_seq;
        let segments = segment(&request.encode(seq), &mut transport);
        self.transport_seq = transport;
        for s in segments {
            self.send_link(link::PRM | primary::UNCONFIRMED_USER_DATA, s).await?;
        }
        Ok(())
    }

    async fn send_request(&mut self, command: Command) -> Result<(), String> {
        // an earlier request whose caller gave up is forgotten
        self.pending = None;
        let seq = self.app_seq;
        self.app_seq = (seq + 1) & 0x0F;
        self.pending = Some(Pending {
            reply: command.reply,
            seq,
            first: true,
            iin: 0,
            deadline: Instant::now() + self.settings.timeout,
        });
        self.send_fragment(&command.request, seq).await
    }

    async fn frames(&mut self) -> Result<(), String> {
        while let Some(frame) = self.decoder.next_frame() {
            if frame.dest != self.settings.master || frame.src != self.settings.outstation || frame.from_master() {
                if !self.address_logged {
                    self.address_logged = true;
                    warn!(device = %self.settings.device, reason = "protocol_error", source = frame.src, destination = frame.dest,
                          error = %format!("a frame from station {} to {} is not from outstation {} to master {}: check the addresses",
                                  frame.src, frame.dest, self.settings.outstation, self.settings.master),
                          "dnp3.unexpected_address");
                }
                continue;
            }
            if !frame.is_primary() {
                continue; // replies to link requests: the master sends none that it waits for
            }
            let fcb = frame.control & link::FCB != 0;
            match frame.function() {
                primary::UNCONFIRMED_USER_DATA => self.segment(&frame.data).await?,
                primary::CONFIRMED_USER_DATA => {
                    self.send_link(secondary::ACK, Vec::new()).await?;
                    if self.expected_fcb.is_none_or(|want| want == fcb) {
                        self.expected_fcb = Some(!fcb);
                        self.segment(&frame.data).await?;
                    }
                }
                primary::RESET_LINK_STATES => {
                    self.expected_fcb = Some(true);
                    self.send_link(secondary::ACK, Vec::new()).await?;
                }
                primary::TEST_LINK_STATES => self.send_link(secondary::ACK, Vec::new()).await?,
                primary::REQUEST_LINK_STATUS => self.send_link(secondary::LINK_STATUS, Vec::new()).await?,
                _ => self.send_link(secondary::NOT_SUPPORTED, Vec::new()).await?,
            }
        }
        Ok(())
    }

    async fn segment(&mut self, segment: &[u8]) -> Result<(), String> {
        match self.reassembler.push(segment) {
            Ok(Some(fragment)) => self.fragment(fragment).await,
            Ok(None) => Ok(()),
            Err(e) => {
                debug!(device = %self.settings.device, error = %e, "dnp3.transport_error");
                Ok(())
            }
        }
    }

    async fn fragment(&mut self, fragment: Vec<u8>) -> Result<(), String> {
        let response = match parse_response(&fragment) {
            Ok(r) => r,
            Err(e) => {
                // not confirmed: the outstation keeps its events
                if self.pending.is_some() {
                    self.finish(Err(ExchangeError::Decode(e.to_string())));
                } else if !self.stray_logged {
                    self.stray_logged = true;
                    warn!(device = %self.settings.device, reason = "protocol_error", error = %e, "dnp3.undecodable_report");
                }
                return Ok(());
            }
        };
        if response.uns {
            return self.unsolicited(fragment, response).await;
        }
        let expected = self.pending.as_ref().is_some_and(|p| p.seq == response.seq && p.first == response.fir);
        if !expected {
            debug!(device = %self.settings.device, seq = response.seq, "dnp3.stray_response");
            return Ok(());
        }
        self.apply(&response);
        if response.con {
            self.send_fragment(&Request::Confirm { unsolicited: false }, response.seq).await?;
        }
        let timeout = self.settings.timeout;
        let Some(p) = self.pending.as_mut() else { return Ok(()) };
        p.iin |= response.iin.0;
        if response.fin {
            let iin = Iin(p.iin);
            self.finish(Ok(Reply { iin }));
        } else {
            p.first = false;
            p.seq = (p.seq + 1) & 0x0F;
            p.deadline = Instant::now() + timeout;
        }
        Ok(())
    }

    async fn unsolicited(&mut self, fragment: Vec<u8>, response: Response) -> Result<(), String> {
        // A retransmission (our confirm was late or lost) is confirmed again but not applied again. A response
        // without objects is the outstation's start-up message and is always taken in: a second restart sends the
        // same bytes as the first, and IIN1.7 (which we never clear) cannot tell them apart.
        if response.measurements.is_empty() || self.last_unsolicited.as_deref() != Some(&fragment[..]) {
            self.apply(&response);
            self.last_unsolicited = Some(fragment);
        }
        if response.con {
            self.send_fragment(&Request::Confirm { unsolicited: true }, response.seq).await?;
        }
        Ok(())
    }

    fn apply(&mut self, response: &Response) {
        let notices = lock(&self.station).apply(response, now_utc(), self.settings.device_time);
        let device = &self.settings.device;
        for notice in notices {
            match notice {
                Notice::EventBufferOverflow => {
                    warn!(device = %device, reason = "protocol_error",
                          error = "the outstation's event buffer overflowed (IIN2.3): events were lost; an integrity poll follows",
                          "dnp3.event_buffer_overflow");
                }
                Notice::DeviceRestart => info!(device = %device, "dnp3.device_restart"),
                Notice::UnsolicitedStartup => {
                    info!(device = %device, "dnp3.outstation_startup: unsolicited reporting is asked for again");
                }
                Notice::NeedTime => {
                    info!(device = %device, "dnp3.need_time: the outstation's clock is not set; opentag does not set it");
                }
            }
        }
    }
}
