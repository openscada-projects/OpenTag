//! Files that are written as a whole: a project's side files, the state a feature keeps across a restart, the epoch of a pair.
//!
//! The files of the project itself go through [`crate::config::writer`], which replaces several of them together and keeps the
//! old ones as `.bak`.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

/// Write `path` so that a reader sees the old file or the new one and never half of it, and a crash after this returns finds
/// the new one on the disk. The folder is created when it is missing.
///
/// The bytes go to `.<name>.tmp` beside the file first, so a file has one writer at a time. A writer that was killed leaves
/// that file behind; the next one overwrites it.
pub fn replace(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    write(path, bytes.as_ref(), false)
}

/// [`replace`] for a file with a secret in it or a copy of the project: only the user the engine runs as can read it, where
/// files have modes.
pub fn replace_private(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    write(path, bytes.as_ref(), true)
}

fn write(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let name = path.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not the path of a file"))?;
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut hidden = std::ffi::OsString::from(".");
    hidden.push(name);
    hidden.push(".tmp");
    let tmp = dir.join(hidden);
    let _ = fs::remove_file(&tmp); // what is left of a writer that was killed, with the mode it had
    let written = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        if private {
            owner_only(&mut options);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
        return written;
    }
    sync_dir(dir);
    Ok(())
}

#[cfg(unix)]
fn owner_only(options: &mut fs::OpenOptions) {
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
}

#[cfg(not(unix))]
fn owner_only(_: &mut fs::OpenOptions) {}

/// A rename is on the disk only when its folder is. Does nothing where a folder cannot be opened.
pub fn sync_dir(dir: &Path) {
    if let Ok(dir) = fs::File::open(dir) {
        let _ = dir.sync_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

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
}
