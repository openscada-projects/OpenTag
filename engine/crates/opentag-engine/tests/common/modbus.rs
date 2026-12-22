//! A Modbus TCP client of raw frames for the tests of the Modbus server: what is on the wire, not what a library makes of it.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

pub struct Client {
    stream: TcpStream,
    transaction: u16,
}

impl Client {
    /// Connect as soon as the server listens: the API of a node is ready a moment before its servers.
    pub fn connect(port: u16) -> Client {
        let t = Instant::now();
        loop {
            match TcpStream::connect(("127.0.0.1", port)) {
                Ok(stream) => {
                    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                    return Client { stream, transaction: 0 };
                }
                Err(e) => assert!(t.elapsed() < Duration::from_secs(30), "no Modbus server on {port}: {e}"),
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// One request to unit 1: the PDU in, the PDU of the answer out.
    pub fn ask(&mut self, pdu: &[u8]) -> Vec<u8> {
        self.transaction += 1;
        let [id_high, id_low] = self.transaction.to_be_bytes();
        let [length_high, length_low] = (pdu.len() as u16 + 1).to_be_bytes();
        self.stream.write_all(&[&[id_high, id_low, 0, 0, length_high, length_low, 1], pdu].concat()).unwrap();
        let mut head = [0u8; 7];
        self.stream.read_exact(&mut head).unwrap();
        assert_eq!(head[..2], [id_high, id_low], "the answer to this request");
        let mut body = vec![0u8; usize::from(u16::from_be_bytes([head[4], head[5]])) - 1];
        self.stream.read_exact(&mut body).unwrap();
        body
    }
}
