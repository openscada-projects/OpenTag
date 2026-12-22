//! `opentag-engine init`: a fresh configuration is a project v2 (ADR-0013): `project.json` with no channels and a
//! `node.yaml` with the node's settings. Secrets are never written: the API token and the broker password are named
//! by environment variables.

use std::fs;
use std::path::{Path, PathBuf};

use super::kep_import::project_v2_text;
use super::loader::{load_config, LEGACY_FILES, NODE_FILE, PROJECT_FILE};
use super::models::ProjectV2;

/// The file that shows that `dir` holds a configuration already, one of the refused old layout included.
pub fn existing(dir: &Path) -> Option<&'static str> {
    [PROJECT_FILE, NODE_FILE].into_iter().chain(LEGACY_FILES).find(|name| dir.join(name).exists())
}

/// What `init` writes into `dir` (created when missing): the two files, loaded back before the call returns.
/// A directory that holds any configuration file is refused, nothing is written.
pub fn init(dir: &Path, instance: &str, title: &str) -> Result<Vec<PathBuf>, String> {
    if let Some(name) = existing(dir) {
        return Err(format!(
            "{} already holds a configuration ({name} exists); init writes a new project into an empty directory",
            dir.display()
        ));
    }
    if instance.is_empty() || !instance.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        return Err(format!("the instance name {instance:?} must be letters, digits, '-', '_' or '.'"));
    }
    let project = ProjectV2 {
        version: 2,
        revision: 1,
        generated_from: None,
        generated_at: None,
        name: None,
        title: title.to_string(),
        channels: Vec::new(),
        excluded: Vec::new(),
        streams: Vec::new(),
        derived: Vec::new(),
        alarms: Vec::new(),
        log_groups: Vec::new(),
    };
    project.validate()?;
    let node = format!(
        "# node.yaml: what differs per node. Secrets are never stored here: only the NAMES of environment variables.\n\
         instance: {instance}\n\
         \n\
         mqtt:\n\
         \x20 host: localhost\n\
         \x20 port: 1883\n\
         \x20 password_env: OPENTAG_MQTT_PASSWORD\n\
         \n\
         saf:\n\
         \x20 path: data/saf.sqlite\n\
         \n\
         api:\n\
         \x20 bind: 127.0.0.1\n\
         \x20 port: 8080\n\
         \x20 token_env: OPENTAG_API_TOKEN   # the admin token of the web UI and API; set it before `run`\n\
         \x20 audit_log: data/audit.jsonl\n"
    );
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let files = [(PROJECT_FILE, project_v2_text(&project)), (NODE_FILE, node)];
    for (name, text) in &files {
        fs::write(dir.join(name), text).map_err(|e| format!("cannot write {name}: {e}"))?;
    }
    // what was written must load as the engine will load it
    if let Err(e) = load_config(dir) {
        for (name, _) in &files {
            let _ = fs::remove_file(dir.join(name));
        }
        return Err(format!("the new configuration does not load: {e}"));
    }
    Ok(files.iter().map(|(n, _)| dir.join(n)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_writes_a_project_that_loads_and_refuses_a_second_time() {
        let d = std::env::temp_dir().join(format!("opentag-init-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let files = init(&d.join("cfg"), "plant-1", "Plant").unwrap();
        assert_eq!(files.len(), 2);
        let loaded = load_config(&d.join("cfg")).unwrap();
        assert!(loaded.channels.is_empty());
        let text = fs::read_to_string(d.join("cfg/node.yaml")).unwrap();
        assert!(text.contains("token_env: OPENTAG_API_TOKEN") && !text.contains("password:"), "{text}");
        let before = fs::read(d.join("cfg/project.json")).unwrap();
        let e = init(&d.join("cfg"), "other", "").unwrap_err();
        assert!(e.contains("already holds a configuration"), "{e}");
        assert_eq!(fs::read(d.join("cfg/project.json")).unwrap(), before);
        assert!(init(&d.join("bad"), "no spaces", "").is_err() && !d.join("bad").exists());
        fs::remove_dir_all(&d).unwrap();
    }
}
