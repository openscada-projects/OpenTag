//! Files that are written as a whole: a project's side files, the state a feature keeps across a restart, the epoch of a pair.
//!
//! The files of the project itself go through [`crate::config::writer`], which replaces several of them together and keeps the
//! old ones as `.bak`.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::owner::Owner;

/// Write `path` so that a reader sees the old file or the new one and never half of it, and a crash after this returns finds
/// the new one on the disk. The folder is created when it is missing.
///
/// The bytes go to `.<name>.tmp` beside the file first, so a file has one writer at a time. A writer that was killed leaves
/// that file behind; the next one overwrites it.
pub fn replace(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    write(path, bytes.as_ref(), false, None)?.put()
}

/// [`replace`] for a file with a secret in it or a copy of the project: only the user the engine runs as can read it, where
/// files have modes.
pub fn replace_private(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    write(path, bytes.as_ref(), true, None)?.put()
}

/// The first half of [`replace_private`]: the new file is on the disk as a whole, and takes its place with [`Prepared::put`]. What
/// can go wrong with a full disk or a folder nobody may write to has gone wrong by then.
///
/// `owner` is whose the file is when root writes it, and a folder that has to be made for it.
pub fn prepare_private(path: &Path, bytes: impl AsRef<[u8]>, owner: Option<Owner>) -> io::Result<Prepared> {
    write(path, bytes.as_ref(), true, owner)
}

/// A new file that is not in its place yet. It is gone again when nobody puts it there.
#[derive(Debug)]
#[must_use]
pub struct Prepared {
    path: PathBuf,
    /// `None` once it is in its place.
    tmp: Option<PathBuf>,
}

impl Prepared {
    pub fn put(mut self) -> io::Result<()> {
        if let Some(tmp) = &self.tmp {
            fs::rename(tmp, &self.path)?;
        }
        self.tmp = None;
        sync_dir(folder(&self.path));
        Ok(())
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if let Some(tmp) = &self.tmp {
            let _ = fs::remove_file(tmp);
        }
    }
}

fn write(path: &Path, bytes: &[u8], private: bool, owner: Option<Owner>) -> io::Result<Prepared> {
    let name = path.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not the path of a file"))?;
    let dir = folder(path);
    make_folder(dir, owner)?;
    let mut hidden = std::ffi::OsString::from(".");
    hidden.push(name);
    hidden.push(".tmp");
    let tmp = dir.join(hidden);
    let _ = fs::remove_file(&tmp); // what is left of a writer that was killed, with the mode it had
    let mut options = fs::OpenOptions::new();
    // a file of its own: a link somebody put there in this moment is not followed
    options.write(true).create_new(true);
    if private {
        owner_only(&mut options);
    }
    let mut file = options.open(&tmp)?;
    let prepared = Prepared { path: path.to_path_buf(), tmp: Some(tmp) };
    if let Some(owner) = owner {
        owner.give(&file)?;
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(prepared)
}

fn folder(path: &Path) -> &Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

/// Make the folder and those above it that are missing, each for `owner` when root makes it.
pub(crate) fn make_folder(dir: &Path, owner: Option<Owner>) -> io::Result<()> {
    let Some(owner) = owner else { return fs::create_dir_all(dir) };
    if dir.is_dir() {
        return Ok(());
    }
    make_folder(folder(dir), Some(owner))?;
    match fs::create_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() => Ok(()),
        made => made.and_then(|()| owner.give(&fs::File::open(dir)?)),
    }
}

#[cfg(unix)]
pub(crate) fn owner_only(options: &mut fs::OpenOptions) {
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
}

#[cfg(not(unix))]
pub(crate) fn owner_only(_: &mut fs::OpenOptions) {}

/// A rename is on the disk only when its folder is. Does nothing where a folder cannot be opened.
pub fn sync_dir(dir: &Path) {
    if let Ok(dir) = fs::File::open(dir) {
        let _ = dir.sync_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("opentag-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn a_file_is_replaced_as_a_whole_and_nothing_else_is_left() {
        let dir = dir("replace");
        let file = dir.join("sub/state.json");
        replace(&file, "one\n").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "one\n");
        // half a file of a writer that was killed is in nobody's way
        fs::write(dir.join("sub/.state.json.tmp"), "half a fi").unwrap();
        replace(&file, b"two\n").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "two\n");
        assert_eq!(names(&dir.join("sub")), ["state.json"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_write_that_fails_leaves_the_old_file_and_no_temporary_one() {
        let dir = dir("fails");
        fs::create_dir_all(dir.join("taken/inside")).unwrap();
        assert!(replace(&dir.join("taken"), "a folder has this name").is_err());
        assert_eq!(names(&dir), ["taken"]);
        assert!(dir.join("taken/inside").is_dir());
        assert_eq!(replace(Path::new("/"), "x").unwrap_err().kind(), io::ErrorKind::InvalidInput);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = dir("private");
        let mode = |name: &str| fs::metadata(dir.join(name)).unwrap().permissions().mode() & 0o777;
        replace(&dir.join("secret"), "open to read").unwrap();
        // neither the file that was there nor a left temporary one hands on its mode
        fs::write(dir.join(".secret.tmp"), "half").unwrap();
        fs::set_permissions(dir.join(".secret.tmp"), fs::Permissions::from_mode(0o644)).unwrap();
        replace_private(&dir.join("secret"), "s3cret").unwrap();
        assert_eq!(mode("secret"), 0o600);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_prepared_file_changes_nothing_until_it_is_put_in_its_place() {
        let dir = dir("prepared");
        let file = dir.join("users.json");
        replace_private(&file, "old").unwrap();
        drop(prepare_private(&file, "never used", None).unwrap());
        assert_eq!((fs::read_to_string(&file).unwrap().as_str(), names(&dir)), ("old", vec!["users.json".to_string()]));
        let prepared = prepare_private(&file, "new", None).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "old");
        prepared.put().unwrap();
        assert_eq!((fs::read_to_string(&file).unwrap().as_str(), names(&dir)), ("new", vec!["users.json".to_string()]));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Only root can give a file away, so this proves something only where the tests run as root.
    #[cfg(unix)]
    #[test]
    fn what_root_writes_for_somebody_else_is_theirs_with_the_folders_made_for_it() {
        let dir = dir("owner");
        fs::create_dir_all(dir.join("theirs")).unwrap();
        if !Owner::of(&dir).unwrap().is_root() {
            return;
        }
        std::os::unix::fs::chown(dir.join("theirs"), Some(54_321), Some(54_322)).unwrap();
        let them = Owner::of(&dir.join("theirs"));
        let file = dir.join("new/folder/users.json");
        prepare_private(&file, "{}", them).unwrap().put().unwrap();
        for made in ["new", "new/folder", "new/folder/users.json"] {
            assert_eq!(Owner::of(&dir.join(made)), them, "{made}");
        }
        // a new file is another one, whosever the old one was: it has to be given again
        replace_private(&file, "{}").unwrap();
        assert!(Owner::of(&file).unwrap().is_root());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Root writes into a folder where somebody else may put a link in the way of the temporary file.
    #[cfg(unix)]
    #[test]
    fn a_link_in_the_place_of_the_temporary_file_is_not_followed() {
        let dir = dir("link");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("other"), "not to be touched").unwrap();
        std::os::unix::fs::symlink(dir.join("other"), dir.join(".users.json.tmp")).unwrap();
        replace_private(&dir.join("users.json"), "{}").unwrap();
        assert_eq!(fs::read_to_string(dir.join("other")).unwrap(), "not to be touched");
        assert!(fs::symlink_metadata(dir.join("users.json")).unwrap().is_file());
        fs::remove_dir_all(&dir).unwrap();
    }
}
