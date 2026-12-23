//! What is left of the API tokens (RFC 0005 section 7): the settings in `node.yaml` that name them and the variables that still hold
//! their secrets. Those are the passwords of accounts in the clear, so `check` and the log ask to take them away, but not before
//! the accounts are on the disk.

use std::path::Path;

use crate::config::loader::{read_yaml, NODE_FILE};
use crate::config::ApiCfg;

/// The sentence about them, `None` when nothing is left. `saved`: the accounts made of the tokens are in the file `users`.
pub fn sentence(
    config_dir: &Path,
    api: &ApiCfg,
    env: &dyn Fn(&str) -> Option<String>,
    saved: bool,
    users: &Path,
) -> Option<String> {
    let settings = settings(config_dir);
    let is_set = |name: &&str| env(name).is_some_and(|value| !value.is_empty());
    let mut variables: Vec<&str> = Vec::new();
    for name in std::iter::once(&api.token_env).chain(api.tokens.iter().map(|t| &t.token_env)) {
        if !variables.contains(&name.as_str()) {
            variables.push(name);
        }
    }
    variables.retain(is_set);
    if !saved {
        // the variables may be set for the service only, so the settings alone are reason enough
        let all: Vec<&str> = settings.iter().copied().chain(variables).collect();
        return (!all.is_empty()).then(|| {
            format!(
                "the API tokens are still needed ({}): the accounts made of them are not in {} yet. The engine writes them there at \
                 its start; where it cannot, set api.users_file to a file that it can write",
                list(&all),
                users.display()
            )
        });
    }
    let mut to_do = Vec::new();
    if !settings.is_empty() {
        to_do.push(format!("take {} out of {NODE_FILE}", list(&settings)));
    }
    if !variables.is_empty() {
        let (it, holds) = if variables.len() == 1 { ("it", "holds a secret") } else { ("they", "hold secrets") };
        to_do.push(format!("unset {} where the engine gets it from ({it} still {holds})", list(&variables)));
    }
    (!to_do.is_empty())
        .then(|| format!("the API tokens are accounts now. When you are sure of the update, {}", to_do.join(", and ")))
}

/// The settings about tokens that are written in `node.yaml`, whether or not they say what the default is.
fn settings(config_dir: &Path) -> Vec<&'static str> {
    let node = read_yaml(&config_dir.join(NODE_FILE)).unwrap_or_default();
    let is_there = |key: &str| node.get("api").and_then(|api| api.get(key)).is_some_and(|v| !v.is_null());
    [("token_env", "api.token_env"), ("tokens", "api.tokens")]
        .into_iter()
        .filter(|(key, _)| is_there(key))
        .map(|(_, setting)| setting)
        .collect()
}

/// `a`, `a and b`, `a, b and c`.
fn list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::loader::node_from_text;

    /// The sentence for a node with these lines under `api:` and these variables.
    fn said(name: &str, api: &str, set: &[&str], saved: bool) -> Option<String> {
        let dir = std::env::temp_dir().join(format!("opentag-tokens-left-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let text = format!("instance: plant-1\n{api}");
        std::fs::write(dir.join(NODE_FILE), &text).unwrap();
        let node = node_from_text(&text).unwrap();
        let env = |name: &str| set.contains(&name).then(|| "a secret".to_string());
        let said = sentence(&dir, &node.api, &env, saved, Path::new("/etc/opentag/users.json"));
        std::fs::remove_dir_all(&dir).unwrap();
        said
    }

    const BOTH: &str =
        "api:\n  token_env: MY_TOKEN\n  tokens:\n    - {name: ops, role: operator, token_env: OPS_TOKEN}\n";

    #[test]
    fn a_node_without_tokens_hears_nothing_of_them() {
        for saved in [true, false] {
            assert_eq!(said("none", "", &["OPS_TOKEN"], saved), None);
            assert_eq!(said("none", "api: {port: 8080}\n", &[], saved), None);
        }
    }

    #[test]
    fn once_the_accounts_are_on_the_disk_the_settings_and_the_secrets_are_named() {
        let all = said("all", BOTH, &["MY_TOKEN", "OPS_TOKEN", "OPENTAG_API_TOKEN"], true).unwrap();
        assert!(all.contains("take api.token_env and api.tokens out of node.yaml"), "{all}");
        assert!(all.contains("unset MY_TOKEN and OPS_TOKEN") && !all.contains("OPENTAG_API_TOKEN"), "{all}");
        assert!(!all.contains("a secret "), "{all}");

        let default = said("default", "", &["OPENTAG_API_TOKEN"], true).unwrap();
        assert!(default.contains("unset OPENTAG_API_TOKEN") && !default.contains("node.yaml"), "{default}");
        let settings = said("settings", "api: {token_env: OPENTAG_API_TOKEN}\n", &[], true).unwrap();
        assert!(settings.contains("take api.token_env out of node.yaml") && !settings.contains("unset"), "{settings}");
    }

    #[test]
    fn before_that_nobody_is_told_to_take_them_away() {
        for set in [&[][..], &["MY_TOKEN", "OPS_TOKEN"]] {
            let needed = said("needed", BOTH, set, false).unwrap();
            assert!(needed.contains("still needed") && needed.contains("/etc/opentag/users.json"), "{needed}");
            assert!(needed.contains("api.users_file") && !needed.contains("take "), "{needed}");
        }
        assert!(said("needed", "", &["OPENTAG_API_TOKEN"], false).unwrap().contains("(OPENTAG_API_TOKEN)"));
    }
}
