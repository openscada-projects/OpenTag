//! An engine that another program starts, watches and stops: `opentag-engine run --child`, and the other end of it.
//!
//! - The parent [`launch`]es it with the secret of its API in [`SECRET_ENV`]. It listens on 127.0.0.1 only.
//! - It writes one [`Line`] of JSON to its standard output: that it is ready, and on which port, or why it is not.
//! - It runs until its standard input closes. The parent closes it to stop the engine, and the operating system closes it when
//!   the parent ends, however it ends. An engine does not outlive the program that started it, and no signal is needed, so it
//!   is the same on Windows and Linux.
//! - Its log goes to a file. What a crash writes to the standard error is in [`End::text`].
//!
//! Nothing here waits: the parent is told the [`News`], and it can stop an engine that is not ready yet.

use std::ffi::OsStr;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::sync::lock;

/// Where a child engine finds the secret its parent signs in with: the session of an admin called `desktop`, which goes with each request
/// as the header `X-OpenTag-Session` and does not expire (RFC 0005 section 9). It is on no disk, and each start of the parent has a new
/// one.
pub const SECRET_ENV: &str = "OPENTAG_APP_SECRET";

/// How long a child engine may take to stop. One that takes longer ends itself, because there may be nobody left to do it.
pub const STOP_LIMIT: Duration = Duration::from_secs(20);

/// The line an engine writes when it is ready or cannot start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Line {
    /// The configuration is loaded, the devices are polled and the API answers on 127.0.0.1.
    Ready {
        port: u16,
        version: String,
    },
    Failed(Failed),
}

/// Why there is no engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    pub reason: Reason,
    /// For the person in front of it.
    pub message: String,
}

impl Failed {
    pub fn new(reason: Reason, message: impl Into<String>) -> Self {
        Self { reason, message: message.into() }
    }
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failed {}

/// What the parent can do about it depends on this. The names are those of `api.bind_failed` in the log (D-079).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The configuration cannot be used: trying again changes nothing.
    Config,
    /// Another program has the port.
    InUse,
    PermissionDenied,
    AddressUnavailable,
    BadAddress,
    /// Another engine works on the same outbox.
    FolderInUse,
    /// The program could not be started at all.
    NotStarted,
    /// It was not ready in the time its parent gave it.
    Silent,
    /// It ended without a word.
    Ended,
    Io,
    /// A reason this program does not know yet.
    #[serde(other)]
    Other,
}

impl Reason {
    /// Its name in the line of the engine and in the log.
    pub fn name(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::InUse => "in_use",
            Self::PermissionDenied => "permission_denied",
            Self::AddressUnavailable => "address_unavailable",
            Self::BadAddress => "bad_address",
            Self::FolderInUse => "folder_in_use",
            Self::NotStarted => "not_started",
            Self::Silent => "silent",
            Self::Ended => "ended",
            Self::Io => "io",
            Self::Other => "other",
        }
    }
}

// ------------------------------------------------------------------------------------------------------ the engine's end

/// Write the line to the standard output, where the parent reads it.
pub fn say(line: &Line) -> io::Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, line)?;
    out.write_all(b"\n")?;
    out.flush()
}

/// Call `stop` when the parent closes the standard input or is gone.
pub fn when_parent_leaves(stop: impl FnOnce() + Send + 'static) {
    thread::spawn(move || {
        // what the parent writes means nothing; an error is an input that is no more
        let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
        stop();
    });
}

/// 256 random bits from the operating system, as hexadecimal digits.
pub fn new_secret() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

// ------------------------------------------------------------------------------------------------------ the parent's end

/// How to start an engine.
#[derive(Debug, Clone, Copy)]
pub struct Spec<'a> {
    pub program: &'a Path,
    /// The folder with `project.json` and `node.yaml`.
    pub config: &'a Path,
    /// Its working directory: where the relative paths of `node.yaml` begin.
    pub folder: &'a Path,
    pub log: &'a Path,
    /// The port of its API: 0 is one that is free, `None` the one in `node.yaml`.
    pub port: Option<u16>,
    /// From [`new_secret`]; the engine finds it in [`SECRET_ENV`].
    pub secret: &'a str,
}

/// How an engine ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct End {
    /// It stopped by itself and said that all was well.
    pub clean: bool,
    /// `exit status: 101`, and what it wrote to the standard error last.
    pub text: String,
}

/// What the parent is told: what the engine says, if it says anything, and then that it has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    Said(Line),
    /// The last news there is. Its files are closed and its port is free.
    Ended(End),
}

/// An engine that was started. Dropping it asks the engine to stop.
pub struct Engine {
    process: Arc<Mutex<Child>>,
    /// The engine runs as long as this is open.
    stdin: Option<ChildStdin>,
}

/// Start an engine. `news` is called on a thread that does nothing else.
pub fn launch(spec: Spec, news: impl Fn(News) + Send + 'static) -> Result<Engine, Failed> {
    let mut command = command(spec.program);
    command.args(["run", "--child", "--config"]).arg(spec.config).arg("--log-file").arg(spec.log);
    if let Some(port) = spec.port {
        command.arg("--api-port").arg(port.to_string());
    }
    command.current_dir(spec.folder).env(SECRET_ENV, spec.secret);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let not_started =
        |e: io::Error| Failed::new(Reason::NotStarted, format!("cannot start {}: {e}", spec.program.display()));
    let mut child = command.spawn().map_err(not_started)?;

    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let process = Arc::new(Mutex::new(child));
    let watched = process.clone();
    thread::spawn(move || watch(&watched, stdout, stderr, news));
    Ok(Engine { process, stdin })
}

impl Engine {
    pub fn pid(&self) -> u32 {
        lock(&self.process).id()
    }

    /// Ask the engine to stop. Its end is the last of the [`News`].
    pub fn ask_to_stop(&mut self) {
        self.stdin = None;
    }

    /// End an engine that does not stop when it is asked to. Its outbox is a database, which survives that.
    pub fn kill(&self) {
        let _ = lock(&self.process).kill(); // it fails for one that has ended
    }
}

/// Hear what the engine says until it says no more, which is when it ends.
fn watch(process: &Mutex<Child>, stdout: Option<ChildStdout>, stderr: Option<ChildStderr>, news: impl Fn(News)) {
    let last_words = thread::spawn(move || stderr.map(last_words).unwrap_or_default());
    if let Some(out) = stdout {
        for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
            if let Ok(line) = serde_json::from_slice(&line) {
                news(News::Said(line));
            }
        }
    }
    let status = reap(process);
    let words = last_words.join().unwrap_or_default();
    let (clean, status) = status.map_or_else(|e| (false, e.to_string()), |s| (s.success(), s.to_string()));
    let text = if words.is_empty() { status } else { format!("{status}: {words}") };
    news(News::Ended(End { clean, text }));
}

/// The status of a child that has closed its output. It is not waited for with the lock held, so that one that hangs at the
/// very end can still be killed.
fn reap(process: &Mutex<Child>) -> io::Result<ExitStatus> {
    loop {
        if let Some(status) = lock(process).try_wait()? {
            return Ok(status);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// The last lines of what a program writes there, at most about 4,000 bytes.
fn last_words(mut stderr: impl Read) -> String {
    const KEPT: usize = 4000;
    let (mut kept, mut piece) = (Vec::new(), [0; 1024]);
    while let Ok(n @ 1..) = stderr.read(&mut piece) {
        kept.extend_from_slice(&piece[..n]);
        if kept.len() > 2 * KEPT {
            kept.drain(..kept.len() - KEPT);
        }
    }
    let from = kept.len().saturating_sub(KEPT);
    String::from_utf8_lossy(&kept[from..]).trim().to_owned()
}

/// A command that opens no window: Windows would show a console for a program that has none of its own.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    without_console(&mut command);
    command
}

#[cfg(windows)]
fn without_console(command: &mut Command) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::os::windows::process::CommandExt::creation_flags(command, CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn without_console(_: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lines_are_the_contract_between_an_engine_and_its_parent() {
        let ready = Line::Ready { port: 8765, version: "1.1.0".into() };
        let failed = Line::Failed(Failed::new(Reason::InUse, "cannot bind"));
        for (line, text) in [
            (ready, r#"{"event":"ready","port":8765,"version":"1.1.0"}"#),
            (failed, r#"{"event":"failed","reason":"in_use","message":"cannot bind"}"#),
        ] {
            assert_eq!(serde_json::to_string(&line).unwrap(), text);
            assert_eq!(serde_json::from_str::<Line>(text).unwrap(), line);
        }
        use Reason::*;
        for reason in [
            Config,
            InUse,
            PermissionDenied,
            AddressUnavailable,
            BadAddress,
            FolderInUse,
            NotStarted,
            Silent,
            Ended,
            Io,
            Other,
        ] {
            assert_eq!(serde_json::to_value(reason).unwrap(), reason.name());
        }
        // the engine beside the app can be newer than the app
        let later = r#"{"event":"failed","reason":"licence_eaten","message":"by the dog","since":3}"#;
        let line: Line = serde_json::from_str(later).unwrap();
        assert_eq!(line, Line::Failed(Failed::new(Reason::Other, "by the dog")));
    }

    #[test]
    fn a_secret_is_256_bits_that_nobody_had_before() {
        let (a, b) = (new_secret().unwrap(), new_secret().unwrap());
        assert!(a.len() == 64 && a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn the_last_words_are_short() {
        assert_eq!(last_words("\n  thread 'main' panicked\n".as_bytes()), "thread 'main' panicked");
        let long = format!("{}the end\n", "a line\n".repeat(5000));
        let kept = last_words(long.as_bytes());
        assert!(kept.len() <= 4000 && kept.ends_with("a line\nthe end"), "{}", kept.len());
    }
}
