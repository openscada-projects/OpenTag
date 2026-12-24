//! What `users.json` holds: the accounts, what became of the tokens of before, and what the command line did that is not in the audit
//! log yet (RFC 0005 sections 1, 5 and 7).
//!
//! A file that says something this code does not know is refused as a whole. Taking the part it knows for all there is could give
//! somebody back what was taken from them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

use super::name;
use super::password::Hash;
use crate::config::Role;

/// The version this code writes, and the only one it reads.
const VERSION: u64 = 1;

/// Somebody who can sign in. It has no JSON form of its own, so that no answer of the API can hold the hash by accident.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// As it is stored, which is how everything after the sign-in writes it.
    pub name: String,
    pub role: Role,
    pub enabled: bool,
    /// It has to choose a password of its own before it can do anything else.
    pub change_password: bool,
    pub(super) password: Hash,
    /// The environment variable of the token that is its password still.
    pub(super) token_env: Option<String>,
    /// Which of those who had this name one after the other. Somebody else's change makes another person of the account, and so does a
    /// new one of an old name; whoever chooses their own password stays the same. It counts in memory, and is 0 as long as the
    /// account is not in force.
    pub person: u64,
}

impl Account {
    pub fn password_was_token(&self) -> bool {
        self.token_env.is_some()
    }

    /// It looks the same in everything that a session of it depends on.
    pub fn is_unchanged(&self, now: &Self) -> bool {
        let of = |a: &Self| (a.role, a.enabled, a.change_password);
        self.name == now.name && of(self) == of(now) && self.password == now.password
    }

    /// May somebody who was let in as this one go on, when the account is `now`? Not when somebody else changed it so that it looks the
    /// same again.
    pub(super) fn may_go_on_as(&self, now: &Self) -> bool {
        now.enabled && self.person == now.person && self.is_unchanged(now)
    }

    pub(super) fn is_enabled_admin(&self) -> bool {
        self.enabled && self.role == Role::Admin
    }
}

/// Something the command line did. The running engine writes it to the audit log, whose chain of lines has one end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Done {
    pub time: String,
    /// Of the operating system.
    pub user: String,
    pub action: String,
    pub account: String,
    pub detail: Map<String, Json>,
}

/// The content of the file.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Users {
    pub accounts: Vec<Account>,
    /// What became of the API tokens, by their names: the account made of one, or none, because somebody had made or deleted one of
    /// that name. One that is not in here waits for its variable. `None` until an engine has started with this file.
    pub tokens: Option<BTreeMap<String, Option<String>>>,
    pub done: Vec<Done>,
}

impl Users {
    /// The account of this name, in whatever case.
    pub fn find(&self, name: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| name::is_same(&a.name, name))
    }

    /// Is there an account of this name whose password is no API token? Then no token becomes one of that name.
    pub fn is_somebodys(&self, name: &str) -> bool {
        self.find(name).is_some_and(|account| !account.password_was_token())
    }

    /// Is an account still to be made of this API token? That happens once, so that one that was deleted does not come back. A token
    /// that `node.yaml` does not name is looked for at the first start only.
    pub fn awaits(&self, token: &str, is_named: bool) -> bool {
        self.tokens.as_ref().is_none_or(|dealt_with| is_named && !dealt_with.contains_key(token))
    }

    /// Was an account made of this API token? It may be deleted by now.
    pub fn is_account(&self, token: &str) -> bool {
        self.tokens.as_ref().and_then(|dealt_with| dealt_with.get(token)).is_some_and(Option::is_some)
    }

    /// Did somebody's account stand in the way, so that none is made of this API token?
    pub fn is_without_account(&self, token: &str) -> bool {
        self.tokens.as_ref().and_then(|dealt_with| dealt_with.get(token)).is_some_and(Option::is_none)
    }

    pub fn has_admin(&self) -> bool {
        self.accounts.iter().any(Account::is_enabled_admin)
    }

    /// `Err` says what is wrong with the text, and shows nothing of it that could be a password or a hash.
    pub fn from_text(text: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Versioned {
            version: u64,
        }
        let text = text.trim_start_matches('\u{feff}');
        let Versioned { version } = serde_json::from_str(text).map_err(|e| what_is_wrong(&e))?;
        if version > VERSION {
            return Err(format!(
                "it was written by a newer version of OpenTag (its version is {version}, this one reads {VERSION})"
            ));
        }
        if version != VERSION {
            return Err(format!("its version is {version}, and there is only {VERSION}"));
        }
        let document: Document = serde_json::from_str(text).map_err(|e| what_is_wrong(&e))?;
        let mut users = Self { tokens: document.tokens, done: document.done_by_command_line, ..Self::default() };
        for row in document.users {
            name::check(&row.name).map_err(|why| format!("users[{}]: {why}", users.accounts.len()))?;
            if users.find(&row.name).is_some() {
                return Err(format!("there are two accounts {}", row.name));
            }
            let Some(password) = Hash::from_text(&row.password) else {
                return Err(format!("the password of {} is no argon2id hash", row.name));
            };
            users.accounts.push(Account {
                name: row.name,
                role: row.role,
                enabled: row.enabled,
                change_password: row.change_password,
                password,
                token_env: row.token_env,
                person: 0,
            });
        }
        Ok(users)
    }

    pub fn to_text(&self) -> String {
        let row = |a: &Account| Row {
            name: a.name.clone(),
            role: a.role,
            enabled: a.enabled,
            change_password: a.change_password,
            password: a.password.as_text().to_string(),
            token_env: a.token_env.clone(),
        };
        let document = Document {
            version: VERSION,
            tokens: self.tokens.clone(),
            users: self.accounts.iter().map(row).collect(),
            done_by_command_line: self.done.clone(),
        };
        serde_json::to_string_pretty(&document).expect("texts, switches and lists") + "\n"
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tokens: Option<BTreeMap<String, Option<String>>>,
    users: Vec<Row>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    done_by_command_line: Vec<Done>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    name: String,
    role: Role,
    enabled: bool,
    change_password: bool,
    password: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token_env: Option<String>,
}

/// Where the JSON goes wrong. The message of the parser is given only where it names a field: otherwise it can hold a value.
fn what_is_wrong(e: &serde_json::Error) -> String {
    let message = e.to_string();
    let names_a_field =
        ["unknown field", "missing field", "duplicate field"].iter().any(|kind| message.starts_with(kind));
    let what = match e.classify() {
        serde_json::error::Category::Data if names_a_field => return message,
        serde_json::error::Category::Data => "a value that does not belong there",
        serde_json::error::Category::Eof => "the end is missing",
        _ => "it is not JSON",
    };
    format!("{what}, at line {} column {}", e.line(), e.column())
}

#[cfg(test)]
mod tests {
    use super::super::password::Cost;
    use super::*;
    use serde_json::json;

    fn account(name: &str, role: Role) -> Account {
        let password = Hash::of("some password", Cost::FOR_TESTS);
        Account { name: name.into(), role, enabled: true, change_password: false, password, token_env: None, person: 0 }
    }

    #[test]
    fn what_is_written_is_read_again() {
        let done = Done {
            time: "2026-12-23T10:00:00Z".into(),
            user: "root".into(),
            action: "user.create".into(),
            account: "ben".into(),
            detail: json!({"role": "viewer"}).as_object().unwrap().clone(),
        };
        let ben = Account {
            enabled: false,
            change_password: true,
            token_env: Some("BEN".into()),
            ..account("ben", Role::Viewer)
        };
        let users = Users {
            accounts: vec![account("Anna", Role::Admin), ben],
            tokens: Some(BTreeMap::from([("line 1".into(), Some("line-1".into())), ("wall".into(), None)])),
            done: vec![done],
        };
        assert_eq!(Users::from_text(&users.to_text()).unwrap(), users);
        assert_eq!(Users::from_text(&Users::default().to_text()).unwrap(), Users::default());
        assert_eq!(users.find("aNNa").map(|a| a.name.as_str()), Some("Anna"), "the stored spelling, not the typed one");
    }

    #[test]
    fn what_it_does_not_understand_is_refused_and_no_value_is_shown() {
        let hash = Hash::of("some password", Cost::FOR_TESTS).as_text().to_string();
        let user = |change: Json| {
            let mut user =
                json!({"name": "anna", "role": "admin", "enabled": true, "change_password": false, "password": hash});
            for (key, value) in change.as_object().unwrap() {
                user[key] = value.clone();
            }
            user
        };
        let file = |users: Json| json!({"version": 1, "users": users}).to_string();
        assert!(Users::from_text(&file(json!([user(json!({}))]))).is_ok());
        for (text, why) in [
            (String::new(), "the end is missing"),
            ("{\"version\": 1, \"users\": [".into(), "the end is missing"),
            ("instance: plant-1\n".into(), "not JSON"),
            ("[]".into(), "does not belong there"),
            ("{}".into(), "missing field `version`"),
            (json!({"version": 1}).to_string(), "missing field `users`"),
            (json!({"version": 0, "users": []}).to_string(), "its version is 0"),
            (json!({"version": 2, "people": {}}).to_string(), "a newer version of OpenTag"),
            (json!({"version": 1, "users": [], "groups": []}).to_string(), "unknown field `groups`"),
            (file(json!([user(json!({"locked": true}))])), "unknown field `locked`"),
            (file(json!([user(json!({"role": "root"}))])), "does not belong there"),
            (file(json!([user(json!({"enabled": hash}))])), "does not belong there"),
            (file(json!([user(json!({"name": "desktop"}))])), "reserved"),
            (file(json!([user(json!({"name": "a b"}))])), "users[0]"),
            (file(json!([user(json!({})), user(json!({"name": "ANNA"}))])), "two accounts ANNA"),
            (file(json!([user(json!({"password": "some password"}))])), "the password of anna is no argon2id hash"),
        ] {
            let refused = Users::from_text(&text).unwrap_err();
            assert!(refused.contains(why), "{refused:?} does not say {why:?}");
            assert!(!refused.contains("argon2id$") && !refused.contains("some password"), "{refused}");
        }
    }

    #[test]
    fn an_account_is_another_one_when_something_changed_that_a_session_depends_on() {
        let anna = account("anna", Role::Operator);
        assert!(anna.is_unchanged(&Account { token_env: Some("X".into()), ..anna.clone() }));
        for other in [
            Account { role: Role::Admin, ..anna.clone() },
            Account { enabled: false, ..anna.clone() },
            Account { change_password: true, ..anna.clone() },
            Account { password: Hash::of("some password", Cost::FOR_TESTS), ..anna.clone() },
            Account { name: "Anna".into(), ..anna.clone() },
        ] {
            assert!(!anna.is_unchanged(&other), "{other:?}");
        }
    }
}
