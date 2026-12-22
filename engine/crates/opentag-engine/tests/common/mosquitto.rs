//! A real Mosquitto for the tests that need a broker that is not ours: the program of the machine (`OPENTAG_TEST_MOSQUITTO` names
//! it, else the `PATH`), on a port of the loopback, with its files in a directory of the test.

use std::io::ErrorKind;
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// For the tests that measure the machine, each with a broker and an engine of its own: one at a time, whatever
/// `--test-threads` says.
pub fn one_at_a_time() -> MutexGuard<'static, ()> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Mosquitto {
    pub port: u16,
    exe: PathBuf,
    dir: PathBuf,
    child: Option<Child>,
}

impl Mosquitto {
    /// The program; `None` when the machine has none.
    pub fn find() -> Option<PathBuf> {
        let name = std::env::var("OPENTAG_TEST_MOSQUITTO").unwrap_or_else(|_| "mosquitto".into());
        let path = Path::new(&name);
        if path.components().count() > 1 {
            return path.is_file().then(|| path.to_path_buf());
        }
        std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(path)).find(|p| p.is_file())
    }

    /// Start it on `port`; `settings` are lines for its configuration besides the listener. `dir` becomes its own, with a folder
    /// `db` it may write to.
    pub fn start(exe: &Path, port: u16, dir: &Path, settings: &str) -> Mosquitto {
        std::fs::create_dir_all(dir.join("db")).unwrap();
        // Mosquitto started as root drops to its own user before it writes its queues at SIGTERM: without room to write, it
        // loses them ("Error: Permission denied" in its log) and a check that every message arrives fails for the broker's sake
        std::fs::set_permissions(dir.join("db"), PermissionsExt::from_mode(0o777)).unwrap();
        std::fs::write(
            dir.join("mosquitto.conf"),
            format!("listener {port} 127.0.0.1\nallow_anonymous true\n{settings}"),
        )
        .unwrap();
        // a private copy of the program: a distribution may confine `/usr/sbin/mosquitto` by its path to its own directories, and
        // then it cannot open the configuration the test wrote in a temporary one (the Ubuntu runner of the GitHub CI answered
        // "Unable to open config file" for a file that was there). A copy elsewhere is the same program under no profile.
        let private = dir.join("mosquitto-test-copy");
        let exe = std::fs::copy(exe, &private).map(|_| private).unwrap_or_else(|_| exe.to_path_buf());
        let mut broker = Mosquitto { port, exe, dir: dir.to_path_buf(), child: None };
        broker.up();
        broker
    }

    /// Start it again, with the files it had.
    pub fn up(&mut self) {
        // its own words go to a file, so that a failed start says why
        let log = std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join("mosquitto.log")).unwrap();
        let mut program = Command::new(&self.exe);
        program.arg("-c").arg(self.dir.join("mosquitto.conf")).stdout(log.try_clone().unwrap()).stderr(log);
        // "Text file busy": another thread forked while this one had the private copy open for writing; it lets go in a moment
        let mut tries = 0;
        self.child = Some(loop {
            match program.spawn() {
                Err(e) if e.kind() == ErrorKind::ExecutableFileBusy && tries < 100 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => break other.expect("start mosquitto"),
            }
        });
        let t = Instant::now();
        while TcpStream::connect(("127.0.0.1", self.port)).is_err() {
            assert!(
                t.elapsed() < Duration::from_secs(10),
                "the broker did not start on port {} with the files in {}; its output:\n{}",
                self.port,
                self.dir.display(),
                self.log()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("mosquitto.log")).unwrap_or_else(|e| format!("(no log: {e})"))
    }

    /// SIGTERM: it disconnects everybody and writes its queues to disk, like a service restart.
    pub fn terminate(&mut self) {
        let Some(mut c) = self.child.take() else { return };
        let _ = Command::new("kill").arg("-TERM").arg(c.id().to_string()).status();
        let t = Instant::now();
        while c.try_wait().ok().flatten().is_none() {
            if t.elapsed() > Duration::from_secs(15) {
                let _ = c.kill();
                let _ = c.wait();
                panic!("mosquitto did not stop on SIGTERM");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// SIGKILL: a crash.
    pub fn kill(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for Mosquitto {
    fn drop(&mut self) {
        self.kill();
    }
}
