//! The `derived` tags of a project through the API (docs/spec/derived-tags.md section 9), edited like every list
//! ([`list_edit`](super::list_edit)): the project is loaded with the change in place, so a missing input, a cycle or a
//! virtual device that is a real one is a 422 that names the field.

use serde_json::Value as Json;

use super::derived::DerivedSpec;
use super::list_edit::ListItem;

impl ListItem for DerivedSpec {
    const KEY: &'static str = "derived";
    const PATH: &'static str = "/api/v1/derived";
    const AUDIT: &'static str = "derived";
    const NOUN: &'static str = "derived tag";

    fn id(&self) -> &str {
        &self.id
    }

    fn validate(&self, at: &str) -> Result<(), String> {
        self.validate(&format!("{at} ({})", self.id))
    }

    /// Other derived tags with this one as an input.
    fn needed_by(list: &[Json], at: usize) -> Option<String> {
        let path = list[at]["path"].as_str().unwrap_or_default();
        let reads =
            |tag: &Json| tag["inputs"].as_object().is_some_and(|m| m.values().any(|v| v.as_str() == Some(path)));
        let users: Vec<&str> = list.iter().filter(|tag| reads(tag)).filter_map(|tag| tag["id"].as_str()).collect();
        (!users.is_empty()).then(|| {
            let id = list[at]["id"].as_str().unwrap_or_default();
            format!("derived tag {id:?} is an input of {}; delete or change those first", users.join(", "))
        })
    }
}
