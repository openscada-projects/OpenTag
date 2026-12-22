//! An app in a folder of its own.
#![allow(dead_code)] // each test program uses a part of it

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{env, thread};

use opentag_desktop_core::engine::{Phase, Status};
use opentag_desktop_core::secrets::Memory;
use opentag_desktop_core::{App, Paths};

pub struct Run {
    pub app: App,
    pub dir: tempfile::TempDir,
}

/// `cargo test` builds the examples. `cargo test --test <name>` does not.
pub fn fake_engine() -> PathBuf {
    let program = env::current_exe()
        .unwrap()
        .with_file_name("../examples/fake_engine")
        .with_extension(env::consts::EXE_EXTENSION);
    assert!(program.is_file(), "first: cargo build -p opentag-desktop-core --examples");
    program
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
