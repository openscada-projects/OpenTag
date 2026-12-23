//! One app for each person. Two of them would write the same files and start the same engine twice.
//!
//! The first one holds a lock. It writes a port on 127.0.0.1 and a secret into a file that only this person can read. One that
//! is started later finds them there, asks the first to show itself, and ends.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{fs, thread};

use opentag_shared::lock::FileLock;
use opentag_shared::sync::lock;
use opentag_shared::{child, files};

/// How long a later app waits for the first one, which may just have begun or be about to end.
const PATIENCE: Duration = Duration::from_secs(10);
/// How long one of them may take over a line.
const LINE_LIMIT: Duration = Duration::from_secs(2);

/// Being the first. The operating system takes the lock back when the app ends, however it ends.
pub struct First {
    lock: FileLock,
    listener: TcpListener,
    secret: String,
}

pub enum Claim {
    First(First),
    /// There is one, and it was asked to show itself if that was wanted.
    Later,
}

/// Be the app of the person whose files are in `folder`, or find the one there is.
pub fn claim(folder: &Path, show: bool) -> io::Result<Claim> {
    let (lock, door) = (folder.join("app.lock"), folder.join("app.door"));
    let since = Instant::now();
    loop {
        if let Some(lock) = FileLock::take(&lock)? {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            let secret = child::new_secret()?;
            files::replace_private(&door, format!("{} {secret}\n", listener.local_addr()?.port()))?;
            return Ok(Claim::First(First { lock, listener, secret }));
        }
        if !show || knock(&door).is_ok() {
            return Ok(Claim::Later);
        }
        if since.elapsed() > PATIENCE {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "opentag runs already and does not answer"));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn knock(door: &Path) -> io::Result<()> {
    let text = fs::read_to_string(door)?;
    let (port, secret) = text.trim().split_once(' ').ok_or(io::ErrorKind::InvalidData)?;
    let port: u16 = port.parse().map_err(|_| io::ErrorKind::InvalidData)?;
    let mut stream = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), LINE_LIMIT)?;
    stream.set_read_timeout(Some(LINE_LIMIT))?;
    writeln!(stream, "{secret}")?;
    // another program may have the port of an app that is gone
    if line(&stream)? == "shown" {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

fn line(stream: &TcpStream) -> io::Result<String> {
    let mut line = String::new();
    BufReader::new(stream.take(100)).read_line(&mut line)?;
    Ok(line.trim_end().to_owned())
}

impl First {
    /// Answer the later ones from now on, before there is anything to show.
    pub fn listen(self) -> Front {
        let front = Front::default();
        let asks = front.clone();
        thread::spawn(move || {
            let _lock = self.lock; // named, or it would not come along into the thread
            for stream in self.listener.incoming() {
                let asked = stream.and_then(|stream| {
                    stream.set_read_timeout(Some(LINE_LIMIT))?;
                    Ok((line(&stream)? == self.secret, stream))
                });
                match asked {
                    Ok((true, mut stream)) if asks.ask() => drop(writeln!(stream, "shown")),
                    Ok(_) => {} // the end is near, or it is somebody else on this computer
                    Err(_) => thread::sleep(Duration::from_millis(10)),
                }
            }
        });
        front
    }
}

/// What the later apps are shown. The desktop can take half a minute to load (GTK waits 25 s for a portal that does not come up),
/// and somebody who starts the app again meanwhile is told yes at once: the window comes when there is one.
#[derive(Clone, Default)]
pub struct Front(Arc<Mutex<Shows>>);

#[derive(Default)]
struct Shows {
    show: Option<Box<dyn Fn() -> bool + Send>>,
    asked: bool,
}

impl Front {
    /// Call `show` whenever a later app asks for it. It answers false when this app is about to end: the later one waits for
    /// that, and is the first then. The answer here is whether one has asked already.
    pub fn show_with(&self, show: impl Fn() -> bool + Send + 'static) -> bool {
        let mut shows = lock(&self.0);
        shows.show = Some(Box::new(show));
        shows.asked
    }

    fn ask(&self) -> bool {
        let mut shows = lock(&self.0);
        shows.asked = true;
        shows.show.as_ref().is_none_or(|show| show())
    }
}
