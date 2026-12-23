//! What is left of the API tokens (RFC 0005 section 7): the settings in `node.yaml` that name them and the variables that still hold
//! their secrets. Those are the passwords of accounts in the clear, so `check` and the log ask to take them away, but not before
//! the accounts are on the disk.

use std::borrow::Borrow;
use std::fmt::Display;
use std::path::Path;

use super::start::DEFAULT_TOKEN;
use super::Accounts;
use crate::config::loader::{read_yaml, NODE_FILE};
use crate::config::ui_env::{self, UI_ENV_FILE};
use crate::config::ApiCfg;
use crate::secrets;

const TOKEN_ENV: &str = "api.token_env";
const TOKENS: &str = "api.tokens";

/// The variables of an environment by their names.
type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Everything there is to say about them, for `check`: the engine that made the accounts is another program.
pub fn all(accounts: &Accounts, api: &ApiCfg, env: Env<'_>) -> Vec<String> {
    let mut said = Vec::from_iter(sentence(accounts, api, env));
    if accounts.has_converted_tokens() {
        let left_out = accounts.tokens_without_account();
        for (token, variable) in left_out_of(api, &left_out, accounts.place().config_dir(), env) {
            said.push(format!(
                "the API token {token:?} has no account, because {variable} was not set when the engine started last: {}",
                what_to_do(token)
            ));
        }
    }
    said
}

/// For the log of the engine that would have made the account.
pub(super) fn has_no_account(token: &str, variable: &str) -> String {
    format!("the API token {token:?} gets no account, because {variable} is not set: {}", what_to_do(token))
}

fn what_to_do(token: &str) -> String {
    let setting = if token == DEFAULT_TOKEN { "api.token_env" } else { "it" };
    format!("set it and start the engine again, or take {setting} out of {NODE_FILE}")
}

/// Is `api.token_env` written in `node.yaml`? The variable has a name also when it is not.
pub(super) fn names_the_default_token(config_dir: &Path) -> bool {
    settings(config_dir).contains(&TOKEN_ENV)
}

/// The tokens of `api` and their variables.
fn tokens(api: &ApiCfg) -> impl Iterator<Item = (&str, &str)> {
    let listed = api.tokens.iter().map(|token| (token.name.as_str(), token.token_env.as_str()));
    std::iter::once((DEFAULT_TOKEN, api.token_env.as_str())).chain(listed)
}

/// Those of `left_out` that somebody has asked for.
fn left_out_of<'a>(
    api: &'a ApiCfg,
    left_out: &'a [String],
    config_dir: &Path,
    env: Env<'a>,
) -> impl Iterator<Item = (&'a str, &'a str)> {
    let default = names_the_default_token(config_dir) || is_set(env, &api.token_env);
    let is_asked_for = move |name: &str| default || name != DEFAULT_TOKEN;
    tokens(api).filter(move |(name, _)| is_asked_for(name) && left_out.iter().any(|left| left == name))
}

fn is_set(env: Env<'_>, variable: &str) -> bool {
    env(variable).is_some_and(|value| !value.is_empty())
}

/// The sentence about those that became accounts, `None` when nothing is left of them.
pub(super) fn sentence(accounts: &Accounts, api: &ApiCfg, env: Env<'_>) -> Option<String> {
    let place = accounts.place();
    let written = settings(place.config_dir());
    if !accounts.has_converted_tokens() {
        // the variables may be set for the service only, so the settings alone are reason enough
        let all: Vec<&str> = written.iter().copied().chain(variables(tokens(api), env)).collect();
        return (!all.is_empty()).then(|| {
            format!(
                "the API tokens are still needed ({}): the accounts made of them are not in {} yet. The engine writes them there at \
                 its start; where it cannot, set api.users_file to a file that it can write",
                list(&all),
                place.file().display()
            )
        });
    }
    let left_out = accounts.tokens_without_account();
    let is_account = |name: &str| !left_out.iter().any(|left| left == name);
    let quoted = |names: Vec<&str>| names.iter().map(|name| format!("{name:?}")).collect::<Vec<_>>();
    let mut settings: Vec<String> = Vec::new();
    if written.contains(&TOKEN_ENV) && is_account(DEFAULT_TOKEN) {
        settings.push(TOKEN_ENV.into());
    }
    if written.contains(&TOKENS) {
        let gone: Vec<&str> = api.tokens.iter().map(|t| t.name.as_str()).filter(|name| is_account(name)).collect();
        if gone.len() == api.tokens.len() {
            settings.push(TOKENS.into());
        } else if !gone.is_empty() {
            settings.push(format!("{} of {TOKENS}", list(&quoted(gone))));
        }
    }
    let variables = variables(tokens(api).filter(|(name, _)| is_account(name)), env);
    // what the web UI of an older version stored is in a file of the engine, and nobody finds it in the environment
    let stored = ui_env::stored(place.config_dir()).unwrap_or_default();
    let is_stored = |name: &&str| secrets::of_environment(name).is_none() && stored.get(*name) == env(name).as_ref();
    let (stored, variables): (Vec<&str>, Vec<&str>) = variables.into_iter().partition(is_stored);
    let mut to_do = Vec::new();
    if !settings.is_empty() {
        to_do.push(format!("take {} out of {NODE_FILE}", list(&settings)));
    }
    if !variables.is_empty() {
        let one = variables.len() == 1;
        let (them, they) = if one { ("it", "it still holds a secret") } else { ("them", "they still hold secrets") };
        to_do.push(format!("unset {} where the engine gets {them} from ({they})", list(&variables)));
    }
    for name in stored {
        let file = place.config_dir().join(UI_ENV_FILE);
        to_do.push(match accounts.account_of_token(name) {
            Some(account) => {
                format!("give {account} a new password, which takes {name} out of {} as well", file.display())
            }
            None => format!("take the line of {name} out of {}", file.display()),
        });
    }
    let others: Vec<&str> = left_out_of(api, &left_out, place.config_dir(), env).map(|(name, _)| name).collect();
    let but = if others.is_empty() { String::new() } else { format!(", but for {},", list(&quoted(others))) };
    (!to_do.is_empty()).then(|| {
        format!("the API tokens{but} are accounts now. When you are sure of the update, {}", to_do.join(", and "))
    })
}

/// The variables of these tokens that are set, each once.
fn variables<'a>(tokens: impl Iterator<Item = (&'a str, &'a str)>, env: Env<'_>) -> Vec<&'a str> {
    let mut variables: Vec<&str> = Vec::new();
    for (_, name) in tokens {
        if !variables.contains(&name) && is_set(env, name) {
            variables.push(name);
        }
    }
    variables
}

/// The settings about tokens that are written in `node.yaml`, whether or not they say what the default is.
fn settings(config_dir: &Path) -> Vec<&'static str> {
    let node = read_yaml(&config_dir.join(NODE_FILE)).unwrap_or_default();
    let is_there = |key: &str| node.get("api").and_then(|api| api.get(key)).is_some_and(|v| !v.is_null());
    [("token_env", TOKEN_ENV), ("tokens", TOKENS)]
        .into_iter()
        .filter(|(key, _)| is_there(key))
        .map(|(_, setting)| setting)
        .collect()
}

/// `a`, `a and b`, `a, b and c`.
fn list<T: Borrow<str> + Display>(names: &[T]) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Cost, Place};
    use super::*;
    use crate::config::loader::node_from_text;
    use crate::config::ManageUsers;
    use serde_json::json;

    /// The sentence for a node with these lines under `api:` and these variables. `saved`: the engine made the accounts.
    fn said(name: &str, api: &str, set: &[&str], saved: bool) -> Option<String> {
        let mut said = said_of(name, api, set, saved.then_some(&[]));
        assert!(said.len() <= 1, "{said:?}");
        said.pop()
    }

    /// The same when these tokens got no account then.
    fn said_of(name: &str, api: &str, set: &[&str], left_out: Option<&[&str]>) -> Vec<String> {
        let dir = std::env::temp_dir().join(format!("opentag-tokens-left-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let text = format!("instance: plant-1\n{api}");
        std::fs::write(dir.join(NODE_FILE), &text).unwrap();
        let node = node_from_text(&text).unwrap();
        let env = |name: &str| set.contains(&name).then(|| "a secret".to_string());
        if let Some(left_out) = left_out {
            let users = json!({"version": 1, "tokens_converted": true, "tokens_left_out": left_out, "users": []});
            std::fs::write(dir.join("users.json"), users.to_string()).unwrap();
        }
        let accounts = Accounts::open(Place::new(&dir, None), ManageUsers::Api, Cost::FOR_TESTS);
        let said = all(&accounts, &node.api, &env);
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
            let users = format!("opentag-tokens-left-needed-{}", std::process::id())
                + std::path::MAIN_SEPARATOR_STR
                + "users.json";
            assert!(needed.contains("still needed") && needed.contains(&users), "{needed}");
            assert!(needed.contains("api.users_file") && !needed.contains("take "), "{needed}");
        }
        assert!(said("needed", "", &["OPENTAG_API_TOKEN"], false).unwrap().contains("(OPENTAG_API_TOKEN)"));
    }

    #[test]
    fn a_token_without_an_account_is_not_called_one_and_may_stay() {
        // the engine was started once without its environment
        let all = said_of("nothing", BOTH, &["MY_TOKEN", "OPS_TOKEN"], Some(&["default", "ops"]));
        let [default, ops] = &all[..] else { panic!("{all:?}") };
        assert!(default.contains(r#""default" has no account, because MY_TOKEN was not set when"#), "{default}");
        assert!(default.contains("start the engine again, or take api.token_env out of node.yaml"), "{default}");
        assert!(ops.contains(r#""ops" has no account, because OPS_TOKEN was not set"#), "{ops}");

        let two = BOTH.to_string() + "    - {name: wall, role: viewer, token_env: WALL_TOKEN}\n";
        let all = said_of("one", &two, &["MY_TOKEN", "OPS_TOKEN"], Some(&["wall"]));
        let [accounts, wall] = &all[..] else { panic!("{all:?}") };
        assert!(accounts.contains(r#"the API tokens, but for "wall", are accounts now"#), "{accounts}");
        assert!(accounts.contains(r#"take api.token_env and "ops" of api.tokens out of node.yaml"#), "{accounts}");
        assert!(accounts.contains("unset MY_TOKEN and OPS_TOKEN") && !accounts.contains("WALL_TOKEN"), "{accounts}");
        assert!(wall.contains(r#""wall" has no account, because WALL_TOKEN was not set"#), "{wall}");

        // a node that never had a token: the default one was not there either
        assert_eq!(said_of("new", "", &[], Some(&["default"])), [""; 0]);
        let set = said_of("new", "", &["OPENTAG_API_TOKEN"], Some(&["default"]));
        assert!(set.len() == 1 && set[0].contains("start the engine again"), "{set:?}");
    }
}
