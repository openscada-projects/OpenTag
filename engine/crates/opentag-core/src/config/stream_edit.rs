//! The `streams` of a project through the API (RFC 0006, D-215), edited like every list ([`list_edit`](super::list_edit)):
//! the project is loaded with the change in place, so a stream's connection and the node's limits are checked too. The
//! connections themselves are node settings and are only read here.

use std::path::Path;

use serde_json::{json, Value as Json};

use super::config_revision;
use super::list_edit::{stored, ListItem};
use super::loader::{load_node, NODE_FILE};
use super::streams::StreamSpec;
use super::writes::WriteFailure;

impl ListItem for StreamSpec {
    const KEY: &'static str = "streams";
    const PATH: &'static str = "/api/v1/streams";
    const AUDIT: &'static str = "stream";
    const NOUN: &'static str = "stream";

    fn id(&self) -> &str {
        &self.id
    }

    fn validate(&self, at: &str) -> Result<(), String> {
        self.validate(at)
    }
}

/// The node's connections: name, type and the streams that use each (no host, no secret).
pub fn read_connections(dir: &Path) -> Result<Json, WriteFailure> {
    let revision = config_revision(dir);
    let node = load_node(&dir.join(NODE_FILE)).map_err(|e| WriteFailure::new(409, e.to_string()))?;
    let streams = stored::<StreamSpec>(dir)?;
    let items: Vec<Json> = node
        .connections
        .iter()
        .map(|(name, c)| {
            let by: Vec<&str> = streams.iter().filter(|s| s.sink.connection() == name).map(|s| s.id.as_str()).collect();
            json!({"name": name, "type": c.kind(), "used_by": by})
        })
        .collect();
    Ok(json!({"revision": revision, "connections": items}))
}
