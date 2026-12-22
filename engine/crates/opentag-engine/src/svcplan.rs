//! The pure parts of the Windows service installer (#34, #57): which account the service runs as, the
//! `icacls` arguments for the ProgramData layout (RT-05), the starter config and the `opentag.env` parser.
//! No Windows calls here, so every line is unit-tested on Linux too; `winsvc.rs` runs the commands.

/// The account a service runs as. The default is `LocalService`: a built-in, low-privilege account with
/// no password that reaches the network as the machine's anonymous identity (enough for PLCs and a broker).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Account {
    LocalService,
    NetworkService,
    LocalSystem,
    /// `DOMAIN\user` or `.\user`, with a password (a managed service account passes an empty one).
    Named(String),
}

impl Account {
    /// `local-service`, `LocalService`, `NT AUTHORITY\LocalService` and the other spellings of the built-ins;
    /// anything else is a named account.
    pub fn parse(text: &str) -> Account {
        let key: String = text.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        match key.as_str() {
            "localservice" | "ntauthoritylocalservice" => Account::LocalService,
            "networkservice" | "ntauthoritynetworkservice" => Account::NetworkService,
            "localsystem" | "system" | "ntauthoritysystem" => Account::LocalSystem,
            _ => Account::Named(text.to_string()),
        }
    }

    /// The `lpServiceStartName` for the service control manager (`None` is LocalSystem).
    pub fn scm_name(&self) -> Option<String> {
        match self {
            Account::LocalService => Some(r"NT AUTHORITY\LocalService".into()),
            Account::NetworkService => Some(r"NT AUTHORITY\NetworkService".into()),
            Account::LocalSystem => None,
            Account::Named(n) => Some(n.clone()),
        }
    }

    /// How `icacls` names the account: well-known SIDs (the names are translated on a localised Windows).
    /// `None` for LocalSystem, which the layout grants anyway.
    pub fn icacls_name(&self) -> Option<String> {
        match self {
            Account::LocalService => Some("*S-1-5-19".into()),
            Account::NetworkService => Some("*S-1-5-20".into()),
            Account::LocalSystem => None,
            Account::Named(n) => Some(n.clone()),
        }
    }
}

const SYSTEM: &str = "*S-1-5-18";
const ADMINS: &str = "*S-1-5-32-544";

/// One `icacls` call per directory of `%ProgramData%\opentag` (RT-05), returned as argument lists.
///
/// - the root: inheritance off (ProgramData's "Users may read and create" is not inherited), Administrators
///   and SYSTEM full control, the service account read and execute only. `opentag.env` (secrets) lives
///   here, so the service reads it but cannot rewrite it, as on Linux (`/etc/opentag/opentag.env`);
/// - `config`, `data`, `logs`: the same, but the service account may modify (the API rewrites the project
///   files with `.bak` copies, the outbox and the log grow).
///
/// Ordinary users get nothing: they configure through the API with tokens, not through the files.
pub fn icacls_calls(root: &str, account: &Account) -> Vec<Vec<String>> {
    let grant = |dir: &str, rights: &str| -> Vec<String> {
        let mut args = vec![dir.to_string(), "/inheritance:r".into(), "/grant:r".into()];
        args.push(format!("{ADMINS}:(OI)(CI)F"));
        args.push("/grant:r".into());
        args.push(format!("{SYSTEM}:(OI)(CI)F"));
        if let Some(name) = account.icacls_name() {
            args.push("/grant:r".into());
            args.push(format!("{name}:(OI)(CI){rights}"));
        }
        args
    };
    let sep = if root.contains('\\') { '\\' } else { '/' };
    let mut calls = vec![grant(root, "RX")];
    for sub in ["config", "data", "logs"] {
        calls.push(grant(&format!("{root}{sep}{sub}"), "M"));
    }
    calls
}

/// The `node.yaml` a fresh install starts with: the API on the loopback interface (no token needed to
/// read, read-only until one is set), no broker, no devices. The service starts and shows an empty project.
pub const STARTER_NODE_YAML: &str = "\
# opentag starter configuration. Edit it, or use the web UI at http://127.0.0.1:8080/.
# Reference: docs/configuration. Reload with POST /reload or restart the service.
instance: opentag
log_level: INFO
api:
  bind: 127.0.0.1
  port: 8080
# Publish to an MQTT broker:
# mqtt:
#   host: broker.example
#   port: 1883
#   client_id: opentag
# store-and-forward outbox (relative to C:\\ProgramData\\opentag):
# saf:
#   path: data/saf.sqlite
";

/// The `project.json` of a fresh install: an empty project v2 (no channels), which the engine accepts.
pub const STARTER_PROJECT_JSON: &str =
    "{\"version\":2,\"revision\":1,\"title\":\"\",\"channels\":[],\"excluded\":[]}\n";

/// The `KEY=VALUE` lines of an environment file (the Windows twin of `EnvironmentFile=` in the systemd
/// unit): `#` comments, blank lines, an optional `export `, and one pair of single or double quotes.
/// Malformed lines are skipped.
pub fn parse_env_file(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let mut value = value.trim();
        for q in ['"', '\''] {
            if value.len() >= 2 && value.starts_with(q) && value.ends_with(q) {
                value = &value[1..value.len() - 1];
                break;
            }
        }
        out.push((key.to_string(), value.to_string()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_spellings() {
        assert_eq!(Account::parse("LocalService"), Account::LocalService);
        assert_eq!(Account::parse("local-service"), Account::LocalService);
        assert_eq!(Account::parse(r"NT AUTHORITY\NetworkService"), Account::NetworkService);
        assert_eq!(Account::parse("LocalSystem"), Account::LocalSystem);
        assert_eq!(Account::parse(r"PLANT\svc-opentag"), Account::Named(r"PLANT\svc-opentag".into()));
        assert_eq!(Account::LocalSystem.scm_name(), None);
        assert_eq!(Account::LocalService.scm_name().as_deref(), Some(r"NT AUTHORITY\LocalService"));
    }

    #[test]
    fn layout_acls_are_restrictive() {
        let calls = icacls_calls(r"C:\ProgramData\opentag", &Account::LocalService);
        assert_eq!(calls.len(), 4);
        // root: the service account reads, never writes (the secrets file stays out of its reach)
        assert_eq!(calls[0][0], r"C:\ProgramData\opentag");
        assert!(calls[0].contains(&"*S-1-5-19:(OI)(CI)RX".to_string()));
        for call in &calls {
            assert!(call.contains(&"/inheritance:r".to_string()), "inheritance must be cut: {call:?}");
            assert!(call.contains(&"*S-1-5-32-544:(OI)(CI)F".to_string()));
            assert!(call.contains(&"*S-1-5-18:(OI)(CI)F".to_string()));
            // nobody else: no Users, Everyone or Authenticated Users entry
            assert!(!call
                .iter()
                .any(|a| a.contains("S-1-5-32-545") || a.contains("S-1-1-0") || a.contains("S-1-5-11")));
        }
        for (call, sub) in calls[1..].iter().zip(["config", "data", "logs"]) {
            assert_eq!(call[0], format!(r"C:\ProgramData\opentag\{sub}"));
            assert!(call.contains(&"*S-1-5-19:(OI)(CI)M".to_string()));
        }
    }

    #[test]
    fn local_system_needs_no_extra_grant() {
        let calls = icacls_calls(r"C:\x", &Account::LocalSystem);
        assert!(calls.iter().all(|c| c.iter().filter(|a| a.contains("(OI)(CI)")).count() == 2));
    }

    #[test]
    fn env_file_parsing() {
        let text = "\u{feff}# secrets\nOPENTAG_API_TOKEN=abc123\n\nexport OPENTAG_MQTT_PASSWORD=\"p w=d\"\nQ='x'\nbad line\n=novalue\nEMPTY=\n";
        assert_eq!(
            parse_env_file(text),
            vec![
                ("OPENTAG_API_TOKEN".to_string(), "abc123".to_string()),
                ("OPENTAG_MQTT_PASSWORD".to_string(), "p w=d".to_string()),
                ("Q".to_string(), "x".to_string()),
                ("EMPTY".to_string(), String::new()),
            ]
        );
    }

    #[test]
    fn starter_config_loads_with_a_loopback_api() {
        let dir = std::env::temp_dir().join(format!("opentag-starter-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("node.yaml"), STARTER_NODE_YAML).unwrap();
        std::fs::write(dir.join("project.json"), STARTER_PROJECT_JSON).unwrap();
        let cfg = opentag_core::config::load_config(&dir).expect("the starter config loads");
        std::fs::remove_dir_all(&dir).ok();
        assert!(cfg.channels.is_empty());
        assert_eq!(cfg.poller.api.bind, "127.0.0.1");
        assert_eq!(cfg.poller.api.port, 8080);
    }
}
