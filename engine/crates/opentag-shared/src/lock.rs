//! Something only one program at a time may use, marked by a lock on a file.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;

use fs4::{FileExt, TryLockError};

/// The lock on a file. The operating system lets go of it when this is dropped or the program ends, however it ends, so there
/// is no lock of a dead program to clear away. The file stays: its being there says nothing.
#[derive(Debug)]
pub struct FileLock {
    _file: File,
}

impl FileLock {
    /// Take the lock, or `None` when somebody has it: another program, or this one.
    pub fn take(path: &Path) -> io::Result<Option<Self>> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        // what a program wrote into the file stays: the next one may want to read it
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        match FileExt::try_lock(&file) {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_holds_it_until_it_lets_go() {
        let dir = std::env::temp_dir().join(format!("opentag-lock-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("sub/in-use.lock");
        let held = FileLock::take(&path).unwrap().expect("nobody has it");
        assert!(FileLock::take(&path).unwrap().is_none());
        drop(held);
        assert!(path.is_file());
        assert!(FileLock::take(&path).unwrap().is_some(), "a file that is left does not stand in the way");
        assert!(FileLock::take(&dir).is_err(), "a folder is no file");
        fs::remove_dir_all(&dir).unwrap();
    }
}
