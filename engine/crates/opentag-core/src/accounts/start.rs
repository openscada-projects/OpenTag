//! The accounts that the engine makes by itself when it starts: one for each API token of before (RFC 0005 section 7), and `admin`
//! with the password of `OPENTAG_ADMIN_PASSWORD` (section 3).
//!
//! [`Start::plan`] takes the secrets out of the environment and hashes them, once. [`Start::apply`] makes the accounts of them,
//! again and again when the file cannot be written: each time what is in the file has changed.

use std::path::Path;

use serde_json::json;

use super::edit::Deed;
use super::file::{Account, Users};
use super::note::Note;
use super::password::{self, Cost, Hash};
use super::refused::Refused;
use super::{how_to_make_an_admin, name, tokens_left};
use crate::config::{ApiCfg, Role};

/// The password of the account `admin`, for a container.
pub const ADMIN_PASSWORD_ENV: &str = "OPENTAG_ADMIN_PASSWORD";
/// What [`ADMIN_PASSWORD_ENV`] is the password of, and what the token of `api.token_env` becomes.
const ADMIN: &str = "admin";
/// What the token of `api.token_env` was called.
pub(super) const DEFAULT_TOKEN: &str = "default";

#[derive(Clone, Default)]
pub(super) struct Start {
    tokens: Vec<Token>,
    /// `Err` says why the password cannot be used.
    admin: Option<Result<Hash, String>>,
}

#[derive(Clone)]
struct Token {
    name: String,
    /// The name the account should have.
    account: String,
    role: Role,
    env: String,
    /// By `node.yaml`. The variable of the default token has a name also when nobody ever had one.
    is_named: bool,
    /// `None` when the variable is not set, or is of no interest any more.
    password: Option<Hash>,
}

impl Start {
    /// `env` is the environment of the engine; a variable that is empty is not set. The tokens that already became accounts of
    /// `users` are of no interest.
    pub fn plan(
        api: &ApiCfg,
        env: &dyn Fn(&str) -> Option<String>,
        users: &Users,
        config_dir: &Path,
        cost: Cost,
    ) -> Self {
        let secret = |name: &str| env(name).filter(|value| !value.is_empty());
        let token = |name: &str, role, env: &str, is_named| {
            let is_awaited = users.awaits(name, is_named);
            (is_awaited || is_named && !users.is_account(name)).then(|| {
                let password = is_awaited.then(|| secret(env)).flatten().map(|token| Hash::of(&token, cost));
                Token { name: name.into(), account: account_of(name), role, env: env.into(), is_named, password }
            })
        };
        let listed = api.tokens.iter().map(|t| token(&t.name, t.role, &t.token_env, true));
        let is_named = tokens_left::names_the_default_token(config_dir);
        let default = token(DEFAULT_TOKEN, Role::Admin, &api.token_env, is_named);
        let tokens = std::iter::once(default).chain(listed).flatten().collect();
        let hash = |password: String| password::check(&password, ADMIN).map(|()| Hash::of(&password, cost));
        Self { tokens, admin: secret(ADMIN_PASSWORD_ENV).map(hash) }
    }

    /// Makes the accounts that are missing, and says what it did.
    pub fn apply(&self, users: &mut Users, config_dir: &Path) -> (Vec<Deed>, Vec<Note>) {
        let (mut deeds, mut notes) = (Vec::new(), Vec::new());
        self.convert(users, &mut deeds, &mut notes);
        if !users.has_admin() {
            match &self.admin {
                Some(Ok(password)) => {
                    deeds.push(make_admin(users, password));
                    // a token that waits for its variable would get this name, and does not any more
                    let dealt_with = users.tokens.get_or_insert_default();
                    let is_admin = |token: &&Token| token.is_named && name::is_same(&token.account, ADMIN);
                    for token in self.tokens.iter().filter(is_admin) {
                        dealt_with.entry(token.name.clone()).or_insert(None);
                    }
                    notes.push(Note::info(format!("the account {ADMIN} has the password of {ADMIN_PASSWORD_ENV} now")));
                }
                Some(Err(why)) => notes.push(Note::warning(format!("{ADMIN_PASSWORD_ENV} is not used: {why}"))),
                None => {}
            }
        }
        let without = self.tokens.iter().filter(|token| token.is_named || token.password.is_some());
        let why = without.filter_map(|token| tokens_left::why_none(users, &token.name, &token.env, token.is_named));
        notes.extend(why.map(Note::warning));
        if !users.has_admin() && !users.accounts.is_empty() {
            let how = how_to_make_an_admin(config_dir);
            notes.push(Note::warning(format!("no account is an enabled admin, so nobody can change anything. {how}")));
        }
        (deeds, notes)
    }

    /// Will the account `admin` get the password of the environment? Not when there is an enabled admin, or a token becomes one.
    fn makes_admin(&self, users: &Users) -> bool {
        let becomes_admin = |token: &Token| {
            let is_converted = token.password.is_some() && users.awaits(&token.name, token.is_named);
            is_converted && token.role == Role::Admin && !users.is_somebodys(&token.account)
        };
        matches!(self.admin, Some(Ok(_))) && !users.has_admin() && !self.tokens.iter().any(becomes_admin)
    }

    fn convert(&self, users: &mut Users, deeds: &mut Vec<Deed>, notes: &mut Vec<Note>) {
        // a token of that name keeps its access under a numbered one (RFC 0005 section 7)
        let is_for_admin = self.makes_admin(users);
        let mut dealt_with = users.tokens.clone().unwrap_or_default();
        for Token { name: old, account, role, env, is_named, password } in &self.tokens {
            if !users.awaits(old, *is_named) {
                continue;
            }
            if (*is_named || password.is_some()) && users.is_somebodys(account) {
                dealt_with.insert(old.clone(), None);
                continue;
            }
            let Some(password) = password else { continue };
            let mut names = (1..).map(|n| name::numbered(account, n));
            let is_free = |new: &String| users.find(new).is_none() && !(is_for_admin && name::is_same(new, ADMIN));
            let new = names.find(is_free).expect("there are more numbers than accounts");
            users.accounts.push(Account {
                name: new.clone(),
                role: *role,
                enabled: true,
                change_password: false,
                password: password.clone(),
                token_env: Some(env.clone()),
                person: 0,
            });
            deeds.push(Deed::new(
                "user.create",
                &new,
                json!({"role": role.as_str(), "change_password": false, "token": old}),
            ));
            notes.push(Note::info(format!(
                "the API token {old:?} is the account {new} now ({}): its password is the token",
                role.as_str()
            )));
            dealt_with.insert(old.clone(), Some(new));
        }
        users.tokens = Some(dealt_with);
    }
}

/// The name that the account of an API token should have.
pub(super) fn account_of(token: &str) -> String {
    if token == DEFAULT_TOKEN {
        ADMIN.into()
    } else {
        name::of_token(token)
    }
}

/// Somebody made or deleted the account `name`: no API token of `node.yaml` that waits for its variable makes one of that name any
/// more. Before the first start nothing is known of the tokens yet.
pub(super) fn decided(users: &mut Users, name: &str, config_dir: &Path) {
    let Some(dealt_with) = &mut users.tokens else { return };
    for token in tokens_left::named(config_dir).into_iter().filter(|token| name::is_same(&account_of(token), name)) {
        dealt_with.entry(token).or_insert(None);
    }
}

/// The account `admin`, whatever it was before.
fn make_admin(users: &mut Users, password: &Hash) -> Deed {
    let detail =
        json!({"role": Role::Admin.as_str(), "enabled": true, "change_password": false, "from": ADMIN_PASSWORD_ENV});
    let admin = |name: String| Account {
        name,
        role: Role::Admin,
        enabled: true,
        change_password: false,
        password: password.clone(),
        token_env: None,
        person: 0,
    };
    if let Some(there) = users.accounts.iter_mut().find(|a| name::is_same(&a.name, ADMIN)) {
        *there = admin(there.name.clone());
        return Deed::new("user.change", &there.name, detail);
    }
    users.accounts.push(admin(ADMIN.into()));
    Deed::new("user.create", ADMIN, detail)
}

/// Why the file does not have what the start would write there, for the log. The engine goes on trying. `is_made`: there are accounts
/// among it, which are in force all the same.
pub(super) fn not_in_the_file(why: &Refused, is_made: bool, has_accounts: bool) -> Option<Note> {
    let elsewhere = "api.users_file in node.yaml puts the accounts where the engine can write";
    let passes = matches!(why, Refused::Busy(_) | Refused::NotRecorded(_));
    // its own text is for a change that was not made
    let why = match why {
        Refused::NotRecorded(e) => format!("the audit log cannot be written: {e}"),
        why => why.to_string(),
    };
    let text = match (is_made, passes) {
        (true, true) => {
            format!("the accounts made at the start are in memory only until the engine can keep them: {why}")
        }
        (true, false) => format!(
            "the accounts made at the start are in memory only: until the engine can write them they are made again at each start, and \
             nobody can change them. {why}. {elsewhere}"
        ),
        (false, true) => return None,
        (false, false) if has_accounts => {
            format!("nobody can change the accounts in the web UI until the engine can write them: {why}. {elsewhere}")
        }
        (false, false) => format!("nobody can make an account until the engine can write it: {why}. {elsewhere}"),
    };
    Some(Note::warning(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn api(tokens: &[(&str, &str)]) -> ApiCfg {
        let row = |(name, role): &(&str, &str)| json!({"name": name, "role": role, "token_env": format!("T_{name}")});
        serde_json::from_value(json!({"tokens": tokens.iter().map(row).collect::<Vec<_>>()})).unwrap()
    }

    /// There is no `node.yaml`, so nothing names the default token.
    fn plan(api: &ApiCfg, env: &dyn Fn(&str) -> Option<String>, users: &Users) -> Start {
        Start::plan(api, env, users, Path::new("no such folder"), Cost::FOR_TESTS)
    }

    /// Every variable is set to its own name, `except` for these.
    fn start(api: &ApiCfg, except: &[&str]) -> Start {
        plan(api, &|name| (!except.contains(&name)).then(|| name.to_string()), &Users::default())
    }

    fn apply(start: &Start, users: &mut Users) -> (Vec<Deed>, String) {
        let (deeds, notes) = start.apply(users, Path::new("/etc/opentag"));
        (deeds, notes.iter().map(|n| n.text.clone() + "\n").collect())
    }

    /// What became of the tokens, as the file has it.
    fn tokens(users: &Users) -> serde_json::Value {
        json!(users.tokens)
    }

    fn names(users: &Users) -> Vec<&str> {
        users.accounts.iter().map(|a| a.name.as_str()).collect()
    }

    fn existing(name: &str, role: Role) -> Account {
        let password = Hash::of("its own password", Cost::FOR_TESTS);
        Account { name: name.into(), role, enabled: true, change_password: false, password, token_env: None, person: 0 }
    }

    #[test]
    fn every_token_becomes_an_account_whose_password_is_the_token() {
        let mut users = Users::default();
        let (deeds, said) = apply(&start(&api(&[("ops", "operator"), ("wall", "viewer")]), &[]), &mut users);
        assert_eq!(tokens(&users), json!({"default": "admin", "ops": "ops", "wall": "wall"}));
        assert_eq!(names(&users), ["admin", "ops", "wall"]);
        let roles: Vec<Role> = users.accounts.iter().map(|a| a.role).collect();
        assert_eq!(roles, [Role::Admin, Role::Operator, Role::Viewer]);
        for (account, token) in users.accounts.iter().zip(["OPENTAG_API_TOKEN", "T_ops", "T_wall"]) {
            assert!(account.password.is_of(token) && account.password_was_token() && account.enabled, "{token}");
            assert!(!account.change_password, "a script that uses it goes on");
            assert_eq!(account.token_env.as_deref(), Some(token));
        }
        assert_eq!(
            deeds[0],
            Deed::new("user.create", "admin", json!({"role": "admin", "change_password": false, "token": "default"}))
        );
        assert!(said.contains(r#"the API token "default" is the account admin now"#), "{said}");
        assert!(
            !said.contains("T_ops") && !said.contains("no account is"),
            "no secret, and nothing to complain about: {said}"
        );
    }

    #[test]
    fn a_token_keeps_its_access_whatever_it_was_called() {
        let odd = [
            "Ops", "ops", "OPS", "line 1", "line-1", "Admin", "desktop", "SYSTEM", "Ömer", "ömer", ".x", "a\nb", "操作",
        ];
        let long = ["n".repeat(80), "n".repeat(90)];
        let listed: Vec<(&str, &str)> =
            odd.into_iter().chain(long.iter().map(String::as_str)).map(|n| (n, "viewer")).collect();
        let mut users = Users::default();
        let (deeds, said) = apply(&start(&api(&listed), &[]), &mut users);
        let expected = [
            "admin",
            "Ops",
            "ops-2",
            "OPS-3",
            "line-1",
            "line-1-2",
            "Admin-2",
            "user-desktop",
            "user-SYSTEM",
            "user--mer",
            "user--mer-2",
            "user-.x",
            "a-b",
            "user---",
            &"n".repeat(64),
            &("n".repeat(62) + "-2"),
        ];
        assert_eq!(names(&users), expected);
        assert_eq!(deeds.len(), listed.len() + 1);
        let without_case: BTreeSet<String> = expected.iter().map(|name| name.to_lowercase()).collect();
        assert_eq!(without_case.len(), expected.len(), "each is an account of its own");
        for ((old, _), account) in listed.iter().zip(&users.accounts[1..]) {
            assert_eq!(name::check(&account.name), Ok(()));
            assert!(account.password.is_of(&format!("T_{old}")), "{old:?}");
            assert!(
                said.contains(&format!("the API token {old:?} is the account {} now", account.name)),
                "{old:?}: {said}"
            );
        }
        assert!(Users::from_text(&users.to_text()).is_ok(), "the file can be read again");
    }

    #[test]
    fn a_secret_of_one_character_is_a_password_and_an_empty_one_is_not_set() {
        let env = |name: &str| (name == "T_ops").then(|| "x".to_string()).or(Some(String::new()));
        let start = plan(&api(&[("ops", "admin"), ("wall", "viewer")]), &env, &Users::default());
        let mut users = Users::default();
        let (_, said) = apply(&start, &mut users);
        assert_eq!(names(&users), ["ops"]);
        assert!(users.accounts[0].password.is_of("x"));
        assert!(
            said.contains(r#""wall" has no account. It gets one at the first start of the engine with T_wall"#),
            "{said}"
        );
        assert!(!said.contains("default"), "the variable of the default token need not be set: {said}");
    }

    #[test]
    fn the_tokens_become_accounts_once() {
        let (api, mut users) = (api(&[("ops", "admin")]), Users::default());
        let first = start(&api, &[]);
        apply(&first, &mut users);
        users.accounts.retain(|a| a.name != "ops"); // somebody deleted it, and the variable is still set
        let (deeds, said) = apply(&first, &mut users);
        assert_eq!((names(&users), deeds.len(), said.as_str()), (vec!["admin"], 0, ""));

        let env = |name: &str| (name != ADMIN_PASSWORD_ENV).then(|| panic!("{name} is not looked at any more"));
        assert!(plan(&api, &env, &users).tokens.is_empty());
    }

    /// The engine was started once by hand, say, without the environment of the service.
    #[test]
    fn a_token_whose_variable_was_missing_becomes_an_account_as_soon_as_it_is_set() {
        let (listed, mut users) = (api(&[("ops", "operator"), ("wall", "viewer")]), Users::default());
        let (_, said) = apply(&start(&listed, &["OPENTAG_API_TOKEN", "T_wall", ADMIN_PASSWORD_ENV]), &mut users);
        assert_eq!((names(&users), tokens(&users)), (vec!["ops"], json!({"ops": "ops"})));
        assert!(said.contains(r#"the API token "wall" has no account"#), "{said}");
        users.accounts = vec![existing("anna", Role::Admin)]; // somebody deleted ops

        // it is said at each start until something is done about it
        let still = |users: &Users| {
            let env = |name: &str| (name == "T_ops").then(|| panic!("ops had its account"));
            plan(&listed, &env, users)
        };
        let before = users.clone();
        assert!(apply(&still(&users), &mut users).1.contains(r#""wall" has no account"#));
        assert_eq!(users, before);

        // it is there now, and so is one that nobody ever named: only the first start would have made an account of it
        let env = |name: &str| Some(name.to_string());
        let (deeds, said) = apply(&plan(&listed, &env, &users), &mut users);
        assert_eq!((names(&users), deeds.len()), (vec!["anna", "wall"], 1), "{said}");
        assert!(users.accounts[1].password.is_of("T_wall"));
        assert_eq!(tokens(&users), json!({"ops": "ops", "wall": "wall"}));
        assert!(!said.contains("has no account") && !said.contains("default"), "{said}");
        users.accounts.truncate(1);
        assert_eq!(apply(&plan(&listed, &env, &users), &mut users).0, [], "once");

        // and one that is taken out of node.yaml is waited for no longer
        let mut users = before.clone();
        assert_eq!(apply(&plan(&api(&[]), &|_| None, &users), &mut users).1, "");
        assert_eq!(users, before);
    }

    /// The configuration of an old node is copied into a new one, say.
    #[test]
    fn a_token_that_comes_into_node_yaml_later_becomes_an_account_too() {
        let mut users = Users::default();
        apply(&start(&api(&[]), &["OPENTAG_API_TOKEN", ADMIN_PASSWORD_ENV]), &mut users);
        let listed = api(&[("ops", "operator")]);
        assert!(apply(&plan(&listed, &|_| None, &users), &mut users).1.contains(r#""ops" has no account"#));
        let env = |name: &str| (name == "T_ops").then(|| "of ops".to_string());
        let (deeds, said) = apply(&plan(&listed, &env, &users), &mut users);
        assert_eq!((names(&users), deeds.len()), (vec!["ops"], 1), "{said}");
        assert!(
            users.accounts[0].password.is_of("of ops") && said.contains(r#""ops" is the account ops now"#),
            "{said}"
        );
    }

    #[test]
    fn also_without_a_token_the_file_says_that_there_was_nothing_to_convert() {
        let mut users = Users::default();
        let (deeds, said) = apply(&start(&api(&[]), &["OPENTAG_API_TOKEN", ADMIN_PASSWORD_ENV]), &mut users);
        assert!(tokens(&users) == json!({}) && users.accounts.is_empty() && deeds.is_empty());
        assert_eq!(said, "");
    }

    #[test]
    fn an_account_of_before_the_conversion_keeps_its_password_and_stops_no_other_token() {
        let mut users = Users {
            accounts: vec![existing("OPS", Role::Admin), existing("wall-2", Role::Viewer)],
            ..Users::default()
        };
        let listed = api(&[("ops", "admin"), ("wall", "viewer"), ("Wall", "viewer")]);
        let (deeds, said) = apply(&start(&listed, &["OPENTAG_API_TOKEN"]), &mut users);
        assert_eq!(names(&users), ["OPS", "wall-2", "wall", "Wall-3"]);
        assert_eq!(deeds.len(), 2);
        assert!(users.accounts[0].password.is_of("its own password"));
        assert!(
            said.contains(r#"the API token "ops" is not valid any more: there was an account OPS already"#),
            "{said}"
        );
        assert_eq!(tokens(&users), json!({"ops": null, "wall": "wall", "Wall": "Wall-3"}));
        // it is said as long as node.yaml names it, and its variable is of no interest
        let env = |name: &str| (name != ADMIN_PASSWORD_ENV).then(|| panic!("{name} is not looked at any more"));
        let (deeds, said) = apply(&plan(&listed, &env, &users), &mut users);
        assert!(
            deeds.is_empty() && said.contains(r#""ops" is not valid any more: there was an account OPS"#),
            "{said}"
        );
    }

    #[test]
    fn without_an_admin_among_the_tokens_the_log_says_how_to_make_one() {
        let mut users = Users::default();
        let without = ["OPENTAG_API_TOKEN", ADMIN_PASSWORD_ENV];
        let (_, said) = apply(&start(&api(&[("ops", "operator")]), &without), &mut users);
        let how = "opentag-engine user add <name> --role admin --config /etc/opentag";
        assert!(said.contains("no account is an enabled admin") && said.contains(how), "{said}");
    }

    #[test]
    fn the_password_of_the_environment_makes_an_admin_when_there_is_none() {
        let env = |name: &str| (name == ADMIN_PASSWORD_ENV).then(|| "from the environment".to_string());
        let plan = |tokens: &[(&str, &str)]| plan(&api(tokens), &env, &Users::default());

        let mut nobody = Users::default();
        let (deeds, _) = apply(&plan(&[]), &mut nobody);
        assert_eq!((names(&nobody), deeds[0].action), (vec!["admin"], "user.create"));
        assert!(nobody.has_admin() && !nobody.accounts[0].change_password && !nobody.accounts[0].password_was_token());

        let off = Account {
            enabled: false,
            change_password: true,
            token_env: Some("X".into()),
            ..existing("Admin", Role::Viewer)
        };
        let mut disabled = Users { accounts: vec![off, existing("ben", Role::Operator)], ..Users::default() };
        let (deeds, _) = apply(&plan(&[]), &mut disabled);
        assert_eq!(
            (names(&disabled), deeds[0].action, deeds[0].account.as_str()),
            (vec!["Admin", "ben"], "user.change", "Admin")
        );
        let admin = &disabled.accounts[0];
        assert!(admin.is_enabled_admin() && !admin.change_password && !admin.password_was_token());
        assert!(admin.password.is_of("from the environment"));

        let mut there = Users {
            accounts: vec![existing("anna", Role::Admin), existing("admin", Role::Viewer)],
            ..Users::default()
        };
        let before = there.accounts.clone();
        assert_eq!(apply(&plan(&[]), &mut there).0, []);
        assert_eq!(there.accounts, before, "with an admin it is not looked at");
    }

    /// It would get none at the next start either, when its variable is set by then.
    #[test]
    fn a_token_whose_name_the_admin_of_the_environment_has_is_promised_no_account() {
        let env = |name: &str| (name == ADMIN_PASSWORD_ENV).then(|| "from the environment".to_string());
        let listed = api(&[("Admin", "operator"), ("ops", "viewer")]);
        let mut users = Users::default();
        let (deeds, said) = apply(&plan(&listed, &env, &users), &mut users);
        assert_eq!((names(&users), deeds.len(), tokens(&users)), (vec!["admin"], 1, json!({"Admin": null})));
        assert!(said.contains(r#""Admin" is not valid any more: there was an account admin already"#), "{said}");
        assert!(
            said.contains(r#""ops" has no account. It gets one"#) && said.matches("gets one").count() == 1,
            "{said}"
        );
    }

    /// The script of the token would be locked out otherwise: the account would get another password at once.
    #[test]
    fn a_token_called_admin_that_is_no_admin_leaves_the_name_to_the_admin_of_the_environment() {
        let env = |name: &str| Some(if name == ADMIN_PASSWORD_ENV { "from the environment" } else { name }.to_string());
        let without_default = |name: &str| env(name).filter(|_| name != "OPENTAG_API_TOKEN");
        let listed = api(&[("Admin", "operator"), ("admin-2", "viewer"), ("admin", "viewer")]);
        let mut users = Users::default();
        let (deeds, said) = apply(&plan(&listed, &without_default, &users), &mut users);
        assert_eq!(names(&users), ["Admin-2", "admin-2-2", "admin-3", "admin"], "{said}");
        assert_eq!(tokens(&users), json!({"Admin": "Admin-2", "admin-2": "admin-2-2", "admin": "admin-3"}));
        let passwords = ["T_Admin", "T_admin-2", "T_admin", "from the environment"];
        assert!(users.accounts.iter().zip(passwords).all(|(account, password)| account.password.is_of(password)));
        let roles: Vec<Role> = users.accounts.iter().map(|a| a.role).collect();
        assert_eq!((roles, deeds.len()), (vec![Role::Operator, Role::Viewer, Role::Viewer, Role::Admin], 4));
        assert!(said.contains(r#""Admin" is the account Admin-2 now (operator): its password is the token"#), "{said}");

        // the name is free for it when the password of the environment is not used
        let short =
            |name: &str| if name == ADMIN_PASSWORD_ENV { Some("tooshort".into()) } else { without_default(name) };
        for env in [&env as &dyn Fn(&str) -> Option<String>, &short] {
            let mut users = Users::default();
            let (_, said) = apply(&plan(&api(&[("admin", "operator"), ("ops", "admin")]), env, &users), &mut users);
            assert!(!said.contains("has the password of") && users.has_admin(), "{said}");
            let of_ops = users.find("ops").unwrap();
            assert!(of_ops.is_enabled_admin() && users.find("admin").is_some(), "{said}");
        }
    }

    #[test]
    fn a_password_of_the_environment_that_breaks_the_rules_is_not_used_and_not_shown() {
        let env = |name: &str| (name == ADMIN_PASSWORD_ENV).then(|| "tooshort".to_string());
        let mut users = Users::default();
        let (deeds, said) = apply(&plan(&api(&[]), &env, &Users::default()), &mut users);
        assert!(users.accounts.is_empty() && deeds.is_empty());
        assert!(said.contains("OPENTAG_ADMIN_PASSWORD is not used: a password has 10 to 256 characters"), "{said}");
        assert!(!said.contains("tooshort"));
    }
}
