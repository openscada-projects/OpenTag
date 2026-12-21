//! A small MQTT 3.1.1 broker for the tests: accepts connections, answers CONNECT, PINGREQ and QoS 0 and 1 publishes,
//! and records what was published. It exists so a test needs no broker installed (and runs the same on Windows).
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct Published {
    pub client_id: String,
    pub topic: String,
    pub payload: Vec<u8>,
    pub qos: u8,
    pub retain: bool,
}

pub struct MiniBroker {
    pub port: u16,
    pub log: Arc<Mutex<Vec<Published>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

fn read_packet(s: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut b0 = [0u8; 1];
    s.read_exact(&mut b0)?;
    let (mut len, mut mult) = (0usize, 1usize);
    loop {
        let mut b = [0u8; 1];
        s.read_exact(&mut b)?;
        len += (b[0] & 0x7f) as usize * mult;
        if b[0] & 0x80 == 0 {
            break;
        }
        mult *= 128;
    }
    let mut body = vec![0u8; len];
    s.read_exact(&mut body)?;
    Ok((b0[0], body))
}

fn serve(mut s: TcpStream, log: Arc<Mutex<Vec<Published>>>, stop: Arc<std::sync::atomic::AtomicBool>) {
    let _ = s.set_read_timeout(Some(Duration::from_millis(200)));
    let mut client_id = String::new();
    loop {
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let (b0, body) = match read_packet(&mut s) {
            Ok(p) => p,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
            Err(_) => return,
        };
        match b0 >> 4 {
            1 => {
                // CONNECT: protocol name, level, flags, keep-alive, client id
                let n = u16::from_be_bytes([body[0], body[1]]) as usize;
                let at = 2 + n + 1 + 1 + 2;
                let idn = u16::from_be_bytes([body[at], body[at + 1]]) as usize;
                client_id = String::from_utf8_lossy(&body[at + 2..at + 2 + idn]).to_string();
                let _ = s.write_all(&[0x20, 0x02, 0x00, 0x00]);
            }
            3 => {
                let qos = (b0 >> 1) & 3;
                let tn = u16::from_be_bytes([body[0], body[1]]) as usize;
                let topic = String::from_utf8_lossy(&body[2..2 + tn]).to_string();
                let mut at = 2 + tn;
                if qos > 0 {
                    let _ = s.write_all(&[0x40, 0x02, body[at], body[at + 1]]);
                    at += 2;
                }
                log.lock().unwrap().push(Published {
                    client_id: client_id.clone(),
                    topic,
                    payload: body[at..].to_vec(),
                    qos,
                    retain: b0 & 1 == 1,
                });
            }
            12 => {
                let _ = s.write_all(&[0xd0, 0x00]);
            }
            14 => return,
            _ => {}
        }
    }
}

impl MiniBroker {
    /// Listen on `port` (0: any free one).
    pub fn start(port: u16) -> MiniBroker {
        let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind the test broker");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (l2, s2) = (log.clone(), stop.clone());
        std::thread::spawn(move || {
            while !s2.load(std::sync::atomic::Ordering::SeqCst) {
                match listener.accept() {
                    Ok((conn, _)) => {
                        let _ = conn.set_nonblocking(false);
                        let (l, s) = (l2.clone(), s2.clone());
                        std::thread::spawn(move || serve(conn, l, s));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
        MiniBroker { port, log, stop }
    }

    pub fn published(&self) -> Vec<Published> {
        self.log.lock().unwrap().clone()
    }
}

impl Drop for MiniBroker {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}
