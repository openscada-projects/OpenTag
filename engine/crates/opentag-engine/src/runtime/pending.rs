//! What a reload would change: the configuration on disk against the one that runs (`GET /api/v1/project/pending`).

use std::collections::BTreeSet;
use std::sync::Mutex;

use serde_json::{json, Map, Value};

use opentag_core::config::{config_revision, load_config, ui_env, Channel, LoadedConfig};
use opentag_core::secrets;
use opentag_core::sync::{lock, rlock};

use super::Poller;

/// The parts of `node.yaml` a reload does not apply, or not entirely: they need a restart.
const NEED_A_RESTART: [&str; 5] = ["instance", "log_level", "mqtt", "saf", "api"];

/// The last answer with the revisions, on disk and running, that it is for, and whether a secret waited for a reload.
#[derive(Default)]
pub(super) struct Pending(Mutex<Option<(State, Value)>>);

type State = ([String; 2], bool);

impl Poller {
    /// `{available, revision, disk_valid, error, channels: {added, removed, changed}, poller_changed, restart_needed,
    /// pending_reload}`. Files whose bytes changed but whose content did not (a comment) are not pending. Files that do not load
    /// are: a reload would fail and keep the configuration that runs. A secret of a connection that was changed in the web UI is a
    /// change of `connections`; the revision says nothing about it.
    pub(super) fn config_status_json(&self) -> Value {
        let revisions = [config_revision(&self.config_dir), self.loaded_revision()];
        let state = (revisions, self.a_secret_waits());
        if let Some((_, answer)) = lock(&self.pending.0).as_ref().filter(|(for_, _)| *for_ == state) {
            return answer.clone();
        }
        let ([disk, running], secret_waits) = &state;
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
        if *secret_waits {
            answer["pending_reload"] = json!(true);
            let changed = answer["poller_changed"].as_array_mut().expect("a list");
            if !changed.contains(&json!("connections")) {
                changed.push(json!("connections"));
            }
        }
        *lock(&self.pending.0) = Some((state, answer.clone()));
        answer
    }

    /// Does a connection that is loaded have another secret after a reload?
    fn a_secret_waits(&self) -> bool {
        let Some(stored) = ui_env::stored(&self.config_dir) else { return false };
        let waiting = secrets::waiting(&stored);
        !waiting.is_empty()
            && rlock(&self.loaded)
                .poller
                .connections
                .values()
                .any(|c| c.variables().iter().any(|v| waiting.contains(*v)))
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
    // of both: a section that says nothing is left out, such as `connections` before the first one is made
    let sections: BTreeSet<&String> =
        [&node, &new_node].into_iter().filter_map(Value::as_object).flat_map(Map::keys).collect();
    let node_changed: Vec<&String> = sections.into_iter().filter(|name| node.get(name) != new_node.get(name)).collect();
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
