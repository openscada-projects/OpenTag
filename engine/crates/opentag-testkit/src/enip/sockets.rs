//! The two sockets of a device: TCP and UDP on one number, as a real one has both on 44818.

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};

use tokio::net::{TcpListener, UdpSocket};

pub(super) struct Sockets {
    pub at: SocketAddrV4,
    pub tcp: TcpListener,
    pub udp: UdpSocket,
}

/// The sockets of a device at each of these addresses, all on the first of `numbers` that is free everywhere.
pub(super) async fn listen(
    ips: &[Ipv4Addr],
    numbers: impl IntoIterator<Item = io::Result<u16>>,
) -> io::Result<Vec<Sockets>> {
    if let Some(ip) = ips.iter().find(|ip| !ip.is_loopback()) {
        let text = format!("{ip} is not a loopback address: a simulator is there for this computer only");
        return Err(io::Error::new(io::ErrorKind::InvalidInput, text));
    }
    let mut refused = io::Error::other("no number to listen on");
    for number in numbers {
        match bind(ips, number?).await {
            Ok(sockets) => return Ok(sockets),
            Err(e) => refused = e,
        }
    }
    Err(refused)
}

async fn bind(ips: &[Ipv4Addr], number: u16) -> io::Result<Vec<Sockets>> {
    let mut sockets = Vec::with_capacity(ips.len());
    for ip in ips {
        let at = SocketAddrV4::new(*ip, number);
        sockets.push(Sockets { at, tcp: TcpListener::bind(at).await?, udp: UdpSocket::bind(at).await? });
    }
    Ok(sockets)
}

/// Numbers that the system finds free, asked for TCP and for UDP in turn. One that is free for the first can be taken for the
/// other, and Windows can keep whole ranges of numbers from one of the two: asking for that one leads out of the range.
pub(super) fn free_numbers(ip: Ipv4Addr) -> impl Iterator<Item = io::Result<u16>> {
    (0..100).map(move |turn| {
        let found = if turn % 2 == 0 {
            std::net::TcpListener::bind((ip, 0))?.local_addr()?
        } else {
            std::net::UdpSocket::bind((ip, 0))?.local_addr()?
        };
        Ok(found.port())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: Ipv4Addr = Ipv4Addr::LOCALHOST;

    #[tokio::test]
    async fn a_number_that_is_taken_over_tcp_or_over_udp_is_passed_over() {
        let tcp = TcpListener::bind((HERE, 0)).await.unwrap();
        let udp = UdpSocket::bind((HERE, 0)).await.unwrap();
        let taken = [tcp.local_addr().unwrap().port(), udp.local_addr().unwrap().port()];
        for number in taken {
            assert!(listen(&[HERE], [Ok(number)]).await.is_err(), "{number} is taken");
        }
        let numbers = taken.into_iter().map(Ok).chain(free_numbers(HERE));
        let found = &listen(&[HERE], numbers).await.unwrap()[0];
        assert!(!taken.contains(&found.at.port()), "{} is one of {taken:?}", found.at);
        assert_eq!(found.tcp.local_addr().unwrap(), found.at.into());
        assert_eq!(found.udp.local_addr().unwrap(), found.at.into());
    }

    #[cfg(not(target_os = "macos"))] // where 127.0.0.1 is the only loopback address
    #[tokio::test]
    async fn a_number_has_to_be_free_at_every_address() {
        let ips = [Ipv4Addr::new(127, 0, 0, 2), Ipv4Addr::new(127, 0, 0, 3)];
        let other = UdpSocket::bind((ips[1], 0)).await.unwrap();
        let taken = other.local_addr().unwrap().port();
        let found = listen(&ips, std::iter::once(Ok(taken)).chain(free_numbers(ips[0]))).await.unwrap();
        let number = found[0].at.port();
        assert_ne!(number, taken);
        assert_eq!(found.iter().map(|s| s.at).collect::<Vec<_>>(), ips.map(|ip| SocketAddrV4::new(ip, number)));
    }

    #[tokio::test]
    async fn nothing_listens_beyond_this_computer() {
        for ip in [Ipv4Addr::UNSPECIFIED, Ipv4Addr::new(192, 0, 2, 1)] {
            let refused = listen(&[HERE, ip], free_numbers(HERE)).await.err().expect("not a loopback address");
            assert_eq!(refused.kind(), io::ErrorKind::InvalidInput, "{refused}");
        }
    }
}
