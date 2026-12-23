//! First-login setup from the web UI: the API token and the MQTT broker settings.
//!
//! Secrets never go into `node.yaml`, which keeps only the NAMES of environment variables. The setup writes the
//! values to `opentag.ui.env` next to it ([`ui_env`](super::ui_env)).

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value as Json};

use super::loader::{load_node, NODE_FILE};
use super::models::MqttCfg;
use super::ui_env::{self, UiEnv, UI_ENV_FILE};
use crate::secrets;

/// The shortest token the setup accepts.
pub const MIN_TOKEN_LEN: usize = 12;
const MAX_TOKEN_LEN: usize = 256;
/// The password variable written when `node.yaml` names none.
const DEFAULT_PASSWORD_ENV: &str = "OPENTAG_MQTT_PASSWORD";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupError {
    /// What was asked is not acceptable (400).
    Invalid(String),
    /// The files could not be written (500).
    Io(String),
}

/// The broker settings the setup page sets. `None` leaves a field as `node.yaml` has it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MqttSetup {
    pub host: Option<String>,
    pub port: Option<i64>,
    pub tls: Option<bool>,
    /// `Some("")` clears the user name.
    pub username: Option<String>,
    /// `Some("")` or `None` keeps the stored password; a value replaces it.
    pub password: Option<String>,
    pub topic_prefix: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetupRequest {
    /// The admin token to set; `None` sets none (the MQTT settings alone).
    pub token: Option<String>,
    pub mqtt: Option<MqttSetup>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupOutcome {
    /// The variable the token is stored under (`api.token_env`).
    pub token_env: String,
    /// The MQTT connection settings changed: the broker link is built at start, so the engine must be restarted.
    pub mqtt_restart_needed: bool,
    /// What was written, for the audit log.
    pub files: Vec<PathBuf>,
}

/// What the setup page shows: the broker settings now in `node.yaml`, never a secret.
pub fn current(dir: &Path) -> Result<Json, String> {
    let node = load_node(&dir.join(NODE_FILE)).map_err(|e| e.to_string())?;
    let m = &node.mqtt;
    let stored = ui_env::stored(dir).unwrap_or_default();
    let password_set = m.password_env.as_deref().is_some_and(|name| {
        secrets::of_environment(name).is_some() || stored.get(name).is_some_and(|value| !value.is_empty())
    });
    Ok(json!({
        "host": m.host, "port": m.port, "tls": m.tls, "username": m.username,
        "topic_prefix": m.topic_prefix, "password_set": password_set,
        "token_env": node.api.token_env,
    }))
}

/// Check a token the way the bearer header will carry it.
pub fn check_token(token: &str) -> Result<(), SetupError> {
    let n = token.chars().count();
    if n < MIN_TOKEN_LEN {
        return Err(SetupError::Invalid(format!("the token needs at least {MIN_TOKEN_LEN} characters")));
    }
    if token.len() > MAX_TOKEN_LEN {
        return Err(SetupError::Invalid(format!("the token may have at most {MAX_TOKEN_LEN} characters")));
    }
    if token.chars().any(|c| c.is_whitespace() || c.is_control()) || !token.is_ascii() {
        return Err(SetupError::Invalid("the token may use visible ASCII characters only, no spaces".into()));
    }
    Ok(())
}

/// Write the setup: the env file first, then `node.yaml` (kept as `node.yaml.bak`). Nothing is written when a
/// value is refused, and the env file is put back when `node.yaml` cannot be written.
pub fn apply(dir: &Path, req: &SetupRequest) -> Result<SetupOutcome, SetupError> {
    let node_path = dir.join(NODE_FILE);
    let node = load_node(&node_path).map_err(|e| SetupError::Invalid(e.to_string()))?;
    let token_env = node.api.token_env.clone();
    if let Some(t) = &req.token {
        check_token(t)?;
    }

    // the new mqtt block, validated as the engine will load it
    let mut env_updates: Vec<(String, String)> = Vec::new();
    let mut new_node: Option<String> = None;
    let mut restart = false;
    if let Some(m) = &req.mqtt {
        let old_text = fs::read_to_string(&node_path).unwrap_or_default();
        let mut block = old_mqtt_map(&old_text)?;
        let set = |block: &mut serde_json::Map<String, Json>, key: &str, v: Json| {
            block.insert(key.to_string(), v);
        };
        if let Some(h) = &m.host {
            let h = h.trim();
            if h.is_empty() || h.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(SetupError::Invalid("the broker host must be a name or an address".into()));
            }
            set(&mut block, "host", json!(h));
        }
        if let Some(p) = m.port {
            if !(1..=65535).contains(&p) {
                return Err(SetupError::Invalid(format!("the broker port {p} is not between 1 and 65535")));
            }
            set(&mut block, "port", json!(p));
        }
        if let Some(t) = m.tls {
            set(&mut block, "tls", json!(t));
        }
        if let Some(u) = &m.username {
            if u.is_empty() {
                block.remove("username");
            } else {
                set(&mut block, "username", json!(u));
            }
        }
        if let Some(t) = &m.topic_prefix {
            set(&mut block, "topic_prefix", json!(t.trim()));
        }
        if let Some(pw) = m.password.as_deref().filter(|p| !p.is_empty()) {
            let name = node.mqtt.password_env.clone().unwrap_or_else(|| DEFAULT_PASSWORD_ENV.to_string());
            set(&mut block, "password_env", json!(name));
            env_updates.push((name, pw.to_string()));
        }
        let cfg: MqttCfg = serde_json::from_value(Json::Object(block.clone()))
            .map_err(|e| SetupError::Invalid(format!("mqtt: {e}")))?;
        cfg.validate().map_err(|e| SetupError::Invalid(format!("mqtt: {e}")))?;
        restart = cfg != node.mqtt || !env_updates.is_empty();
        let yaml = serde_yaml_ng::to_string(&json!({ "mqtt": Json::Object(block) }))
            .map_err(|e| SetupError::Io(format!("cannot write the mqtt block: {e}")))?;
        new_node = Some(replace_mqtt_block(&old_text, &yaml));
    }
    if let Some(t) = &req.token {
        env_updates.push((token_env.clone(), t.clone()));
    }

    let mut env = UiEnv::read(dir).map_err(|e| SetupError::Io(format!("cannot read {UI_ENV_FILE}: {e}")))?;
    for (name, value) in &env_updates {
        env.set(name, value).map_err(SetupError::Invalid)?;
    }
    let mut files = Vec::new();
    if !env_updates.is_empty() {
        env.write().map_err(|e| SetupError::Io(format!("cannot write {UI_ENV_FILE}: {e}")))?;
        files.push(dir.join(UI_ENV_FILE));
    }
    if let Some(text) = new_node {
        if let Err(e) = super::writer::write_files(dir, &[(NODE_FILE, &text)]) {
            if !env_updates.is_empty() {
                env.undo();
            }
            return Err(SetupError::Io(format!("cannot write {NODE_FILE}: {}", e.message())));
        }
        files.push(node_path);
    }
    Ok(SetupOutcome { token_env, mqtt_restart_needed: restart, files })
}

/// The `mqtt:` mapping now in the text (empty when there is none).
fn old_mqtt_map(text: &str) -> Result<serde_json::Map<String, Json>, SetupError> {
    let Some((start, end)) = mqtt_block_lines(text) else { return Ok(Default::default()) };
    let block: String = text.lines().skip(start).take(end - start).collect::<Vec<_>>().join("\n");
    let v: Json = serde_yaml_ng::from_str(&block).map_err(|e| SetupError::Invalid(format!("node.yaml mqtt: {e}")))?;
    match v.get("mqtt") {
        Some(Json::Object(m)) => Ok(m.clone()),
        _ => Ok(Default::default()),
    }
}

/// The line range of the top-level `mqtt:` key: from its line to just before the next top-level line.
fn mqtt_block_lines(text: &str) -> Option<(usize, usize)> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().position(|l| l.starts_with("mqtt:"))?;
    let end = lines[start + 1..]
        .iter()
        .position(|l| !l.is_empty() && !l.starts_with([' ', '\t']))
        .map_or(lines.len(), |i| start + 1 + i);
    // blank lines that trail the block belong to the gap before the next key
    let mut end = end;
    while end > start + 1 && lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    Some((start, end))
}

/// `text` with its `mqtt:` block replaced by `block` (added at the end when there is none). Every other line,
/// comments included, stays.
fn replace_mqtt_block(text: &str, block: &str) -> String {
    let block = block.trim_end();
    let Some((start, end)) = mqtt_block_lines(text) else {
        let mut out = text.trim_end().to_string();
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(block);
        out.push('\n');
        return out;
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<&str> = lines[..start].to_vec();
    out.extend(block.lines());
    out.extend(&lines[end..]);
    let mut s = out.join("\n");
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::ui_env::parse_env;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("opentag-setup-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    const NODE: &str = "# my node\ninstance: t1\n\nmqtt:\n  host: localhost\n  port: 1883\n  qos: 0\n\n# the api\napi:\n  port: 8080\n";

    #[test]
    fn token_rules() {
        assert!(check_token("short").is_err());
        assert!(check_token("has a space in it ok").is_err());
        assert!(check_token("ünïcödé-token-123").is_err());
        assert!(check_token("a-good-token-1234").is_ok());
    }

    #[test]
    fn setup_writes_the_env_file_and_only_the_mqtt_block() {
        let d = dir("full");
        fs::write(d.join("node.yaml"), NODE).unwrap();
        let req = SetupRequest {
            token: Some("my-secret-token-1".into()),
            mqtt: Some(MqttSetup {
                host: Some("broker.example".into()),
                port: Some(8883),
                tls: Some(true),
                username: Some("opentag".into()),
                password: Some("p w#d".into()),
                topic_prefix: None,
            }),
        };
        let out = apply(&d, &req).unwrap();
        assert!(out.mqtt_restart_needed);
        assert_eq!(out.token_env, "OPENTAG_API_TOKEN");
        let env = fs::read_to_string(d.join(UI_ENV_FILE)).unwrap();
        let pairs: BTreeMap<_, _> = parse_env(&env).into_iter().collect();
        assert_eq!(pairs["OPENTAG_API_TOKEN"], "my-secret-token-1");
        assert_eq!(pairs["OPENTAG_MQTT_PASSWORD"], "p w#d");
        let node = fs::read_to_string(d.join("node.yaml")).unwrap();
        assert!(node.contains("# my node") && node.contains("# the api") && node.contains("instance: t1"), "{node}");
        assert!(!node.contains("p w#d") && !node.contains("my-secret-token"), "{node}");
        let loaded = load_node(&d.join("node.yaml")).unwrap();
        assert_eq!(
            (loaded.mqtt.host.as_str(), loaded.mqtt.port, loaded.mqtt.tls, loaded.mqtt.qos),
            ("broker.example", 8883, true, 0)
        );
        assert_eq!(loaded.mqtt.username.as_deref(), Some("opentag"));
        assert_eq!(loaded.api.port, 8080);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(d.join(UI_ENV_FILE)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(current(&d).unwrap()["password_set"], true);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_refused_value_writes_nothing() {
        let d = dir("refuse");
        fs::write(d.join("node.yaml"), NODE).unwrap();
        for mqtt in [
            MqttSetup { port: Some(70000), ..Default::default() },
            MqttSetup { host: Some("a b".into()), ..Default::default() },
            MqttSetup { topic_prefix: Some("a/#".into()), ..Default::default() },
        ] {
            let r = SetupRequest { token: Some("my-secret-token-1".into()), mqtt: Some(mqtt) };
            assert!(matches!(apply(&d, &r), Err(SetupError::Invalid(_))));
        }
        assert!(!d.join(UI_ENV_FILE).exists());
        assert_eq!(fs::read_to_string(d.join("node.yaml")).unwrap(), NODE);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn token_alone_keeps_node_yaml_and_a_second_run_replaces_the_line() {
        let d = dir("tok");
        fs::write(d.join("node.yaml"), NODE).unwrap();
        let t = |s: &str| SetupRequest { token: Some(s.into()), mqtt: None };
        let out = apply(&d, &t("first-token-1234")).unwrap();
        assert!(!out.mqtt_restart_needed);
        apply(&d, &t("second-token-123")).unwrap();
        let env = fs::read_to_string(d.join(UI_ENV_FILE)).unwrap();
        assert_eq!(env.matches("OPENTAG_API_TOKEN").count(), 1, "{env}");
        assert!(env.contains("second-token-123"));
        assert_eq!(fs::read_to_string(d.join("node.yaml")).unwrap(), NODE);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_node_without_an_mqtt_block_gets_one_and_an_empty_username_clears_it() {
        let d = dir("add");
        fs::write(d.join("node.yaml"), "instance: t1\n").unwrap();
        let r = SetupRequest {
            token: None,
            mqtt: Some(MqttSetup { host: Some("10.0.0.5".into()), username: Some("u".into()), ..Default::default() }),
        };
        apply(&d, &r).unwrap();
        assert_eq!(load_node(&d.join("node.yaml")).unwrap().mqtt.username.as_deref(), Some("u"));
        let clear =
            SetupRequest { token: None, mqtt: Some(MqttSetup { username: Some(String::new()), ..Default::default() }) };
        apply(&d, &clear).unwrap();
        let n = load_node(&d.join("node.yaml")).unwrap();
        assert_eq!((n.mqtt.host.as_str(), n.mqtt.username), ("10.0.0.5", None));
        fs::remove_dir_all(&d).unwrap();
    }
}
