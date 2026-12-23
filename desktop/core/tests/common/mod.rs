//! An app in a folder of its own.
#![allow(dead_code)] // each test program uses a part of it

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{env, thread};

use opentag_desktop_core::engine::{Phase, Status};
use opentag_desktop_core::secrets::Memory;
use opentag_desktop_core::{App, Paths};

pub struct Run {
    pub app: App,
    pub dir: tempfile::TempDir,
}

/// `cargo test` builds the examples. `cargo test --test <name>` does not. They are in a folder above this program; how far above
/// depends on the version of Cargo.
pub fn fake_engine() -> PathBuf {
    let name = format!("examples/fake_engine{}", env::consts::EXE_SUFFIX);
    let tests = env::current_exe().unwrap();
    let program = tests.ancestors().map(|folder| folder.join(&name)).find(|program| program.is_file());
    program.expect("first: cargo build -p opentag-desktop-core --examples")
}

pub fn app_in(dir: &Path, engine: Option<PathBuf>) -> App {
    let paths = Paths { config: dir.join("config"), data: dir.join("data"), config_home: dir.join("home"), engine };
    App::new(paths, Box::<Memory>::default(), || ())
}

impl Run {
    pub fn new(engine: Option<PathBuf>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self { app: app_in(dir.path(), engine), dir }
    }

    pub fn status(&self) -> Status {
        self.app.state().engine.unwrap()
    }

    pub fn until(&self, phase: Phase) -> Status {
        until(&format!("{phase:?}"), || Some(self.status()).filter(|status| status.phase == phase))
    }
}

/// The app goes, and its engine with it.
impl Drop for Run {
    fn drop(&mut self) {
        self.app.quit();
    }
}

/// Wait for something that happens on another thread.
pub fn until<T>(what: &str, look: impl Fn() -> Option<T>) -> T {
    let since = Instant::now();
    loop {
        if let Some(seen) = look() {
            return seen;
        }
        assert!(since.elapsed() < Duration::from_secs(30), "waited too long: {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// A server with these answers: the path, with a space and the token when only that token gets it, the status, the body.
pub struct Server {
    pub address: String,
    pub requests: Arc<AtomicUsize>,
    pub connections: Arc<AtomicUsize>,
}

pub type Answers = &'static [(&'static str, u16, &'static str)];

pub fn serve(answers: Answers) -> Server {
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

pub const FINE: &str =
    r#"{"status":"ok","version":"1.1.0","instance":"plant-a","devices":{"ok":3,"offline":0,"demoted":0}}"#;
