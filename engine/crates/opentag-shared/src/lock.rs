//! Something only one program at a time may use, marked by a lock on a file.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use fs4::{FileExt, TryLockError};

use crate::files::{make_folder, owner_only};
use crate::owner::Owner;

/// How often a lock that somebody holds is tried again.
const AGAIN: Duration = Duration::from_millis(20);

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
        Self::of(OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?)
    }

    /// The lock on a file that programs of different users use, root among them: nobody but its owner and root can hold it. It
    /// is waited for, `None` when somebody still has it after `limit`.
    ///
    /// `owner` is whose the file is when root makes it. One that is there is opened without asking to make it: Linux refuses that
    /// to root when the file is another user's and the folder is a sticky one (`fs.protected_regular`).
    pub fn wait_private(path: &Path, owner: Option<Owner>, limit: Duration) -> io::Result<Option<Self>> {
        let started = Instant::now();
        loop {
            if let Some(held) = Self::of(open_private(path, owner)?)? {
                return Ok(Some(held));
            }
            if started.elapsed() >= limit {
                return Ok(None);
            }
            thread::sleep(AGAIN);
        }
    }

    fn of(file: File) -> io::Result<Option<Self>> {
        match FileExt::try_lock(&file) {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }
}

fn open_private(path: &Path, owner: Option<Owner>) -> io::Result<File> {
    let open = |new: bool| {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(new);
        owner_only(&mut options);
        options.open(path)
    };
    match open(false) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        there => return there,
    }
    if let Some(dir) = path.parent() {
        make_folder(dir, owner)?;
    }
    match open(true) {
        // somebody else was faster
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => open(false),
        made => {
            let made = made?;
            if let Some(owner) = owner {
                owner.give(&made)?;
            }
            Ok(made)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("opentag-lock-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn one_holds_it_until_it_lets_go() {
        let dir = dir("one");
        let path = dir.join("sub/in-use.lock");
        let held = FileLock::take(&path).unwrap().expect("nobody has it");
        assert!(FileLock::take(&path).unwrap().is_none());
        drop(held);
        assert!(path.is_file());
        assert!(FileLock::take(&path).unwrap().is_some(), "a file that is left does not stand in the way");
        assert!(FileLock::take(&dir).is_err(), "a folder is no file");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_lock_that_is_held_is_waited_for_until_the_limit() {
        let dir = dir("wait");
        let path = dir.join("sub/users.json.lock");
        let held = FileLock::wait_private(&path, None, Duration::ZERO).unwrap().expect("nobody has it");
        assert!(FileLock::wait_private(&path, None, Duration::ZERO).unwrap().is_none());
        thread::scope(|s| {
            let waits = s.spawn(|| FileLock::wait_private(&path, None, Duration::from_secs(60)).unwrap());
            drop(held);
            assert!(waits.join().unwrap().is_some());
        });
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_private_lock_is_its_owners_only_and_one_that_is_there_stays_as_it_is() {
        use std::os::unix::fs::{chown, PermissionsExt};
        let dir = dir("private");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("users.json.lock");
        let me = Owner::of(&dir).unwrap();
        if me.is_root() {
            chown(&dir, Some(54_321), Some(54_322)).unwrap();
        }
        let them = Owner::of(&dir);
        drop(FileLock::wait_private(&path, them, Duration::ZERO).unwrap().unwrap());
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(Owner::of(&path), them);
        assert!(FileLock::wait_private(&path, Some(me), Duration::ZERO).unwrap().is_some());
        assert_eq!(Owner::of(&path), them, "one that is there is only opened");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The configuration folder of the Linux packages: sticky, writable by the group, with files of the engine's user in it. The
    /// kernel refuses root an `open` there that would also make the file (`fs.protected_regular`).
    #[cfg(unix)]
    #[test]
    fn root_takes_the_lock_of_another_user_in_a_sticky_folder() {
        use std::os::unix::fs::{chown, PermissionsExt};
        let dir = dir("sticky");
        fs::create_dir_all(&dir).unwrap();
        if !Owner::of(&dir).unwrap().is_root() {
            return;
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o1775)).unwrap();
        chown(&dir, None, Some(54_322)).unwrap();
        let path = dir.join("users.json.lock");
        fs::write(&path, "").unwrap();
        chown(&path, Some(54_321), Some(54_322)).unwrap();
        assert!(FileLock::wait_private(&path, None, Duration::ZERO).unwrap().is_some());
        fs::remove_dir_all(&dir).unwrap();
    }
}
