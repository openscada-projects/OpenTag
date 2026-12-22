//! The persisted `ctx.state` of stream scripts (RFC 0006 section 9.4, docs/configuration/streams.md).
//!
//! A stream whose shape is `{"kind": "script", "persist": true}` keeps `ctx.state` in one small file per stream,
//! `<streams.outbox_dir>/script-state/<stream id>.json`, written the way the totalizers' file is (D-571): a temporary
//! file in the same directory, `fsync`, rename, `fsync` of the directory. The plugin writes a stream's file every
//! `derived.persist_interval_s` seconds when its state changed, and once more at a clean stop or reload; the file is read
//! once, when the stream is built.
//!
//! * **File:** `{"format": 1, "stream": "<id>", "saved_at": "<utc>", "state": {...}}`; the state is a JSON object of at most
//!   [`MAX_STATE_BYTES`] bytes.
//! * **A file that cannot be used** (not JSON, another format, no state object, over the size limit) is moved aside to
//!   `<file>.corrupt`, the stream starts with an empty state, and the reason is logged (`stream.state_corrupt`) and kept
//!   in the stream's counters.
//! * **Not JSON:** a script that puts a function, a `bigint`, a `Date`, a cycle or a number JSON cannot hold in `ctx.state`
//!   fails that call with a message that names the property; the state goes back to the last one that was saved.
//! * **A changed script keeps its state** (the script is responsible for what it reads from it); **removing the stream, or
//!   `persist: false`, deletes the file** the next time the streams are built. A disabled stream keeps its file.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value as Json};
use tracing::{error, info, warn};

use crate::derived::state::write_atomic;

/// The version of the file's layout.
pub const FORMAT: i64 = 1;
/// The most a stream's state file may hold: the 64 KiB limit of `ctx.state` and the envelope.
pub const MAX_STATE_BYTES: usize = 64 * 1024;
const MAX_FILE_BYTES: u64 = (MAX_STATE_BYTES as u64) + 1024;

/// What the stream scripts need from the node besides the shape: where the project's script files are, where state is
/// kept, and how often it is written.
#[derive(Debug, Clone, Default)]
pub struct ScriptEnv {
    /// The project directory (`scripts/<name>.js` is read from here). `None`: a script `file` cannot be loaded.
    pub project_dir: Option<PathBuf>,
    /// The directory of the state files. `None`: `persist: true` keeps the state in memory only.
    pub state_dir: Option<PathBuf>,
    /// How often changed state is written; `None` is 10 seconds.
    pub flush_every: Option<Duration>,
}

impl ScriptEnv {
    pub fn flush_every(&self) -> Duration {
        self.flush_every.unwrap_or(Duration::from_secs(10))
    }

    /// The state file of `stream`, when state is kept at all.
    pub fn state_file(&self, stream: &str) -> Option<PathBuf> {
        self.state_dir.as_ref().map(|d| d.join(format!("{stream}.json")))
    }
}

/// What reading a state file at start found.
#[derive(Debug, Clone, PartialEq)]
pub struct Restored {
    /// The state (a JSON object as text), when there was a usable file.
    pub state: Option<String>,
    /// Why a file was not used (it was moved aside).
    pub problem: Option<String>,
}

/// Read the state of `stream` from `path`. A missing file is a first start; never fails.
pub fn load(path: &Path, stream: &str) -> Restored {
    let none = |problem| Restored { state: None, problem };
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return none(None),
        Err(e) => {
            let problem = format!("the state file {} cannot be read: {e}; the state starts empty", path.display());
            error!(stream, file = %path.display(), error = %e, "stream.state_unreadable");
            return none(Some(problem));
        }
    };
    let parsed = if meta.len() > MAX_FILE_BYTES {
        Err(format!("it is {} bytes, the limit is {MAX_STATE_BYTES}", meta.len()))
    } else {
        std::fs::read(path).map_err(|e| e.to_string()).and_then(|raw| parse(&raw))
    };
    match parsed {
        Ok(state) => {
            info!(stream, file = %path.display(), bytes = state.len(), "stream.state_restored");
            Restored { state: Some(state), problem: None }
        }
        Err(why) => {
            let aside = aside_name(path);
            let moved = std::fs::rename(path, &aside).is_ok();
            let problem = format!(
                "the state file {} cannot be used ({why}); {} the state starts empty",
                path.display(),
                if moved {
                    format!("it was moved to {};", aside.display())
                } else {
                    "it could not be moved aside;".into()
                }
            );
            error!(stream, file = %path.display(), reason = %why, moved, "stream.state_corrupt");
            none(Some(problem))
        }
    }
}

fn aside_name(path: &Path) -> PathBuf {
    let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    path.with_file_name(format!("{name}.corrupt"))
}

fn parse(raw: &[u8]) -> Result<String, String> {
    let raw = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw);
    let doc: Json = serde_json::from_slice(raw).map_err(|e| format!("not JSON: {e}"))?;
    let obj = doc.as_object().ok_or("not a JSON object")?;
    match obj.get("format").and_then(Json::as_i64) {
        Some(FORMAT) => {}
        Some(other) => return Err(format!("format {other}, this version reads {FORMAT}")),
        None => return Err("no format number".into()),
    }
    let state = obj.get("state").filter(|s| s.is_object()).ok_or("no state object")?;
    let text = state.to_string();
    if text.len() > MAX_STATE_BYTES {
        return Err(format!("the state is {} bytes, the limit is {MAX_STATE_BYTES}", text.len()));
    }
    Ok(text)
}

/// Why a state was not written.
#[derive(Debug, Clone, PartialEq)]
pub enum SaveError {
    /// Over [`MAX_STATE_BYTES`]: nothing was written, the last file stays.
    TooLarge(usize),
    Io(String),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveError::TooLarge(n) => {
                write!(f, "the state is {n} bytes, over the limit of {MAX_STATE_BYTES}; not saved")
            }
            SaveError::Io(e) => write!(f, "the state file could not be written: {e}"),
        }
    }
}

/// Write the state `state` (a JSON object as text) of `stream` to `path`, atomically.
pub fn save(path: &Path, stream: &str, state: &str, saved_at: &str) -> Result<(), SaveError> {
    if state.len() > MAX_STATE_BYTES {
        warn!(stream, bytes = state.len(), "stream.state_too_large");
        return Err(SaveError::TooLarge(state.len()));
    }
    let state: Json = serde_json::from_str(state).map_err(|e| SaveError::Io(format!("the state is not JSON: {e}")))?;
    let doc = json!({"format": FORMAT, "stream": stream, "saved_at": saved_at, "state": state});
    write_atomic(path, &doc.to_string()).map_err(|e| {
        warn!(stream, file = %path.display(), error = %e, "stream.state_write_failed");
        SaveError::Io(e.to_string())
    })
}

/// Delete the state files in `dir` of streams that are not in `keep` (the streams that persist). Returns the ids removed.
pub fn remove_stale(dir: &Path, keep: &dyn Fn(&str) -> bool) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut gone = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".json") else { continue };
        if !keep(id) && std::fs::remove_file(e.path()).is_ok() {
            info!(stream = id, "stream.state_removed");
            gone.push(id.to_string());
        }
    }
    gone.sort();
    gone
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("opentag-script-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_state_is_written_and_read_back() {
        let d = dir("roundtrip");
        let f = d.join("s.json");
        assert_eq!(load(&f, "s"), Restored { state: None, problem: None }, "no file is a first start");
        save(&f, "s", r#"{"n":3,"a":[1,"x"]}"#, "2026-12-01T00:00:00Z").unwrap();
        let r = load(&f, "s");
        assert_eq!(serde_json::from_str::<Json>(&r.state.unwrap()).unwrap(), json!({"n": 3, "a": [1, "x"]}));
        assert!(r.problem.is_none());
        assert!(!d.join(".s.json.tmp").exists(), "no temporary file is left");
    }

    #[test]
    fn a_file_that_cannot_be_used_is_moved_aside() {
        let d = dir("corrupt");
        let f = d.join("s.json");
        for (n, text) in [
            ("not json", "{oops".to_string()),
            ("array", "[1]".to_string()),
            ("no format", r#"{"state":{}}"#.to_string()),
            ("other format", r#"{"format":9,"state":{}}"#.to_string()),
            ("no state", r#"{"format":1}"#.to_string()),
            ("state not an object", r#"{"format":1,"state":3}"#.to_string()),
            ("too big", format!(r#"{{"format":1,"state":{{"x":"{}"}}}}"#, "a".repeat(MAX_STATE_BYTES))),
        ] {
            std::fs::write(&f, text).unwrap();
            let r = load(&f, "s");
            assert!(r.state.is_none() && r.problem.is_some(), "{n}: {r:?}");
            assert!(!f.exists(), "{n}: moved");
            assert!(d.join("s.json.corrupt").exists(), "{n}: aside");
        }
    }

    #[test]
    fn a_state_over_the_limit_is_not_written() {
        let d = dir("big");
        let f = d.join("s.json");
        save(&f, "s", r#"{"n":1}"#, "t").unwrap();
        let big = format!(r#"{{"x":"{}"}}"#, "a".repeat(MAX_STATE_BYTES));
        assert!(matches!(save(&f, "s", &big, "t"), Err(SaveError::TooLarge(_))));
        assert!(load(&f, "s").state.unwrap().contains("\"n\":1"), "the last file stays");
    }

    #[test]
    fn stale_files_are_removed() {
        let d = dir("stale");
        for id in ["a", "b", "c"] {
            save(&d.join(format!("{id}.json")), id, "{}", "t").unwrap();
        }
        std::fs::write(d.join("b.json.corrupt"), "x").unwrap();
        assert_eq!(remove_stale(&d, &|id| id == "b"), ["a", "c"]);
        assert!(d.join("b.json").exists() && d.join("b.json.corrupt").exists() && !d.join("a.json").exists());
    }
}
