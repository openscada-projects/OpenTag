//! The UDP side of the device: the question List Identity (0x0063) is answered with who the device is, and nothing else is
//! answered. Every datagram is kept, whether it gets an answer or not.

use std::net::{SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::task::JoinSet;

use super::{encap, list_identity_body, EnipOptions, State};
use crate::lock;

const LIST_IDENTITY: u16 = 0x0063;

/// A datagram that came in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datagram {
    pub from: SocketAddr,
    pub bytes: Vec<u8>,
    pub at: Instant,
}

/// What becomes of a question that comes over UDP.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UdpBehaviour {
    #[default]
    Normal,
    /// No question is answered.
    Silent,
    /// The next question is not answered, as when the first packet to a device is lost; those after it are.
    SilentOnce,
    /// Every answer is sent twice.
    Twice,
    /// These bytes are the answer.
    Garbage(Vec<u8>),
    /// Every answer waits this long. Another question can come and be answered meanwhile.
    Late(Duration),
}

/// The sender context of a question: a header with nothing behind it, and with zeros as its length, status and options. Some
/// devices may take more than that. This one does not, so that a test sees a question that is not quite right.
fn question(datagram: &[u8]) -> Option<[u8; 8]> {
    let header: &[u8; 24] = datagram.try_into().ok()?;
    let zero = |field: &[u8]| field.iter().all(|b| *b == 0);
    let asks = header[..2] == LIST_IDENTITY.to_le_bytes();
    (asks && zero(&header[2..4]) && zero(&header[8..12]) && zero(&header[20..]))
        .then(|| header[12..20].try_into().expect("8 bytes"))
}

/// Answers for the device `who` at the address `at`, until it is aborted.
pub(super) async fn serve(socket: UdpSocket, at: SocketAddrV4, who: EnipOptions, state: Arc<Mutex<State>>) {
    let socket = Arc::new(socket);
    let identity = list_identity_body(&who, at);
    let mut late = JoinSet::new(); // ends with the device
    let mut buffer = vec![0u8; 65_535];
    loop {
        // Windows reports a client that has gone as an error of the next receive (D-720)
        let Ok((n, from)) = socket.recv_from(&mut buffer).await else {
            tokio::time::sleep(Duration::from_millis(10)).await;
            continue;
        };
        while late.try_join_next().is_some() {}
        let bytes = buffer[..n].to_vec();
        let context = question(&bytes);
        let behaviour = {
            let mut s = lock(&state);
            s.datagrams.push(Datagram { from, bytes, at: Instant::now() });
            if context.is_some() && s.udp == UdpBehaviour::SilentOnce {
                std::mem::take(&mut s.udp)
            } else {
                s.udp.clone()
            }
        };
        let Some(context) = context else { continue };
        let answer = encap(LIST_IDENTITY, 0, 0, context, &identity);
        let (bytes, times) = match behaviour {
            UdpBehaviour::Silent | UdpBehaviour::SilentOnce => continue,
            UdpBehaviour::Late(wait) => {
                let socket = socket.clone();
                late.spawn(async move {
                    tokio::time::sleep(wait).await;
                    let _ = socket.send_to(&answer, from).await;
                });
                continue;
            }
            UdpBehaviour::Normal => (answer, 1),
            UdpBehaviour::Twice => (answer, 2),
            UdpBehaviour::Garbage(bytes) => (bytes, 1),
        };
        for _ in 0..times {
            let _ = socket.send_to(&bytes, from).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use tokio::net::TcpStream;

    use super::*;
    use crate::enip::EnipSim;
    use crate::wait::eventually;

    /// List Identity with this number as its sender context, which comes back in the answer.
    fn ask(number: u64) -> Vec<u8> {
        encap(LIST_IDENTITY, 0, 0, number.to_le_bytes(), &[])
    }

    struct Client(UdpSocket);

    impl Client {
        async fn new() -> Self {
            Self(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap())
        }

        async fn send(&self, sim: &EnipSim, datagram: &[u8]) {
            self.0.send_to(datagram, sim.addr()).await.unwrap();
        }

        async fn receive(&self) -> (SocketAddr, Vec<u8>) {
            let mut buffer = [0u8; 2048];
            let came = tokio::time::timeout(Duration::from_secs(30), self.0.recv_from(&mut buffer)).await;
            let (n, from) = came.expect("a datagram within 30 s").unwrap();
            (from, buffer[..n].to_vec())
        }

        /// The number of the question that the next answer belongs to.
        async fn answered(&self) -> u64 {
            let (_, answer) = self.receive().await;
            assert_eq!(answer[..2], LIST_IDENTITY.to_le_bytes(), "{answer:02x?}");
            u64::from_le_bytes(answer[12..20].try_into().unwrap())
        }
    }

    async fn drive() -> (EnipSim, Client) {
        (EnipSim::start(EnipOptions::default()).await.unwrap(), Client::new().await)
    }

    #[tokio::test]
    async fn a_question_is_answered_with_the_header_the_context_and_the_identity() {
        let (sim, client) = drive().await;
        client.send(&sim, &ask(0x0807_0605_0403_0201)).await;
        let (from, answer) = client.receive().await;
        assert_eq!(from, sim.addr(), "from the number of the TCP port");
        let [high, low] = sim.port().to_be_bytes();
        #[rustfmt::skip]
        let want = [
            0x63, 0, 53, 0, 0, 0, 0, 0, 0, 0, 0, 0,                   // command, length, session, status
            1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0,                       // context, options
            1, 0, 0x0C, 0, 47, 0, 1, 0,                               // one item, an identity of 47 bytes, version
            0, 2, high, low, 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0,    // where the device listens
            1, 0, 2, 0, 43, 0, 3, 11, 0x30, 0,                        // vendor, device type, product code, revision, status
            0xEE, 0xFF, 0xC0, 0,                                      // serial number
            13, b'P', b'o', b'w', b'e', b'r', b'F', b'l', b'e', b'x', b' ', b'5', b'2', b'5',
            3,                                                        // state
        ];
        assert_eq!(answer, want);
    }

    #[tokio::test]
    async fn only_list_identity_is_answered_and_every_datagram_is_kept() {
        let (sim, client) = drive().await;
        let started = Instant::now();
        let with = |at: usize, value: u8| {
            let mut datagram = ask(1);
            datagram[at] = value;
            datagram
        };
        let sent = [
            Vec::new(),
            b"who is there?".to_vec(),
            ask(1)[..23].to_vec(),
            [ask(1), vec![0]].concat(),
            with(2, 4),                                 // a length with nothing behind the header
            with(8, 1),                                 // a status
            with(20, 1),                                // an option
            encap(0x0004, 0, 0, [0; 8], &[]),           // List Services
            encap(0x0064, 0, 0, [0; 8], &[]),           // List Interfaces
            encap(0x0065, 0, 0, [0; 8], &[1, 0, 0, 0]), // Register Session
            encap(0x006F, 1, 0, [0; 8], &[0; 16]),      // SendRRData
            ask(2),
        ];
        for datagram in &sent {
            client.send(&sim, datagram).await;
        }
        assert_eq!(client.answered().await, 2, "the first answer is the one to the last datagram");
        let kept = sim.datagrams();
        assert_eq!(kept.iter().map(|d| d.bytes.clone()).collect::<Vec<_>>(), sent);
        assert!(kept.iter().all(|d| d.from == client.0.local_addr().unwrap()), "{kept:?}");
        assert!(kept.is_sorted_by_key(|d| d.at) && kept[0].at >= started);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_question_is_kept_before_its_answer_is_there() {
        let sim = EnipSim::start(EnipOptions::default()).await.unwrap();
        let client = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        for number in 1..=500 {
            client.send_to(&ask(number as u64), sim.addr()).unwrap();
            client.recv_from(&mut [0u8; 2048]).unwrap();
            assert_eq!(sim.datagrams().len(), number);
        }
    }

    #[cfg(not(target_os = "macos"))] // where 127.0.0.1 is the only loopback address
    #[tokio::test]
    async fn devices_beside_each_other_answer_on_one_number_each_for_itself() {
        let devices = [
            (Ipv4Addr::new(127, 0, 0, 2), EnipOptions::compact_logix()),
            (Ipv4Addr::new(127, 0, 0, 3), EnipOptions::control_logix_module()),
            (Ipv4Addr::new(127, 0, 0, 4), EnipOptions::default()),
        ];
        let sims = EnipSim::start_together(devices.clone()).await.unwrap();
        let client = Client::new().await;
        for (number, ((ip, who), sim)) in devices.iter().zip(&sims).enumerate() {
            let at = SocketAddrV4::new(*ip, sims[0].port());
            client.0.send_to(&ask(number as u64), at).await.unwrap();
            let (from, answer) = client.receive().await;
            assert_eq!((from, sim.addr()), (at.into(), at.into()));
            assert_eq!(answer, encap(LIST_IDENTITY, 0, 0, (number as u64).to_le_bytes(), &list_identity_body(who, at)));
            assert_eq!(sim.datagrams().len(), 1, "a device sees what is sent to it only");
        }
    }

    #[tokio::test]
    async fn a_connection_is_counted_when_it_is_opened_and_a_datagram_is_none() {
        let (sim, client) = drive().await;
        client.send(&sim, &ask(1)).await;
        assert_eq!(client.answered().await, 1);
        assert_eq!(sim.counters(), Default::default());
        let _one = TcpStream::connect(sim.addr()).await.unwrap();
        let _two = TcpStream::connect(sim.addr()).await.unwrap();
        eventually("both connections", 30, || sim.counters().connections == 2).await;
        assert_eq!(sim.counters().sessions, 0);
        assert_eq!(sim.datagrams().len(), 1);
    }

    #[tokio::test]
    async fn a_question_to_a_silent_device_is_kept_and_not_answered() {
        let (sim, client) = drive().await;
        sim.set_udp_behaviour(UdpBehaviour::Silent);
        client.send(&sim, &ask(1)).await;
        client.send(&sim, &ask(2)).await;
        eventually("both questions", 30, || sim.datagrams().len() == 2).await;
        sim.set_udp_behaviour(UdpBehaviour::Normal);
        client.send(&sim, &ask(3)).await;
        assert_eq!(client.answered().await, 3);
    }

    #[tokio::test]
    async fn a_device_that_is_silent_once_answers_from_the_second_question_on() {
        let (sim, client) = drive().await;
        sim.set_udp_behaviour(UdpBehaviour::SilentOnce);
        client.send(&sim, b"no question").await;
        for number in 1..=3 {
            client.send(&sim, &ask(number)).await;
        }
        assert_eq!([client.answered().await, client.answered().await], [2, 3]);
    }

    #[tokio::test]
    async fn an_answer_can_come_twice() {
        let (sim, client) = drive().await;
        sim.set_udp_behaviour(UdpBehaviour::Twice);
        client.send(&sim, &ask(1)).await;
        assert_eq!(client.receive().await, client.receive().await);
        sim.set_udp_behaviour(UdpBehaviour::Normal);
        client.send(&sim, &ask(2)).await;
        assert_eq!(client.answered().await, 2, "twice, not three times");
    }

    #[tokio::test]
    async fn garbage_is_the_answer_to_a_question_only() {
        let (sim, client) = drive().await;
        sim.set_udp_behaviour(UdpBehaviour::Garbage(b"c".to_vec()));
        client.send(&sim, b"no question").await;
        client.send(&sim, &ask(1)).await;
        assert_eq!(client.receive().await, (sim.addr(), b"c".to_vec()));
        sim.set_udp_behaviour(UdpBehaviour::Normal);
        client.send(&sim, &ask(2)).await;
        assert_eq!(client.answered().await, 2);
    }

    #[tokio::test]
    async fn a_late_answer_takes_its_time_and_holds_up_no_other() {
        let (sim, client) = drive().await;
        let wait = Duration::from_millis(50);
        sim.set_udp_behaviour(UdpBehaviour::Late(wait));
        client.send(&sim, &ask(1)).await;
        assert_eq!(client.answered().await, 1);
        assert!(sim.datagrams()[0].at.elapsed() >= wait);
        sim.set_udp_behaviour(UdpBehaviour::Late(Duration::from_secs(3600)));
        client.send(&sim, &ask(2)).await;
        eventually("the question", 30, || sim.datagrams().len() == 2).await;
        sim.set_udp_behaviour(UdpBehaviour::Normal);
        client.send(&sim, &ask(3)).await;
        assert_eq!(client.answered().await, 3);
    }

    /// Windows tells the device of the answer that nobody took, as an error of its next receive. Elsewhere it hears nothing.
    #[tokio::test]
    async fn a_client_that_has_gone_does_not_end_the_device() {
        let (sim, client) = drive().await;
        let gone = Client::new().await;
        gone.send(&sim, &ask(1)).await;
        drop(gone); // the device runs on the thread of this test, so it has not read the question yet
        eventually("the question", 30, || sim.datagrams().len() == 1).await;
        for number in 2..=3 {
            client.send(&sim, &ask(number)).await;
            assert_eq!(client.answered().await, number);
        }
    }

    #[tokio::test]
    async fn a_device_that_is_dropped_gives_its_number_back_also_with_an_answer_still_to_come() {
        let (sim, client) = drive().await;
        sim.set_udp_behaviour(UdpBehaviour::Late(Duration::from_secs(3600)));
        client.send(&sim, &ask(1)).await;
        eventually("the question", 30, || sim.datagrams().len() == 1).await;
        let at = sim.addr();
        drop(sim);
        eventually("the number to be free over TCP", 30, || std::net::TcpListener::bind(at).is_ok()).await;
        eventually("the number to be free over UDP", 30, || std::net::UdpSocket::bind(at).is_ok()).await;
    }
}
