//! The OPC UA server settings page (`GET /opcua-server`, `PUT /opcua-server/limits`). The limits (how many sessions,
//! subscriptions and monitored items the server accepts, the intervals and queue sizes) can be changed through the
//! API by an admin with `If-Match`; the security settings (endpoint, policies, anonymous, users, certificates) are
//! node settings that stay in the file (D-399): no route can open a port, switch anonymous on or name a user. The new
//! values are written into the `opcua_server:` block of `node.yaml` (project v2) or `poller.yaml` (v1), validated by
//! loading the node file as the engine would, and take effect at the next reload (`POST /reload`, which the pending
//! banner offers). Comments in the file are lost by the rewrite, the way the other YAML writes report it
//! (`comments_lost`, the old text in `<file>.bak`).

use std::fs;
use std::path::Path;

use serde_json::{json, Value as Json};
use serde_yaml_ng::{Mapping, Value as Yaml};

use super::audit::{Actor, AuditLog, Change};
use super::config_revision;
use super::loader::{is_v2, load_node, NODE_FILE, POLLER_FILE};
use super::models::{OpcUaServerCfg, PollerConfig};
use super::writer::{check_if_match, scratch_dir, write_files};
use super::writes::{yaml_has_comments, ConfigWriter, Outcome, WriteFailure};

/// The keys `PUT /opcua-server/limits` may set, with what each limits.
pub const LIMIT_KEYS: [&str; 11] = [
    "max_sessions",
    "max_subscriptions_per_session",
    "max_monitored_items",
    "max_monitored_items_per_subscription",
    "min_publishing_interval_ms",
    "min_sampling_interval_ms",
    "max_queue_size",
    "max_notifications_per_publish",
    "max_queued_notifications",
    "max_session_timeout_s",
    "max_references_per_browse",
];

fn node_file(dir: &Path) -> &'static str {
    if is_v2(dir) {
        NODE_FILE
    } else {
        POLLER_FILE
    }
}

/// The node's `opcua_server` settings as the engine loaded them (no secret is in them: users are environment
/// variable names), the keys the API may change, and the revision to send as `If-Match`.
pub fn read_settings(dir: &Path) -> Result<Json, WriteFailure> {
    let revision = config_revision(dir);
    let file = node_file(dir);
    let path = dir.join(file);
    let cfg: OpcUaServerCfg = if path.exists() {
        load_node(&path).map_err(|e| WriteFailure::new(409, e.to_string()))?.opcua_server
    } else {
        PollerConfig::default().opcua_server
    };
    let defaults = serde_json::to_value(OpcUaServerCfg::default()).unwrap_or(Json::Null);
    Ok(json!({
        "revision": revision,
        "file": file,
        "settings": serde_json::to_value(&cfg).unwrap_or(Json::Null),
        "defaults": defaults,
        "editable": LIMIT_KEYS,
    }))
}

impl ConfigWriter {
    /// `PUT /opcua-server/limits`: set some limits (the body is an object of whole numbers, only [`LIMIT_KEYS`]).
    pub fn put_opcua_limits(
        &self,
        audit: &AuditLog,
        actor: &Actor,
        body: &Json,
        if_match: Option<&str>,
    ) -> Result<Outcome, WriteFailure> {
        let Some(obj) = body.as_object().filter(|o| !o.is_empty()) else {
            return Err(WriteFailure::invalid("the body must be an object of limits", &["body"]));
        };
        for (k, v) in obj {
            if !LIMIT_KEYS.contains(&k.as_str()) {
                return Err(WriteFailure::invalid(
                    format!(
                        "{k}: not a limit the API changes; the security settings stay in {} (limits: {})",
                        node_file(&self.dir),
                        LIMIT_KEYS.join(", ")
                    ),
                    &["body", k],
                ));
            }
            if v.as_i64().is_none() {
                return Err(WriteFailure::invalid(format!("{k}: must be a whole number"), &["body", k]));
            }
        }
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let current = config_revision(&self.dir);
        check_if_match(if_match, &current)?;
        let file = node_file(&self.dir);
        let path = self.dir.join(file);
        let old_text = fs::read_to_string(&path).ok();
        let mut doc: Yaml = match old_text.as_deref().filter(|t| !t.trim().is_empty()) {
            Some(t) => serde_yaml_ng::from_str(t)
                .map_err(|e| WriteFailure::new(409, format!("{file} is not valid YAML ({e}); fix it by hand first")))?,
            None => Yaml::Mapping(Mapping::new()),
        };
        if doc.is_null() {
            doc = Yaml::Mapping(Mapping::new());
        }
        let Some(root) = doc.as_mapping_mut() else {
            return Err(WriteFailure::new(409, format!("{file} is not a mapping; fix it by hand first")));
        };
        let section = root.entry(Yaml::from("opcua_server")).or_insert_with(|| Yaml::Mapping(Mapping::new()));
        if section.is_null() {
            *section = Yaml::Mapping(Mapping::new());
        }
        let Some(section) = section.as_mapping_mut() else {
            return Err(WriteFailure::new(409, format!("{file}: opcua_server is not a mapping; fix it by hand first")));
        };
        let mut changes = Vec::new();
        for (k, v) in obj {
            let new = v.as_i64().unwrap_or_default();
            let old = section.get(k.as_str()).and_then(Yaml::as_i64);
            if old != Some(new) {
                changes.push(json!({"path": format!("opcua_server.{k}"), "old": old, "new": new}));
            }
            section.insert(Yaml::from(k.as_str()), Yaml::from(new));
        }
        let new_text = serde_yaml_ng::to_string(&doc).map_err(|e| WriteFailure::new(500, e.to_string()))?;
        // the node file as the engine would load it with the new text
        let probe = scratch_dir("opentag-probe-opcua");
        let checked = (|| {
            fs::create_dir_all(&probe).map_err(|e| WriteFailure::new(500, e.to_string()))?;
            fs::write(probe.join(file), &new_text).map_err(|e| WriteFailure::new(500, e.to_string()))?;
            load_node(&probe.join(file))
                .map(|_| ())
                .map_err(|e| WriteFailure::new(422, e.to_string().replace(&probe.display().to_string(), ".")))
        })();
        let _ = fs::remove_dir_all(&probe);
        checked?;
        let target = "opcua_server".to_string();
        if changes.is_empty() {
            return Ok(Outcome {
                action: "opcua_server.limits.update".into(),
                target,
                revision: current,
                files: Vec::new(),
                changes,
                warnings: Vec::new(),
                data: Json::Null,
                comments_lost: Vec::new(),
                references_updated: Vec::new(),
            });
        }
        let comments_lost =
            if old_text.as_deref().is_some_and(yaml_has_comments) { vec![file.to_string()] } else { Vec::new() };
        write_files(&self.dir, &[(file, &new_text)])?;
        let revision = config_revision(&self.dir);
        let entry = Change {
            action: "opcua_server.limits.update".into(),
            target: target.clone(),
            revision: Some(revision.clone()),
            files: Some(vec![file.to_string()]),
            changes: Some(changes.clone()),
            detail: (!comments_lost.is_empty()).then(|| json!({"comments_lost": comments_lost})),
        };
        if let Err(e) = audit.record(actor, &entry) {
            // an unaudited change is not made
            let restore = old_text.unwrap_or_default();
            let _ = write_files(&self.dir, &[(file, &restore)]);
            return Err(WriteFailure::new(
                503,
                format!("the audit log cannot be written, so the change was not made: {e}"),
            ));
        }
        Ok(Outcome {
            action: "opcua_server.limits.update".into(),
            target,
            revision,
            files: vec![file.to_string()],
            changes,
            warnings: vec!["applies at the next reload (POST /api/v1/reload)".into()],
            data: Json::Null,
            comments_lost,
            references_updated: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("opentag-opcua-edit-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn actor() -> Actor {
        Actor { who: "t".into(), role: "admin".into(), via: "api".into() }
    }

    #[test]
    fn limits_are_written_into_the_opcua_block_validated_and_audited() {
        let d = dir("put");
        fs::write(
            d.join("poller.yaml"),
            "# my node\ninstance: edge-1\nopcua_server:\n  enabled: true\n  anonymous: true\n",
        )
        .unwrap();
        fs::write(d.join("devices.json"), r#"{"version":1,"channels":[]}"#).unwrap();
        let w = ConfigWriter::new(&d);
        let audit = AuditLog::new(Some(d.join("audit.jsonl")));
        let rev = config_revision(&d);
        // no If-Match, a security key, a non-number and an invalid value are all refused and write nothing
        assert!(w.put_opcua_limits(&audit, &actor(), &json!({"max_sessions": 5}), None).is_err());
        let e = w.put_opcua_limits(&audit, &actor(), &json!({"anonymous": false}), Some(&rev)).unwrap_err();
        assert_eq!(e.status, 422, "{}", e.message);
        assert!(e.message.contains("anonymous"));
        assert_eq!(
            w.put_opcua_limits(&audit, &actor(), &json!({"max_sessions": "x"}), Some(&rev)).unwrap_err().status,
            422
        );
        let e = w.put_opcua_limits(&audit, &actor(), &json!({"max_queue_size": 1000}), Some(&rev)).unwrap_err();
        assert!(e.message.contains("max_queue_size"), "{}", e.message);
        assert_eq!(config_revision(&d), rev);
        // a good one
        let o = w
            .put_opcua_limits(&audit, &actor(), &json!({"max_sessions": 5, "max_queue_size": 10}), Some(&rev))
            .unwrap();
        assert_eq!(o.files, ["poller.yaml"]);
        assert_eq!(o.comments_lost, ["poller.yaml"], "the rewrite loses the comment and says so");
        let cfg = load_node(&d.join("poller.yaml")).unwrap();
        assert_eq!((cfg.opcua_server.max_sessions, cfg.opcua_server.max_queue_size), (5, 10));
        assert!(cfg.opcua_server.anonymous && cfg.instance == "edge-1", "the rest is untouched");
        assert!(d.join("poller.yaml.bak").exists());
        // the same values again change nothing
        let again = w.put_opcua_limits(&audit, &actor(), &json!({"max_sessions": 5}), Some(&o.revision)).unwrap();
        assert!(again.files.is_empty());
        let read = read_settings(&d).unwrap();
        assert_eq!(read["settings"]["max_sessions"], 5);
        assert_eq!(read["defaults"]["max_sessions"], 100);
        let _ = fs::remove_dir_all(&d);
    }
}
