//! A log file with a limit, for a program without anybody who rotates its log: the Windows service, the engine of the
//! desktop app.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// How large the log of an engine becomes before it is set aside: with the one kept beside it, about a week of a busy node.
pub const LIMIT: u64 = 10 * 1024 * 1024;

/// A log file that is appended to and, once it holds `limit` bytes, renamed to `<name>.1` and begun anew. One old file is
/// kept, so the log takes at most twice the limit.
///
/// It has one writer. It changes files between two calls of [`write`](Write::write): hand it whole lines.
pub struct Rotating {
    path: PathBuf,
    file: File,
    size: u64,
    limit: u64,
    /// The size at which the next change of files is tried.
    next: u64,
}

impl Rotating {
    /// Open the log, and the folder it is in when there is none yet.
    pub fn open(path: &Path, limit: u64) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let file = append(path)?;
        let size = file.metadata()?.len();
        Ok(Self { path: path.to_owned(), file, size, limit, next: limit })
    }

    /// Go on in an empty file. A log that cannot be renamed (another program holds it open on Windows) goes on growing, and it
    /// is tried again after a tenth of the limit: too long a log is better than none.
    fn change(&mut self) {
        let changed = fs::rename(&self.path, old(&self.path)).and_then(|()| append(&self.path));
        match changed {
            Ok(file) => (self.file, self.size, self.next) = (file, 0, self.limit),
            Err(_) => self.next = self.size + (self.limit / 10).max(1),
        }
    }
}

impl Write for Rotating {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.size > 0 && self.size + bytes.len() as u64 > self.next {
            self.change();
        }
        let written = self.file.write(bytes)?;
        self.size += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Where the log goes that was full.
pub fn old(path: &Path) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(".1");
    name.into()
}

fn append(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

/// The end of a log: its last whole lines, at most `max` bytes. Empty when there is no log.
pub fn tail(path: &Path, max: u64) -> String {
    read_tail(path, max).unwrap_or_default()
}

fn read_tail(path: &Path, max: u64) -> io::Result<String> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(max);
    // one byte more, which says whether a line begins where the end does
    file.seek(SeekFrom::Start(start.saturating_sub(1)))?;
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    if start == 0 {
        return Ok(text.into_owned());
    }
    Ok(text.split_once('\n').map_or_else(String::new, |(_cut, lines)| lines.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("opentag-log-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_full_log_is_set_aside_and_one_old_one_is_kept() {
        let dir = folder("full");
        let path = dir.join("logs/engine.log");
        let mut log = Rotating::open(&path, 20).unwrap();
        for n in 0..7 {
            writeln!(log, "line {n}..").unwrap(); // 9 bytes: two to a file
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), "line 6..\n");
        assert_eq!(fs::read_to_string(old(&path)).unwrap(), "line 4..\nline 5..\n");
        assert_eq!(fs::read_dir(dir.join("logs")).unwrap().count(), 2);
        drop(log); // Windows removes no file that is open
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_log_is_gone_on_with_and_what_it_holds_counts() {
        let dir = folder("again");
        let path = dir.join("engine.log");
        writeln!(Rotating::open(&path, 20).unwrap(), "line 0..").unwrap();
        writeln!(Rotating::open(&path, 20).unwrap(), "line 1..").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "line 0..\nline 1..\n");
        writeln!(Rotating::open(&path, 20).unwrap(), "line 2..").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "line 2..\n");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_line_longer_than_the_limit_is_written_and_one_that_cannot_be_set_aside_grows() {
        let dir = folder("grows");
        let path = dir.join("engine.log");
        let mut log = Rotating::open(&path, 10).unwrap();
        log.write_all(b"a line of more than ten bytes\n").unwrap();
        assert!(!old(&path).exists(), "an empty log is not set aside");
        // a folder is in the way of the old log: nothing is lost
        fs::create_dir_all(old(&path).join("inside")).unwrap();
        log.write_all(b"two\n").unwrap();
        log.write_all(b"three\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "a line of more than ten bytes\ntwo\nthree\n");
        fs::remove_dir_all(old(&path)).unwrap();
        log.write_all(b"four\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "four\n");
        drop(log);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_end_of_a_log_is_whole_lines() {
        let dir = folder("tail");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("engine.log");
        assert_eq!(tail(&path, 100), "", "no log");
        fs::write(&path, "first\nsäcond\nthird\n").unwrap();
        assert_eq!(tail(&path, 100), "first\nsäcond\nthird\n");
        assert_eq!(tail(&path, 6), "third\n", "it begins where a line does");
        assert_eq!(tail(&path, 7), "third\n");
        // here the cut is inside the ä
        assert_eq!(tail(&path, 12), "third\n");
        assert_eq!(tail(&path, 14), "säcond\nthird\n");
        assert_eq!(tail(&path, 3), "", "not one whole line");
        fs::remove_dir_all(&dir).unwrap();
    }
}
