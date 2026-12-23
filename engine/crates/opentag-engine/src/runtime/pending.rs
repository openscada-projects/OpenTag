//! What a reload would change: the configuration on disk against the one that runs (`GET /api/v1/project/pending`).

use std::sync::Mutex;

use serde_json::{json, Value};

use opentag_core::config::{config_revision, load_config, Channel, LoadedConfig};
use opentag_core::sync::{lock, rlock};

use super::Poller;

/// The parts of `node.yaml` a reload does not apply, or not entirely: they need a restart.
const NEED_A_RESTART: [&str; 5] = ["instance", "log_level", "mqtt", "saf", "api"];

/// The last answer with the revisions, on disk and running, that it is for.
#[derive(Default)]
pub(super) struct Pending(Mutex<Option<([String; 2], Value)>>);

impl Poller {
    /// `{available, revision, disk_valid, error, channels: {added, removed, changed}, poller_changed, restart_needed,
    /// pending_reload}`. Files whose bytes changed but whose content did not (a comment) are not pending. Files that do not load
    /// are: a reload would fail and keep the configuration that runs.
    pub(super) fn config_status_json(&self) -> Value {
        let revisions = [config_revision(&self.config_dir), self.loaded_revision()];
        if let Some((_, answer)) = lock(&self.pending.0).as_ref().filter(|(for_, _)| *for_ == revisions) {
            return answer.clone();
        }
        let [disk, running] = &revisions;
        let mut answer = json!({"available": true, "revision": disk, "disk_valid": true, "error": null,
            "channels": {"added": [], "removed": [], "changed": []}, "poller_changed": [], "restart_needed": [],
            "pending_reload": false});
        if disk != running {
            match load_config(&self.config_dir) {
                Err(e) => {
                    answer["disk_valid"] = json!(false);
                    answer["error"] = json!(e.to_string().lines().next().unwrap_or_default());
                    answer["pending_reload"] = json!(true);
                }
                Ok(new) => compare(&rlock(&self.loaded), &new, &mut answer),
            }
        }
        *lock(&self.pending.0) = Some((revisions, answer.clone()));
        answer
    }
}

fn compare(running: &LoadedConfig, disk: &LoadedConfig, answer: &mut Value) {
    fn find<'a>(channels: &'a [Channel], name: &str) -> Option<&'a Channel> {
        channels.iter().find(|c| c.name == name)
    }
    let (old, new) = (&running.channels, &disk.channels);
    let names = |channels: &[Channel], wanted: &dyn Fn(&Channel) -> bool| -> Vec<String> {
        channels.iter().filter(|c| wanted(c)).map(|c| c.name.clone()).collect()
    };
    let added = names(new, &|c| find(old, &c.name).is_none());
    let removed = names(old, &|c| find(new, &c.name).is_none());
    let changed = names(new, &|c| find(old, &c.name).is_some_and(|o| o != c));
    let (node, new_node) = (json!(running.poller), json!(disk.poller));
    let sections = node.as_object().into_iter().flatten();
    let node_changed: Vec<&String> =
        sections.filter(|(name, value)| new_node.get(name) != Some(value)).map(|(name, _)| name).collect();
    let restart: Vec<&&String> = node_changed.iter().filter(|name| NEED_A_RESTART.contains(&name.as_str())).collect();
    // What a reload applies besides the channels (D-685, D-736). Every field has a name here, so a new part of the project does
    // not compile until somebody decides whether it waits for a reload.
    let LoadedConfig {
        poller: _,
        channels: _,
        excluded: _,
        warnings: _,
        project_name,
        project_title,
        derived,
        alarms,
        log_groups,
        streams,
    } = running;
    let rest_changed = (project_name, project_title) != (&disk.project_name, &disk.project_title)
        || *derived != disk.derived
        || *alarms != disk.alarms
        || *log_groups != disk.log_groups
        || *streams != disk.streams;
    let pending =
        [&added, &removed, &changed].iter().any(|names| !names.is_empty()) || !node_changed.is_empty() || rest_changed;
    answer["pending_reload"] = json!(pending);
    answer["restart_needed"] = json!(restart);
    answer["poller_changed"] = json!(node_changed);
    answer["channels"] = json!({"added": added, "removed": removed, "changed": changed});
}
