//! Where an outbox lives: what `opentag-engine check` and the engine's start say about the path (SAF-03, D-403).
//!
//! The manual of the product we replace refuses a network share or removable media outright. We refuse only what
//! cannot work (a directory that cannot be created or written) and warn about what defeats durability: a network
//! file system (a lock or a flush may not mean what SQLite needs), a RAM disk (gone at reboot).
//!
//! The mount table is a parameter so the texts are tested without such a mount. Windows mapped drives and USB
//! drives cannot be told from a local disk without a system call the workspace forbids (`unsafe_code`), so they
//! are not reported; a UNC path (`\\server\share`) is.

use std::path::{Path, PathBuf};

/// What a location check found. `errors` make `opentag-engine check` fail; `warnings` are printed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LocationReport {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// File system types of a network share (`/proc/self/mounts`, third column).
const NETWORK_FS: [&str; 10] = ["nfs", "nfs4", "cifs", "smb3", "smbfs", "sshfs", "9p", "afs", "ceph", "glusterfs"];
/// File systems kept in memory.
const MEMORY_FS: [&str; 2] = ["tmpfs", "ramfs"];

fn is_network_fs(fs: &str) -> bool {
    NETWORK_FS.contains(&fs) || fs.starts_with("fuse.")
}

/// The file system type of the mount that holds `path`, from the text of a mount table (`/proc/self/mounts`): the
/// longest mount point that is a parent of `path`.
pub fn fs_type_of<'a>(mounts: &'a str, path: &Path) -> Option<&'a str> {
    let mut best: Option<(usize, &str)> = None;
    for line in mounts.lines() {
        let mut f = line.split_whitespace();
        let (Some(_dev), Some(point), Some(fs)) = (f.next(), f.next(), f.next()) else { continue };
        // spaces in a mount point are written as \040
        let point = point.replace("\\040", " ");
        if path.starts_with(&point) && best.is_none_or(|(len, _)| point.len() >= len) {
            best = Some((point.len(), fs));
        }
    }
    best.map(|(_, fs)| fs)
}

fn is_unc(path: &str) -> bool {
    let p = path.replace('/', "\\");
    (p.starts_with("\\\\") && !p.starts_with("\\\\?\\") && !p.starts_with("\\\\.\\"))
        || p.to_ascii_uppercase().starts_with("\\\\?\\UNC\\")
}

/// The nearest ancestor of `path` that exists (the directory the file would be created in, or one above it).
fn nearest_existing(path: &Path) -> PathBuf {
    let mut p = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf();
    while !p.exists() {
        match p.parent().filter(|q| !q.as_os_str().is_empty()) {
            Some(q) => p = q.to_path_buf(),
            None => return PathBuf::from("."),
        }
    }
    p
}

/// Check the outbox file `path` for the agent `agent`, against the mount table `mounts` (`None`: none known).
/// Nothing is created: a directory that does not exist is judged by its nearest parent that does.
pub fn check_location_with(agent: &str, path: &Path, mounts: Option<&str>) -> LocationReport {
    let mut r = LocationReport::default();
    let text = path.display().to_string();
    if text.trim().is_empty() || text.contains('\0') {
        r.errors.push(format!("the {agent} outbox path {text:?} is not a file path"));
        return r;
    }
    if path.is_dir() {
        r.errors.push(format!("the {agent} outbox {text} is a directory: it must be the name of a file"));
        return r;
    }
    let dir = nearest_existing(path);
    if !dir.is_dir() {
        r.errors.push(format!(
            "the {agent} outbox directory {} cannot be created: {} is not a directory",
            path.parent().unwrap_or(Path::new(".")).display(),
            dir.display()
        ));
        return r;
    }
    // writable: try to make (and remove) a file, which is what the service will do
    // unique per call: two checks at once (the API's validate and a start) must not take each other's probe for a fault
    static PROBE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let probe = dir.join(format!(
        ".opentag-write-test-{}-{}",
        std::process::id(),
        PROBE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(f) => {
            drop(f);
            let _ = std::fs::remove_file(&probe);
        }
        Err(e) => {
            r.errors.push(format!("the {agent} outbox directory {} is not writable by this user: {e}", dir.display()))
        }
    }
    if is_unc(&text) {
        r.warnings.push(format!(
            "the {agent} outbox {text} is on a network share: a lost connection stops the outbox, and a share may not \
             keep SQLite's promises; use a local disk"
        ));
    }
    if let Some(mounts) = mounts {
        let canonical = dir.canonicalize().unwrap_or(dir.clone());
        if let Some(fs) = fs_type_of(mounts, &canonical) {
            if is_network_fs(fs) {
                r.warnings.push(format!(
                    "the {agent} outbox {text} is on a network file system ({fs}): a lost connection stops the outbox, \
                     and a share may not keep SQLite's promises; use a local disk"
                ));
            } else if MEMORY_FS.contains(&fs) {
                r.warnings.push(format!(
                    "the {agent} outbox {text} is in memory ({fs}): what is queued is lost at a reboot; use a disk"
                ));
            }
        }
    }
    r
}

/// [`check_location_with`] against this machine's mount table (Linux), if it has one.
pub fn check_location(agent: &str, path: &Path) -> LocationReport {
    let mounts = std::fs::read_to_string("/proc/self/mounts").ok();
    check_location_with(agent, path, mounts.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTS: &str = "\
overlay / overlay rw,relatime 0 0
tmpfs /run tmpfs rw,nosuid 0 0
nas:/export /mnt/nas nfs4 rw,relatime 0 0
//srv/share /mnt/smb cifs rw 0 0
user@host:/d /mnt/ssh fuse.sshfs rw 0 0
tmpfs /mnt/ram\\040disk tmpfs rw 0 0
/dev/sdb1 /mnt/nas/local ext4 rw 0 0
";

    #[test]
    fn the_longest_mount_point_decides() {
        assert_eq!(fs_type_of(MOUNTS, Path::new("/var/lib/opentag")), Some("overlay"));
        assert_eq!(fs_type_of(MOUNTS, Path::new("/mnt/nas/x/saf.sqlite")), Some("nfs4"));
        assert_eq!(fs_type_of(MOUNTS, Path::new("/mnt/nas/local/saf.sqlite")), Some("ext4"));
        assert_eq!(fs_type_of(MOUNTS, Path::new("/mnt/ram disk/x")), Some("tmpfs"));
        assert_eq!(fs_type_of("", Path::new("/x")), None);
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("opentag-loc-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_plain_local_path_has_nothing_to_say_and_nothing_is_created() {
        let d = dir("ok");
        let file = d.join("data/outbox/saf.sqlite");
        let r = check_location_with("mqtt", &file, Some("overlay / overlay rw 0 0\n"));
        assert_eq!(r, LocationReport::default());
        assert!(!d.join("data").exists(), "a check creates nothing");
    }

    #[test]
    fn a_directory_that_cannot_be_created_or_is_a_file_is_an_error() {
        let d = dir("blocked");
        std::fs::write(d.join("data"), b"x").unwrap();
        let r = check_location_with("mqtt", &d.join("data/saf.sqlite"), None);
        assert_eq!(r.errors.len(), 1, "{r:?}");
        assert!(
            r.errors[0].starts_with("the mqtt outbox directory ") && r.errors[0].contains("cannot be created"),
            "{r:?}"
        );
        let r = check_location_with("sparkplug", &d, None);
        assert_eq!(
            r.errors,
            vec![format!("the sparkplug outbox {} is a directory: it must be the name of a file", d.display())]
        );
        let r = check_location_with("mqtt", Path::new(""), None);
        assert!(r.errors[0].contains("is not a file path"));
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_the_service_cannot_write_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("readonly");
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o555)).unwrap();
        // a user that may write anyway (root) cannot show the case
        let writable = std::fs::File::create(d.join("probe")).is_ok();
        let r = check_location_with("mqtt", &d.join("saf.sqlite"), None);
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        if !writable {
            assert_eq!(r.errors.len(), 1, "{r:?}");
            assert!(r.errors[0].contains("is not writable by this user"), "{r:?}");
        } else {
            assert!(r.errors.is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn network_file_systems_and_ram_disks_are_warnings_with_fixed_texts() {
        // the mount table names where the temp directory is: make it a network share, then a RAM disk
        let d = dir("warn");
        let canonical = d.canonicalize().unwrap();
        let table = |fs: &str| format!("overlay / overlay rw 0 0\nx:/y {} {fs} rw 0 0\n", canonical.display());
        let file = d.join("saf.sqlite");
        let shown = file.display();
        let nfs = check_location_with("mqtt", &file, Some(&table("nfs4")));
        assert_eq!(
            nfs.warnings,
            vec![format!(
                "the mqtt outbox {shown} is on a network file system (nfs4): a lost connection stops the outbox, and a share may not keep SQLite's promises; use a local disk"
            )]
        );
        assert!(nfs.errors.is_empty());
        for fs in ["cifs", "smb3", "sshfs", "fuse.sshfs", "fuse.gcsfuse"] {
            assert_eq!(check_location_with("mqtt", &file, Some(&table(fs))).warnings.len(), 1, "{fs}");
        }
        assert_eq!(
            check_location_with("logger-db", &file, Some(&table("tmpfs"))).warnings,
            vec![format!(
                "the logger-db outbox {shown} is in memory (tmpfs): what is queued is lost at a reboot; use a disk"
            )]
        );
        assert_eq!(check_location_with("mqtt", &file, Some(&table("ramfs"))).warnings.len(), 1);
        for fs in ["ext4", "xfs", "btrfs", "overlay", "fuseblk", "zfs"] {
            assert!(check_location_with("mqtt", &file, Some(&table(fs))).warnings.is_empty(), "{fs}");
        }
    }

    #[test]
    fn a_unc_path_is_a_warning() {
        for p in ["\\\\nas\\share\\saf.sqlite", "//nas/share/saf.sqlite", "\\\\?\\UNC\\nas\\share\\saf.sqlite"] {
            assert!(is_unc(p), "{p}");
        }
        for p in ["C:\\data\\saf.sqlite", "\\\\?\\C:\\data\\saf.sqlite", "data/saf.sqlite", "/var/saf.sqlite"] {
            assert!(!is_unc(p), "{p}");
        }
    }
}
