//! A stream for the tests of this folder, and what a change makes of it.

use serde_json::{json, Value};

use super::StreamSpec;

/// The example of RFC 0006.
pub fn good() -> Value {
    json!({"id": "plant-a-json", "name": "Plant A to the historian",
           "select": {"include": ["Plant A/**"], "exclude": ["**/_Debug*"]},
           "trigger": {"kind": "on_change", "deadband": {"percent": 0.5}, "heartbeat_ms": 60000},
           "shape": {"kind": "template", "content_type": "json", "template": "{\"v\": {{value}}}"},
           "sink": {"type": "mqtt", "connection": "historian", "topic": "plant-a/{{device.name | slug}}/data"}})
}

/// The example with `v` at `path`.
pub fn with(path: &[&str], v: Value) -> Value {
    let mut base = good();
    let mut cur = &mut base;
    for k in &path[..path.len() - 1] {
        cur = &mut cur[*k];
    }
    cur[path[path.len() - 1]] = v;
    base
}

pub fn stream(v: Value) -> Result<StreamSpec, String> {
    serde_json::from_value::<StreamSpec>(v).map_err(|e| e.to_string())
}

/// Why the stream is refused, when it is read or when it is checked.
pub fn problem(v: Value) -> String {
    match stream(v) {
        Ok(s) => s.validate("streams[0]").expect_err("expected a validation error"),
        Err(e) => e,
    }
}
