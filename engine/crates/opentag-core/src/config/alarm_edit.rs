//! The `alarms` of a project through the API (docs/spec/alarms.md section 8), edited like every list
//! ([`list_edit`](super::list_edit)). A new or changed definition must name a tag that exists and fits its type; one that
//! lost its tag later stays listed and is reported with the list.

use std::path::Path;
use std::sync::OnceLock;

use serde_json::{json, Value as Json};

use super::alarms::{tag_problem, AlarmSpec};
use super::cache::{from_loaded, DirCache};
use super::list_edit::{read_list, stored, ListItem};
use super::loader::{is_v2, LoadedConfig};
use super::writes::WriteFailure;

impl ListItem for AlarmSpec {
    const KEY: &'static str = "alarms";
    const ANSWER: &'static str = "definitions";
    const PATH: &'static str = "/api/v1/alarms/definitions";
    const AUDIT: &'static str = "alarm";
    const NOUN: &'static str = "alarm";

    fn id(&self) -> &str {
        &self.id
    }

    fn validate(&self, at: &str) -> Result<(), String> {
        self.validate(at)
    }

    fn problem_in(project: &LoadedConfig, id: &str) -> Option<String> {
        let alarm = project.alarms.iter().find(|a| a.id == id)?;
        tag_problem(alarm, &project.tag_channels()).map(|why| format!("alarms[0] ({id}).tag: {why}"))
    }
}

/// The definitions as [`read_list`] gives them, with `problems: [{id, message}]`.
pub fn read_alarms(dir: &Path) -> Result<Json, WriteFailure> {
    let mut list = read_list::<AlarmSpec>(dir)?;
    list["problems"] = if is_v2(dir) { json!(problems(dir)?) } else { json!([]) };
    Ok(list)
}

/// The definitions whose tag is gone or does not fit. They come from the alarms of the same files, so they are kept
/// with them (D-655).
fn problems(dir: &Path) -> Result<Vec<Json>, WriteFailure> {
    static PROBLEMS: OnceLock<DirCache<Result<Vec<Json>, String>>> = OnceLock::new();
    let alarms = stored::<AlarmSpec>(dir)?;
    let found = from_loaded(PROBLEMS.get_or_init(Default::default), dir, |project| {
        let channels = project.tag_channels();
        let problem = |a: &AlarmSpec| tag_problem(a, &channels).map(|why| json!({"id": a.id, "message": why}));
        alarms.iter().filter_map(problem).collect()
    });
    Ok(found.unwrap_or_else(|e| vec![json!({"id": null, "message": format!("the configuration does not load: {e}")})]))
}
