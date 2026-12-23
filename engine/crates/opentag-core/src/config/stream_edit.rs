//! The `streams` of a project through the API (RFC 0006, D-215), edited like every list ([`list_edit`](super::list_edit)):
//! the project is loaded with the change in place, so a stream's connection and the node's limits are checked too. The
//! connections themselves are settings of the node ([`connection_edit`](super::connection_edit)).

use super::list_edit::ListItem;
use super::streams::StreamSpec;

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
