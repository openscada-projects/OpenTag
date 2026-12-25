//! Looking for devices (D-755): the loop that sends the question of a [`Search`]. [`command`] is `opentag-engine discover`.
//!
//! [`run`] has the only socket of a search. The driver says what is sent and how an answer is read, a [`Sweep`] who is asked and
//! when. What `run` itself holds:
//!
//! - It looks before each question whether it was cancelled and whether this node may still send. Both end the run for good.
//! - Once it has returned, no question goes out. A cancel ends every wait in here, so whoever cancels a run and waits for its end
//!   waits for milliseconds.
//! - An error of the socket ends nothing (D-720). A question that cannot be sent does not count, and the "port unreachable" that
//!   Windows reports as an error of the next receive is about one address only.

mod command;

use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};
use tokio::net::UdpSocket;
use tokio::time::{sleep, sleep_until};
use tokio_util::sync::CancellationToken;

use opentag_core::config::driver_info;
use opentag_core::discover::{Found, Range, Search, Step, Sweep};
use opentag_core::pyfmt::py_repr_str;

pub use command::{command, Args};

/// The longest datagram there is.
const DATAGRAM: usize = 65_535;

/// The pause after a receive that failed.
const RECEIVE_RETRY: Duration = Duration::from_millis(10);

/// What a run has to do.
pub struct Job<'a> {
    pub search: &'static Search,
    pub range: &'a Range,
    /// From [`timeout`](opentag_core::discover::timeout).
    pub timeout: Duration,
    /// No question goes out before this time: what the last run returned, or now.
    pub not_before: Instant,
}

/// What a run tells while it goes on.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    /// So many addresses have been asked by now, one more than before.
    Asked(usize),
    Found(Answer),
}

/// A device that has answered. It is told once in a run.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    /// Where the answer came from, whatever the device says about itself.
    pub host: Ipv4Addr,
    /// The port that was asked.
    pub port: u16,
    pub found: Found,
}

impl Answer {
    /// The build has the driver that the device is read with.
    fn is_compiled_in(&self) -> bool {
        opentag_drivers::compiled_in().contains(&self.found.driver)
    }

    pub fn json(&self) -> Json {
        let Found { identity, driver, params, hint } = &self.found;
        json!({
            "host": self.host.to_string(),
            "port": self.port,
            "driver": driver,
            "compiled_in": self.is_compiled_in(),
            "params": params,
            "hint": hint,
            "identity": identity,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub how: End,
    /// How many addresses were asked.
    pub asked: usize,
    /// The last question that could not be sent: to whom, and what the system said.
    pub not_sent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// Every address was asked, or tried, and had its time to answer.
    Done,
    Cancelled,
    /// The node may not send any more.
    MayNotSend,
    /// There was no socket, or not one question could be sent.
    Failed(String),
}

/// How devices of `driver` are looked for. The error is for the person who asked.
pub fn search_of(driver: &str) -> Result<&'static Search, String> {
    if driver_info(driver).is_none() {
        return Err(format!("unknown driver {}", py_repr_str(driver)));
    }
    opentag_drivers::discovery(driver).ok_or_else(|| format!("{driver}: this driver cannot look for devices"))
}

/// One run. It returns how it ended and when the next run may send its first question, however this one ended.
///
/// `may_send` is asked directly before each question. `tell` is called from the loop, so it must not take long.
pub async fn run(
    job: Job<'_>,
    may_send: impl Fn() -> bool,
    cancel: &CancellationToken,
    tell: impl FnMut(Progress),
) -> (Ended, Instant) {
    match open().await {
        Ok(socket) => ask_all(&socket, job, may_send, cancel, tell).await,
        Err(e) => {
            let how = End::Failed(format!("cannot open a UDP socket: {e}"));
            (Ended { how, asked: 0, not_sent: None }, job.not_before)
        }
    }
}

/// A socket on any free port. It is never allowed to send broadcasts, so the system refuses the broadcast addresses that it knows.
async fn open() -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    // without it the first question would not be tried at all
    socket.writable().await?;
    Ok(socket)
}

/// What the loop needs of a socket.
trait Net {
    /// Sends now or not at all: a question that waits for its turn would go out after a cancel, or too close to the next one.
    fn send(&self, question: &[u8], to: SocketAddrV4) -> io::Result<()>;
    fn receive(&self, buffer: &mut [u8]) -> impl Future<Output = io::Result<(usize, SocketAddr)>> + Send;
}

impl Net for UdpSocket {
    fn send(&self, question: &[u8], to: SocketAddrV4) -> io::Result<()> {
        self.try_send_to(question, to.into()).map(drop)
    }

    fn receive(&self, buffer: &mut [u8]) -> impl Future<Output = io::Result<(usize, SocketAddr)>> + Send {
        self.recv_from(buffer)
    }
}

async fn ask_all(
    net: &impl Net,
    job: Job<'_>,
    may_send: impl Fn() -> bool,
    cancel: &CancellationToken,
    mut tell: impl FnMut(Progress),
) -> (Ended, Instant) {
    let Job { search, range, timeout, not_before } = job;
    let port = range.port().unwrap_or(search.port);
    let mut sweep = Sweep::new(range, timeout, not_before);
    let (mut asked, mut not_sent) = (0, None);
    let mut buffer = vec![0; DATAGRAM];
    let how = loop {
        if cancel.is_cancelled() {
            break End::Cancelled;
        }
        match sweep.next(tokio::time::Instant::now().into_std()) {
            Step::Ask(to) => {
                if !may_send() {
                    break End::MayNotSend;
                }
                if let Err(e) = net.send(search.question, SocketAddrV4::new(to, port)) {
                    sweep.not_sent(to);
                    not_sent = Some(format!("{to}: {e}"));
                } else if sweep.asked() > asked {
                    asked = sweep.asked();
                    tell(Progress::Asked(asked));
                }
            }
            Step::Wait(until) => {
                let (n, from) = tokio::select! {
                    biased;
                    () = cancel.cancelled() => break End::Cancelled,
                    datagram = receive(net, &mut buffer) => datagram,
                    () = sleep_until(until.into()) => continue,
                };
                if let Some(found) = (search.read)(&buffer[..n]) {
                    if sweep.answered(from) {
                        tell(Progress::Found(Answer { host: from, port, found }));
                    }
                }
            }
            Step::Done => {
                break match &not_sent {
                    Some(why) if asked == 0 => End::Failed(format!("no question could be sent: {why}")),
                    _ => End::Done,
                }
            }
        }
    };
    (Ended { how, asked, not_sent }, sweep.not_before())
}

/// The next datagram, and who sent it.
async fn receive(net: &impl Net, buffer: &mut [u8]) -> (usize, Ipv4Addr) {
    loop {
        match net.receive(buffer).await {
            Ok((n, SocketAddr::V4(from))) => return (n, *from.ip()),
            Ok((_, SocketAddr::V6(_))) => {}
            Err(_) => sleep(RECEIVE_RETRY).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::Mutex;

    use opentag_core::discover::{PACE, ROUNDS};
    use opentag_core::sync::lock;
    use serde_json::Map;

    use super::*;

    const MS: Duration = Duration::from_millis(1);
    const TIMEOUT: Duration = Duration::from_millis(500);

    /// A device of these tests answers `I am` and its name.
    static WHO: Search = Search { port: 44818, question: b"who?", read };

    fn read(datagram: &[u8]) -> Option<Found> {
        let name = std::str::from_utf8(datagram).ok()?.strip_prefix("I am ")?;
        let identity = Map::from_iter([("product_name".to_owned(), json!(name))]);
        Some(Found { identity, driver: "enip", params: Map::new(), hint: None })
    }

    /// What follows from a question.
    enum Then {
        Silence,
        /// So many ms later this comes from the address with this last number.
        Comes(u64, u8, &'static str),
        /// The next receive fails, as on Windows when nobody listens there.
        ReceiveFails,
        /// The system does not send it.
        NotSent,
    }
    use Then::*;

    /// The last number of the address it comes from, and its text.
    type Datagram = io::Result<(u8, &'static str)>;

    /// A network without a socket, on the clock of the test: nothing goes out, and nobody waits.
    struct Paper {
        /// By the last number of the address that is asked and how often it was asked before.
        then: fn(u8, usize) -> Vec<Then>,
        questions: Mutex<Vec<(Instant, SocketAddrV4)>>,
        on_the_way: Mutex<Vec<(Instant, Datagram)>>,
    }

    impl Paper {
        fn new(then: fn(u8, usize) -> Vec<Then>) -> Self {
            Self { then, questions: Mutex::default(), on_the_way: Mutex::default() }
        }

        fn questions(&self) -> Vec<(Instant, SocketAddrV4)> {
            lock(&self.questions).clone()
        }

        /// The last numbers of the addresses that were asked, in this order.
        fn asked(&self) -> Vec<u8> {
            self.questions().iter().map(|(_, to)| to.ip().octets()[3]).collect()
        }

        /// The time from each question to the next.
        fn gaps(&self) -> Vec<Duration> {
            self.questions().windows(2).map(|two| two[1].0 - two[0].0).collect()
        }

        async fn search(&self, range: &str) -> Searched {
            let mut told = Vec::new();
            let tell = |progress| told.push(progress);
            let (ended, not_before) = self.run(range, now(), || true, &CancellationToken::new(), tell).await;
            Searched { ended, not_before, told }
        }

        async fn run(
            &self,
            range: &str,
            not_before: Instant,
            may_send: impl Fn() -> bool,
            cancel: &CancellationToken,
            tell: impl FnMut(Progress),
        ) -> (Ended, Instant) {
            let range = Range::parse(range).unwrap();
            ask_all(self, Job { search: &WHO, range: &range, timeout: TIMEOUT, not_before }, may_send, cancel, tell)
                .await
        }
    }

    impl Net for Paper {
        fn send(&self, question: &[u8], to: SocketAddrV4) -> io::Result<()> {
            assert_eq!(question, WHO.question);
            let number = to.ip().octets()[3];
            let before = self.asked().iter().filter(|n| **n == number).count();
            for then in (self.then)(number, before) {
                let (after, what) = match then {
                    Silence => continue,
                    NotSent => return Err(io::Error::other("no way there")),
                    Comes(ms, from, text) => (ms, Ok((from, text))),
                    ReceiveFails => (1, Err(io::ErrorKind::ConnectionReset.into())),
                };
                lock(&self.on_the_way).push((now() + after as u32 * MS, what));
            }
            lock(&self.questions).push((now(), to));
            Ok(())
        }

        async fn receive(&self, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
            let first = lock(&self.on_the_way).iter().map(|(at, _)| *at).min();
            let Some(first) = first else { return std::future::pending().await };
            sleep_until(first.into()).await;
            let (from, text) = {
                let mut on_the_way = lock(&self.on_the_way);
                let at = on_the_way.iter().position(|(at, _)| *at == first).unwrap();
                on_the_way.remove(at).1?
            };
            buffer[..text.len()].copy_from_slice(text.as_bytes());
            Ok((text.len(), (Ipv4Addr::new(192, 0, 2, from), 44818).into()))
        }
    }

    struct Searched {
        ended: Ended,
        not_before: Instant,
        told: Vec<Progress>,
    }

    impl Searched {
        /// The last number of each device that was told, with its name.
        fn found(&self) -> Vec<(u8, &str)> {
            let found = self.told.iter().filter_map(|p| match p {
                Progress::Found(answer) => Some(answer),
                Progress::Asked(_) => None,
            });
            found.map(|a| (a.host.octets()[3], a.found.identity["product_name"].as_str().unwrap())).collect()
        }
    }

    fn now() -> Instant {
        tokio::time::Instant::now().into_std()
    }

    fn done(asked: usize) -> Ended {
        Ended { how: End::Done, asked, not_sent: None }
    }

    #[tokio::test(start_paused = true)]
    async fn each_address_is_asked_once_a_round_at_the_pace_of_a_search() {
        let (net, start) = (Paper::new(|_, _| vec![Silence]), now());
        let searched = net.search("192.0.2.10-13").await;
        assert_eq!(net.asked(), [10, 11, 12, 13, 10, 11, 12, 13]);
        assert_eq!(net.gaps(), [PACE, PACE, PACE, TIMEOUT, PACE, PACE, PACE]);
        assert!(net.questions().iter().all(|(_, to)| to.port() == 44818));
        assert_eq!(searched.ended, done(4));
        let last = net.questions()[7].0;
        assert_eq!((now(), searched.not_before), (last + TIMEOUT, last + PACE));
        assert!(now() - start <= Sweep::longest(&Range::parse("192.0.2.10-13").unwrap(), TIMEOUT));
        assert_eq!(searched.told, [1, 2, 3, 4].map(Progress::Asked), "the second round is not told");
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_is_told_as_soon_as_it_answers_and_not_asked_again() {
        let net = Paper::new(|number, before| match (number, before) {
            (10, _) => vec![Comes(3, 10, "I am a drive")],
            (11, _) => vec![Comes(700, 11, "I am slow")],
            (12, 0) => vec![Silence],
            (12, _) => vec![Comes(3, 12, "I am the lost packet")],
            _ => vec![Silence],
        });
        let searched = net.search("192.0.2.10-13").await;
        assert_eq!(searched.found(), [(10, "a drive"), (11, "slow"), (12, "the lost packet")]);
        assert_eq!(net.asked(), [10, 11, 12, 13, 12, 13]);
        let drive = Answer { host: Ipv4Addr::new(192, 0, 2, 10), port: 44818, found: read(b"I am a drive").unwrap() };
        assert_eq!(searched.told[..3], [Progress::Asked(1), Progress::Found(drive), Progress::Asked(2)]);
        assert_eq!(searched.ended, done(4));
    }

    #[tokio::test(start_paused = true)]
    async fn a_search_is_over_when_all_have_answered() {
        let (net, start) = (Paper::new(|number, _| vec![Comes(20, number, "I am here")]), now());
        let searched = net.search("192.0.2.10-12").await;
        assert_eq!((searched.found().len(), searched.ended), (3, done(3)));
        assert_eq!(now() - start, 2 * PACE + 20 * MS);
    }

    #[tokio::test(start_paused = true)]
    async fn only_the_first_whole_answer_of_an_address_that_was_asked_is_told() {
        let net = Paper::new(|number, before| match (number, before) {
            (10, _) => vec![Comes(1, 10, "garbage"), Comes(2, 10, "I am ten"), Comes(3, 10, "I am ten again")],
            // the turn of the first has not come, and nobody asks the other at all
            (11, 0) => vec![Comes(1, 12, "I am too early"), Comes(1, 99, "I am a stranger")],
            _ => vec![Silence],
        });
        let searched = net.search("192.0.2.10-12").await;
        assert_eq!(searched.found(), [(10, "ten")]);
        assert_eq!(net.asked(), [10, 11, 12, 11, 12]);
    }

    #[tokio::test(start_paused = true)]
    async fn after_a_cancel_no_question_goes_out_and_the_run_ends_at_once() {
        // before the first question; at, before and after the time of another; while the last answers are waited for
        for (ms, questions) in [(0, 0), (1, 1), (299, 1), (301, 2), (650, 3), (1050, 3), (1101, 4), (2150, 6)] {
            let net = std::sync::Arc::new(Paper::new(|_, _| vec![Silence]));
            let cancel = CancellationToken::new();
            let task = {
                let (net, cancel) = (net.clone(), cancel.clone());
                if ms == 0 {
                    cancel.cancel();
                }
                tokio::spawn(async move { net.run("192.0.2.10-12", now(), || true, &cancel, |_| {}).await })
            };
            sleep(ms * MS).await;
            cancel.cancel();
            let asked_for = now();
            let (ended, _) = task.await.unwrap();
            assert_eq!(now(), asked_for, "{ms} ms: the cancel waits for nothing");
            assert_eq!(ended.how, End::Cancelled, "{ms} ms");
            assert_eq!((net.asked().len(), ended.asked), (questions, questions.min(3)), "{ms} ms");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancel_from_the_middle_of_a_step_comes_before_the_next_question() {
        let (net, cancel) = (Paper::new(|_, _| vec![Silence]), CancellationToken::new());
        let tell = |progress| {
            if progress == Progress::Asked(2) {
                cancel.cancel();
            }
        };
        let (ended, not_before) = net.run("192.0.2.10-13", now(), || true, &cancel, tell).await;
        assert_eq!((ended.how, net.asked().len()), (End::Cancelled, 2));
        assert_eq!(not_before, net.questions()[1].0 + PACE);
    }

    #[tokio::test(start_paused = true)]
    async fn a_node_that_may_not_send_once_does_not_go_on_when_it_may_again() {
        for allowed in [0, 1, 4] {
            let (net, looks) = (Paper::new(|_, _| vec![Silence]), AtomicUsize::new(0));
            // no at one look, and yes at every later one
            let may_send = || looks.fetch_add(1, SeqCst) != allowed;
            let (ended, _) = net.run("192.0.2.10-12", now(), may_send, &CancellationToken::new(), |_| {}).await;
            assert_eq!((ended.how, ended.asked), (End::MayNotSend, allowed.min(3)));
            assert_eq!((net.asked().len(), looks.into_inner()), (allowed, allowed + 1), "one look for each question");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_next_run_keeps_the_pace_of_the_last_one_however_that_ended() {
        let net = Paper::new(|number, _| vec![Comes(1, number, "I am quick")]);
        let mut not_before = now();
        for run in 0..6 {
            let cancel = CancellationToken::new();
            let tell = |_| {
                if run % 2 == 1 {
                    cancel.cancel();
                }
            };
            let (ended, next) = net.run("192.0.2.10", not_before, || true, &cancel, tell).await;
            assert_eq!(ended.how, if run % 2 == 1 { End::Cancelled } else { End::Done });
            not_before = next;
        }
        assert_eq!(net.gaps(), [PACE; 5]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_receive_that_fails_ends_nothing() {
        let net = Paper::new(|number, _| match number {
            12 => vec![ReceiveFails, ReceiveFails, Comes(2, 12, "I am still heard")],
            _ => vec![ReceiveFails],
        });
        let searched = net.search("192.0.2.10-13").await;
        assert_eq!(searched.found(), [(12, "still heard")]);
        assert_eq!((net.asked().len(), searched.ended), (7, done(4)));
        assert_eq!(net.gaps()[..3], [PACE; 3], "and it holds nothing up");

        // no question comes after it, which would begin a new wait
        let net = Paper::new(|number, before| match (number, before) {
            (11, 1) => vec![ReceiveFails, Comes(50, 11, "I am the last")],
            _ => vec![ReceiveFails],
        });
        assert_eq!(net.search("192.0.2.10-11").await.found(), [(11, "the last")]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_question_that_cannot_be_sent_does_not_count_and_the_run_goes_on() {
        let net = Paper::new(|number, _| if number == 11 { vec![NotSent] } else { vec![Silence] });
        let searched = net.search("192.0.2.10-12").await;
        assert_eq!(net.asked(), [10, 12, 10, 12]);
        let not_sent = Some("192.0.2.11: no way there".to_owned());
        assert_eq!(searched.ended, Ended { how: End::Done, asked: 2, not_sent });
        assert_eq!(searched.told, [1, 2].map(Progress::Asked));

        let net = Paper::new(|_, _| vec![NotSent]);
        let searched = net.search("192.0.2.10-12").await;
        let how = End::Failed("no question could be sent: 192.0.2.12: no way there".into());
        assert_eq!((searched.ended.how, searched.ended.asked, searched.told), (how, 0, vec![]));
    }

    #[tokio::test(start_paused = true)]
    async fn a_range_of_this_computer_is_asked_on_its_own_port() {
        let net = Paper::new(|_, _| vec![Silence]);
        net.search("127.0.0.1:45001").await;
        let to = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 45001);
        assert_eq!(net.questions().iter().map(|(_, to)| *to).collect::<Vec<_>>(), [to; ROUNDS as usize]);
    }

    #[test]
    fn a_run_can_be_a_task_of_its_own() {
        fn can_move(_: impl Send) {}
        let (range, cancel) = (Range::parse("127.0.0.1:1").unwrap(), CancellationToken::new());
        let job = Job { search: &WHO, range: &range, timeout: TIMEOUT, not_before: Instant::now() };
        can_move(run(job, || true, &cancel, |_| {}));
    }

    #[test]
    fn a_driver_that_cannot_look_for_devices_says_so() {
        assert_eq!(search_of("modbus_tcp").unwrap_err(), "modbus_tcp: this driver cannot look for devices");
        assert_eq!(search_of("plc").unwrap_err(), "unknown driver 'plc'");
        #[cfg(feature = "driver-ab-logix")]
        for driver in ["ab_logix", "enip"] {
            assert_eq!(search_of(driver).unwrap().port, 44818);
        }
    }
}
