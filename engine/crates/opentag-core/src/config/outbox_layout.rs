//! Where each durable agent's outbox lives (SAF-19, D-407) and the rule that no two share a file.
//!
//! | agent | file |
//! |---|---|
//! | `mqtt` | `saf.path` (default `data/saf.sqlite`) |
//! | `sparkplug` | `sparkplug.outbox`, else `<saf.dir>/sparkplug.sqlite` |
//! | `logger-<destination>` | `<logger outbox_dir>/<destination>.sqlite` |
//!
//! An outbox is one agent's queue: two agents on one file would drain each other's messages, so a node file that
//! names one file twice is refused when it loads.

use std::path::{Component, Path, PathBuf};

use super::models::PollerConfig;

/// The outbox files of the agents a node file configures: `(agent, file)`. A disabled Sparkplug node has none.
pub fn agent_files(cfg: &PollerConfig) -> Vec<(String, PathBuf)> {
    let mut out = vec![("mqtt".to_string(), PathBuf::from(&cfg.saf.path))];
    if cfg.sparkplug.enabled {
        out.push(("sparkplug".into(), cfg.sparkplug.outbox_path(&cfg.saf)));
    }
    let dir = cfg.logger.directory(&cfg.saf.path);
    for name in cfg.logger.destinations.keys() {
        out.push((format!("logger-{name}"), dir.join(format!("{name}.sqlite"))));
    }
    out
}

/// A path without `.` parts and with one kind of separator, for comparing two spellings of one file. (Symbolic links
/// and case folding are not resolved: they need the disk.)
pub fn normalized(p: &Path) -> PathBuf {
    p.components().filter(|c| !matches!(c, Component::CurDir)).collect()
}

/// `Err` names the first two agents that would share a file.
pub fn validate_distinct(cfg: &PollerConfig) -> Result<(), String> {
    let files = agent_files(cfg);
    for (i, (a, pa)) in files.iter().enumerate() {
        for (b, pb) in &files[i + 1..] {
            if normalized(pa) == normalized(pb) {
                return Err(format!(
                    "the {a} and {b} agents would share the outbox file {}: every agent needs its own (docs/northbound, store and forward)",
                    pa.display()
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(yaml: &str) -> PollerConfig {
        serde_yaml_ng::from_str(yaml).expect("config")
    }

    #[test]
    fn the_defaults_do_not_share_a_file() {
        let c = cfg("sparkplug: {enabled: true}\nlogger: {destinations: {db: {type: sqlite, path: x.db}}}");
        let files = agent_files(&c);
        assert_eq!(files[0], ("mqtt".into(), PathBuf::from("data/saf.sqlite")));
        assert_eq!(files[1], ("sparkplug".into(), PathBuf::from("data/outbox/sparkplug.sqlite")));
        assert_eq!(files[2], ("logger-db".into(), PathBuf::from("data/logger/db.sqlite")));
        assert!(validate_distinct(&c).is_ok());
    }

    #[test]
    fn two_agents_on_one_file_are_refused_however_it_is_spelled() {
        let c = cfg("sparkplug: {enabled: true, outbox: ./data/saf.sqlite}");
        let e = validate_distinct(&c).unwrap_err();
        assert!(e.contains("mqtt and sparkplug"), "{e}");
        let c = cfg("saf: {path: data/logger/db.sqlite}\nlogger: {outbox_dir: data/logger, destinations: {db: {type: sqlite, path: x.db}}}");
        assert!(validate_distinct(&c).unwrap_err().contains("mqtt and logger-db"));
        // a Sparkplug node that is off owns no file
        assert!(validate_distinct(&cfg("sparkplug: {outbox: data/saf.sqlite}")).is_ok());
    }
}
