//! Writing the configuration files (G7): atomic, with the previous version kept as `<name>.bak`,
//! behind the `If-Match` check. A write that fails half way leaves the old files in place and
//! removes its temporary files.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// A scratch directory name nobody else has: the process id and a counter, so two probes started at the same moment
/// (Windows' clock is too coarse to tell them apart) never share, and never delete, one directory.
pub(super) fn scratch_dir(prefix: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let t = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!("{prefix}-{}-{t}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// Why a write was not made.
#[derive(Debug, PartialEq, Eq)]
pub enum WriteError {
    /// No `If-Match` header (428).
    PreconditionRequired,
    /// `If-Match` names a revision that is not the current one (412).
    PreconditionFailed {
        current: String,
    },
    /// A file name that is not a plain name inside the directory.
    BadName(String),
    Io(String),
}

impl WriteError {
    pub fn status(&self) -> u16 {
        match self {
            Self::PreconditionRequired => 428,
            Self::PreconditionFailed { .. } => 412,
            Self::BadName(_) => 400,
            Self::Io(_) => 500,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::PreconditionRequired => "If-Match required: send the revision from your last read \
                 (GET /api/v1/project/status gives the current one)"
                .into(),
            Self::PreconditionFailed { current } => {
                format!("the configuration changed since you read it (the revision is now {current}); read it again")
            }
            Self::BadName(n) => format!("not a configuration file name: {n}"),
            Self::Io(e) => format!("could not write the configuration: {e}"),
        }
    }
}

/// The revision an `If-Match` header names: quotes and a weak `W/` prefix are dropped, as for the ETag.
pub fn if_match_revision(header: Option<&str>) -> Option<String> {
    let h = header?.trim();
    let h = h.strip_prefix("W/").unwrap_or(h).trim().trim_matches('"').trim();
    (!h.is_empty()).then(|| h.to_string())
}

/// 428 without `If-Match`, 412 when it is not `current`. `*` is not accepted: a write names the
/// revision it was made against.
pub fn check_if_match(header: Option<&str>, current: &str) -> Result<(), WriteError> {
    match if_match_revision(header) {
        None => Err(WriteError::PreconditionRequired),
        Some(r) if r == current => Ok(()),
        Some(_) => Err(WriteError::PreconditionFailed { current: current.to_string() }),
    }
}

fn tmp_name(dir: &Path, name: &str, tag: &str) -> PathBuf {
    dir.join(format!(".{name}.{tag}.tmp"))
}

/// Write `files` (name, text) into `dir`: every new text goes to a temporary file first, then
/// each old file is kept as `<name>.bak` (hard link or copy) and the new one renamed over it. If
/// a step fails, the files already replaced are put back from their `.bak`.
pub fn write_files(dir: &Path, files: &[(&str, &str)]) -> Result<(), WriteError> {
    let io = |e: std::io::Error| WriteError::Io(e.to_string());
    for (name, _) in files {
        if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
            return Err(WriteError::BadName((*name).to_string()));
        }
    }
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tag = format!("{}-{}", std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let mut tmps: Vec<(PathBuf, PathBuf)> = Vec::new();
    let cleanup = |tmps: &[(PathBuf, PathBuf)]| {
        for (t, _) in tmps {
            let _ = fs::remove_file(t);
        }
    };
    for (name, text) in files {
        let tmp = tmp_name(dir, name, &tag);
        let written = (|| {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
            if let Ok(meta) = fs::metadata(dir.join(name)) {
                let _ = fs::set_permissions(&tmp, meta.permissions());
            }
            Ok::<(), std::io::Error>(())
        })();
        tmps.push((tmp, dir.join(name)));
        if let Err(e) = written {
            cleanup(&tmps);
            return Err(io(e));
        }
    }
    let mut replaced: Vec<PathBuf> = Vec::new();
    for (tmp, target) in &tmps {
        let had = target.exists();
        let step = (|| {
            if had {
                let mut bak = target.file_name().unwrap_or_default().to_os_string();
                bak.push(".bak");
                let bak = target.with_file_name(bak);
                let btmp = tmp.with_extension("bak.tmp");
                let _ = fs::remove_file(&btmp);
                if fs::hard_link(target, &btmp).is_err() {
                    fs::copy(target, &btmp)?;
                }
                fs::rename(&btmp, &bak)?;
            }
            fs::rename(tmp, target)
        })();
        match step {
            Ok(()) => replaced.push(target.clone()),
            Err(e) => {
                for t in &replaced {
                    let mut bak = t.file_name().unwrap_or_default().to_os_string();
                    bak.push(".bak");
                    let _ = fs::copy(t.with_file_name(bak), t);
                }
                cleanup(&tmps);
                return Err(io(e));
            }
        }
    }
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all(); // a no-op where a directory cannot be synced
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_directories_never_repeat() {
        let names: std::collections::HashSet<PathBuf> = (0..1000).map(|_| scratch_dir("x")).collect();
        assert_eq!(names.len(), 1000);
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("opentag-writer-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn if_match_is_428_without_and_412_when_stale() {
        assert_eq!(check_if_match(None, "abc"), Err(WriteError::PreconditionRequired));
        assert_eq!(check_if_match(Some("  "), "abc"), Err(WriteError::PreconditionRequired));
        assert_eq!(
            check_if_match(Some("\"old\""), "abc"),
            Err(WriteError::PreconditionFailed { current: "abc".into() })
        );
        assert_eq!(check_if_match(Some("*"), "abc").unwrap_err().status(), 412);
        for ok in ["abc", "\"abc\"", "W/\"abc\"", " \"abc\" "] {
            assert_eq!(check_if_match(Some(ok), "abc"), Ok(()), "{ok}");
        }
        assert_eq!((WriteError::PreconditionRequired.status(), WriteError::BadName("x".into()).status()), (428, 400));
    }

    #[test]
    fn a_write_keeps_the_old_file_as_bak_and_leaves_no_temporary_files() {
        let d = dir("bak");
        fs::write(d.join("devices.json"), "old").unwrap();
        write_files(&d, &[("devices.json", "new"), ("poller.yaml", "a: 1\n")]).unwrap();
        assert_eq!(fs::read_to_string(d.join("devices.json")).unwrap(), "new");
        assert_eq!(fs::read_to_string(d.join("devices.json.bak")).unwrap(), "old");
        assert_eq!(fs::read_to_string(d.join("poller.yaml")).unwrap(), "a: 1\n");
        assert!(!d.join("poller.yaml.bak").exists(), "a new file has no .bak");
        write_files(&d, &[("devices.json", "newer")]).unwrap();
        assert_eq!(fs::read_to_string(d.join("devices.json.bak")).unwrap(), "new");
        let names: Vec<_> =
            fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn bad_names_and_a_failing_write_change_nothing() {
        let d = dir("bad");
        fs::write(d.join("a.json"), "keep").unwrap();
        assert_eq!(write_files(&d, &[("../x", "y")]).unwrap_err().status(), 400);
        assert_eq!(write_files(&d, &[("a/b", "y")]).unwrap_err().status(), 400);
        // the second file's target is a directory: the rename fails after the first was replaced
        fs::create_dir(d.join("b.json")).unwrap();
        let e = write_files(&d, &[("a.json", "changed"), ("b.json", "z")]).unwrap_err();
        assert_eq!(e.status(), 500);
        assert_eq!(fs::read_to_string(d.join("a.json")).unwrap(), "keep", "the replaced file is put back");
        assert!(fs::read_dir(&d).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
        fs::remove_dir_all(&d).unwrap();
    }
}
