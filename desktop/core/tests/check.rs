//! The check of an engine against a server that answers as one does, and counts what it is asked. The engine proper is asked in
//! `engine.rs`.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

use opentag_desktop_core::check::{Checker, Health};

/// A server with these answers: the path, with a space and the token when only that token gets it, the status, the body.
struct Server {
    address: String,
    requests: Arc<AtomicUsize>,
    connections: Arc<AtomicUsize>,
}

type Answers = &'static [(&'static str, u16, &'static str)];

fn serve(answers: Answers) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (requests, connections) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let server = Server { address, requests: requests.clone(), connections: connections.clone() };
    thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            connections.fetch_add(1, Ordering::SeqCst);
            let requests = requests.clone();
            thread::spawn(move || while answer(&stream, answers, &requests).is_some() {});
        }
    });
    server
}

fn answer(stream: &TcpStream, answers: Answers, requests: &AtomicUsize) -> Option<()> {
    let mut lines = BufReader::new(stream).lines().map_while(Result::ok).take_while(|line| !line.is_empty());
    let path = lines.next()?.split(' ').nth(1)?.to_owned();
    let token = lines.filter_map(|l| l.strip_prefix("authorization: Bearer ").map(str::to_owned)).last();
    requests.fetch_add(1, Ordering::SeqCst);
    let with_token = format!("{path} {}", token.unwrap_or_default());
    let found = answers.iter().find(|(for_, ..)| *for_ == path || *for_ == with_token);
    let (status, body) = found.map_or((401, "{}"), |(_, status, body)| (*status, *body));
    let head = format!("HTTP/1.1 {status} X\r\nLocation: /health\r\nContent-Length: {}\r\n\r\n", body.len());
    (&*stream).write_all((head + body).as_bytes()).ok()
}

const FINE: &str =
    r#"{"status":"ok","version":"1.1.0","instance":"plant-a","devices":{"ok":3,"offline":0,"demoted":0}}"#;
const ILL: &str =
    r#"{"status":"degraded","version":"1.1.0","instance":"plant-a","devices":{"ok":3,"offline":1,"demoted":2}}"#;
const ALICE: &str = r#"{"name":"alice","role":"admin","open":false}"#;

#[test]
fn a_check_says_how_the_engine_is_and_who_one_is_there() {
    let server = serve(&[("/health", 200, FINE), ("/api/v1/whoami good", 200, ALICE)]);
    let checker = Checker::default();
    let check = |token| {
        let check = checker.check(&server.address, token);
        (check.health, check.text)
    };
    let (health, text) = check(Some("good"));
    assert_eq!(health, Health::Fine);
    assert_eq!(text, "plant-a 1.1.0 · all 3 devices answer · signed in as alice (admin)");
    assert_eq!(server.requests.load(Ordering::SeqCst), 2);
    for (token, why) in [(Some("bad"), "it does not take the token"), (None, "it needs a token")] {
        let (health, text) = check(token);
        assert!(health == Health::Attention && text.ends_with(why), "{text}");
    }
    assert_eq!(server.requests.load(Ordering::SeqCst), 6);
    assert_eq!(server.connections.load(Ordering::SeqCst), 1, "one connection is kept");
}

#[test]
fn devices_that_do_not_answer_want_attention() {
    let server = serve(&[("/health", 200, ILL), ("/api/v1/whoami", 200, r#"{"open":true,"role":"viewer"}"#)]);
    let check = Checker::default().check(&server.address, None);
    assert_eq!(check.health, Health::Attention);
    let text = "plant-a 1.1.0 · 3 of 6 devices answer · degraded · no token is set on the engine: read-only";
    assert_eq!(check.text, text);
}

#[test]
fn what_is_no_engine_is_called_that() {
    let foreign = serve(&[("/health", 200, "<h1>It works!</h1>")]);
    let moved = serve(&[("/health", 302, FINE)]);
    for server in [foreign, moved] {
        let check = Checker::default().check(&server.address, Some("secret"));
        assert!(check.health == Health::Down && check.text.contains("no opentag engine"), "{}", check.text);
        assert_eq!(server.requests.load(Ordering::SeqCst), 1, "it does not get the token");
    }
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let check = Checker::default().check(&format!("http://{free}"), None);
    assert!(check.health == Health::Down && check.text.starts_with("No answer"), "{}", check.text);
}
