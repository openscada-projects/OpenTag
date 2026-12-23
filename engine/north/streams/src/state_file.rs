//! The small JSON files that keep state across a restart: the totals of the totalizers and `ctx.state` of the scripts.
//!
//! They are objects with the number of their layout in `format`, and [`opentag_core::files::replace`] writes them. A file
//! that cannot be used never stops the engine: it is moved to `<file>.corrupt`, what it held starts over, and the reason is
//! in the log and in the API.

use std::path::Path;

use serde_json::{Map, Value as Json};

/// The object in a state file of layout `format`, or why the file cannot be used.
pub fn parse(raw: &[u8], format: i64) -> Result<Map<String, Json>, String> {
    let raw = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw);
    let doc: Json = serde_json::from_slice(raw).map_err(|e| format!("not JSON: {e}"))?;
    let Json::Object(doc) = doc else { return Err("not a JSON object".into()) };
    match doc.get("format").and_then(Json::as_i64) {
        Some(found) if found == format => Ok(doc),
        Some(other) => Err(format!("format {other}, this version reads {format}")),
        None => Err("no format number".into()),
    }
}

/// Move a state file that cannot be used out of the way. Returns whether that worked and what to tell a person, which ends
/// with `then`: what starts over.
pub fn set_aside(path: &Path, why: &str, then: &str) -> (bool, String) {
    let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let aside = path.with_file_name(format!("{name}.corrupt"));
    let moved = std::fs::rename(path, &aside).is_ok();
    let what = match moved {
        true => format!("it was moved to {}", aside.display()),
        false => "it could not be moved aside".to_string(),
    };
    (moved, format!("the state file {} cannot be used ({why}); {what}; {then}", path.display()))
}
