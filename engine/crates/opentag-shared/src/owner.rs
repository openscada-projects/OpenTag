//! Whose a file is. Root can write a file that another user has to read, and gives it to that user.

use std::fs::File;
use std::io;
use std::path::Path;

/// The user and the group of a file. There is none where files have no such owner (Windows, where the folder decides who may
/// read what is in it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    uid: u32,
    gid: u32,
}

impl Owner {
    /// Of the file or folder that is there, `None` when nothing is or when it cannot be seen.
    #[cfg(unix)]
    pub fn of(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let there = std::fs::metadata(path).ok()?;
        Some(Self { uid: there.uid(), gid: there.gid() })
    }

    #[cfg(not(unix))]
    pub fn of(_: &Path) -> Option<Self> {
        None
    }

    pub fn is_root(&self) -> bool {
        self.uid == 0
    }

    /// The same user, whatever the group.
    pub fn is_same_user(&self, other: &Self) -> bool {
        self.uid == other.uid
    }

    /// Give a file this program has just made to this owner. Only root can, and only root has to: what anybody else makes stays
    /// theirs. It is done to the open file and not to its name, which somebody who may write to the folder could have put on
    /// another file meanwhile.
    #[cfg(unix)]
    pub fn give(&self, file: &File) -> io::Result<()> {
        use std::os::unix::fs::{fchown, MetadataExt};
        let made = file.metadata()?;
        if made.uid() != 0 || (made.uid(), made.gid()) == (self.uid, self.gid) {
            return Ok(());
        }
        fchown(file, Some(self.uid), Some(self.gid))
    }

    #[cfg(not(unix))]
    pub fn give(&self, _: &File) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_file_that_is_not_there_has_no_owner() {
        assert_eq!(Owner::of(Path::new("/no/such/file")), None);
    }

    #[test]
    fn a_new_file_goes_to_its_owner_when_root_made_it_and_stays_otherwise() {
        let path = std::env::temp_dir().join(format!("opentag-owner-{}", std::process::id()));
        let file = File::create(&path).unwrap();
        let me = Owner::of(&path).unwrap();
        let other = Owner { uid: 54_321, gid: 54_322 };
        other.give(&file).unwrap();
        assert_eq!(Owner::of(&path), Some(if me.is_root() { other } else { me }));
        // it is somebody's now, and nobody takes it from them again
        Owner { uid: 54_323, gid: 54_323 }.give(&file).unwrap();
        assert_eq!(Owner::of(&path), Some(if me.is_root() { other } else { me }));
        fs::remove_file(&path).unwrap();
    }
}
