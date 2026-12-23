//! What may be changed about the accounts, and by whom (RFC 0005 sections 1 and 6). Nothing here reads or writes a file: these are
//! the rules, applied to what the file holds.

use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value as Json};

use super::file::{Account, Done, Users};
use super::name;
use super::password::Hash;
use super::refused::Refused;
use crate::config::audit::{Actor, Change};
use crate::config::{ManageUsers, Role};

/// Who changes the accounts.
#[derive(Clone, Copy)]
pub enum By<'a> {
    /// Somebody with an account, over the API.
    Account {
        /// The account as it was when they were let in. If it is another one by now, nothing is changed.
        who: &'a Account,
        /// `api` or `ui`, for the audit log.
        via: &'a str,
        /// Asked while nobody else can change the accounts: does the session go on? It must not wait for them itself.
        signed_in: &'a dyn Fn() -> bool,
    },
    /// The desktop app with the engine it brings along. Its admin `desktop` is in no file.
    Desktop { via: &'a str },
    /// The web UI on the computer of the engine, while there is no account.
    FirstLogin { via: &'a str },
    /// `opentag-engine user`, run by this user of the operating system.
    CommandLine { user: &'a str, now: DateTime<Utc> },
}

/// An account to make.
#[derive(Clone)]
pub struct NewAccount {
    pub name: String,
    pub role: Role,
    pub password: String,
    /// Does it have to choose a password of its own at its first sign-in? `None`: yes, unless it is the first account of the node.
    pub change_password: Option<bool>,
}

/// What to change about an account; `None` leaves it as it is.
#[derive(Clone, Default)]
pub struct Patch {
    pub role: Option<Role>,
    pub enabled: Option<bool>,
    pub password: Option<String>,
    /// `None` with a password: the account has to choose its own at the next sign-in.
    pub change_password: Option<bool>,
}

/// What the audit log says about one change.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Deed {
    pub action: &'static str,
    pub account: String,
    pub detail: Map<String, Json>,
}

impl Deed {
    pub(super) fn new(action: &'static str, account: &str, detail: Json) -> Self {
        let detail = detail.as_object().cloned().unwrap_or_default();
        Self { action, account: account.into(), detail }
    }

    pub fn entry(&self) -> Change {
        entry(self.action, &self.account, self.detail.clone())
    }
}

fn entry(action: &str, account: &str, detail: Map<String, Json>) -> Change {
    let detail = (!detail.is_empty()).then_some(Json::Object(detail));
    Change { action: action.into(), target: account.into(), detail, ..Change::default() }
}

impl Done {
    pub fn new(deed: Deed, user: &str, now: DateTime<Utc>) -> Self {
        let time = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        Self { time, user: user.into(), action: deed.action.into(), account: deed.account, detail: deed.detail }
    }

    /// The line of the audit log. Its own `ts` is when the engine wrote it, so it also says when it was done.
    pub fn entry(&self) -> (Actor, Change) {
        let mut detail = self.detail.clone();
        detail.insert("time".into(), self.time.clone().into());
        let actor = Actor { who: self.user.clone(), role: Role::Admin.as_str().into(), via: "cli".into() };
        (actor, entry(&self.action, &self.account, detail))
    }
}

impl By<'_> {
    /// May they change accounts at all? Asked before anything that takes long, and again when nobody else can change them.
    pub(super) fn may_manage(&self, users: &Users, manage: ManageUsers) -> Result<(), Refused> {
        if let Self::Account { who, signed_in, .. } = self {
            still_there(users, who, signed_in)?;
            if who.role != Role::Admin || who.change_password {
                return Err(Refused::Role);
            }
        }
        match self {
            Self::CommandLine { .. } => Ok(()),
            _ if manage == ManageUsers::CommandLine => Err(Refused::CommandLineOnly),
            _ => Ok(()),
        }
    }

    fn is(&self, account: &Account) -> bool {
        matches!(self, Self::Account { who, .. } if name::is_same(&who.name, &account.name))
    }

    /// Whom the audit log names.
    pub(super) fn actor(&self) -> Actor {
        let admin =
            |who: &str, via: &str| Actor { who: who.into(), role: Role::Admin.as_str().into(), via: via.into() };
        match self {
            Self::Account { who, via, .. } => Actor { role: who.role.as_str().into(), ..admin(&who.name, via) },
            Self::Desktop { via } => admin("desktop", via),
            Self::FirstLogin { via } => admin("setup", via),
            Self::CommandLine { user, .. } => admin(user, "cli"),
        }
    }
}

/// Is `who` in the file as they were when they were let in, and may they come in still?
pub(super) fn still_there(users: &Users, who: &Account, signed_in: &dyn Fn() -> bool) -> Result<(), Refused> {
    let unchanged = users.find(&who.name).is_some_and(|now| who.is_unchanged(now) && now.enabled);
    if unchanged && signed_in() {
        Ok(())
    } else {
        Err(Refused::SignedOut)
    }
}

impl Users {
    fn position(&self, name: &str) -> Result<usize, Refused> {
        let found = self.accounts.iter().position(|a| name::is_same(&a.name, name));
        found.ok_or_else(|| Refused::Unknown(name.into()))
    }

    /// Whatever was done, there is an enabled admin after it: the last one stays, and the first account is one.
    fn keeps_an_admin(&self, before: bool) -> Result<(), Refused> {
        match (self.has_admin(), before) {
            (true, _) => Ok(()),
            (false, true) => Err(Refused::LastAdmin),
            (false, false) => Err(Refused::FirstAdmin),
        }
    }

    pub fn create(&mut self, new: &NewAccount, password: Hash) -> Result<Deed, Refused> {
        if let Some(there) = self.find(&new.name) {
            return Err(Refused::NameTaken(there.name.clone()));
        }
        let (before, is_first) = (self.has_admin(), self.accounts.is_empty());
        let change_password = !is_first && new.change_password.unwrap_or(true);
        self.accounts.push(Account {
            name: new.name.clone(),
            role: new.role,
            enabled: true,
            change_password,
            password,
            token_env: None,
            person: 0,
        });
        self.keeps_an_admin(before)?;
        let detail = json!({"role": new.role.as_str(), "change_password": change_password});
        Ok(Deed::new("user.create", &new.name, detail))
    }

    /// `None`: it is that way already.
    pub fn change(
        &mut self,
        name: &str,
        patch: &Patch,
        password: Option<Hash>,
        by: &By<'_>,
    ) -> Result<Option<Deed>, Refused> {
        let before = self.has_admin();
        let at = self.position(name)?;
        let account = &mut self.accounts[at];
        let own = by.is(account);
        let (mut fields, mut detail) = (Vec::new(), Map::new());
        if let Some(role) = patch.role.filter(|role| *role != account.role) {
            account.role = role;
            fields.push("role");
            detail.insert("role".into(), role.as_str().into());
        }
        if let Some(enabled) = patch.enabled.filter(|enabled| *enabled != account.enabled) {
            account.enabled = enabled;
            fields.push("enabled");
            detail.insert("enabled".into(), enabled.into());
        }
        // one's own password is changed by who knows the one it has, not by whoever finds the session open
        if own && (!fields.is_empty() || password.is_some()) {
            return Err(Refused::OwnAccount);
        }
        let has_new_password = password.is_some();
        if let Some(password) = password {
            account.password = password;
            account.token_env = None;
            fields.push("password");
        }
        let change = patch.change_password.unwrap_or(has_new_password || account.change_password);
        if change != account.change_password {
            account.change_password = change;
            fields.push("change_password");
        }
        if fields.is_empty() {
            return Ok(None);
        }
        if has_new_password || fields.contains(&"change_password") {
            detail.insert("change_password".into(), change.into());
        }
        let only_the_password = fields.iter().all(|field| matches!(*field, "password" | "change_password"));
        let action = if has_new_password && only_the_password { "user.password" } else { "user.change" };
        detail.insert("fields".into(), json!(fields));
        let deed = Deed { action, account: account.name.clone(), detail };
        self.keeps_an_admin(before)?;
        Ok(Some(deed))
    }

    /// Somebody chose their own password, and is the same person after it.
    pub fn choose_password(&mut self, who: &Account, password: Hash) -> Result<Deed, Refused> {
        let at = self.position(&who.name)?;
        let account = &mut self.accounts[at];
        account.password = password;
        account.change_password = false;
        account.token_env = None;
        account.person = who.person;
        Ok(Deed::new("user.password", &account.name, json!({"fields": ["password"], "change_password": false})))
    }

    pub fn delete(&mut self, name: &str, by: &By<'_>) -> Result<Deed, Refused> {
        let before = self.has_admin();
        let at = self.position(name)?;
        if by.is(&self.accounts[at]) {
            return Err(Refused::OwnAccount);
        }
        let gone = self.accounts.remove(at);
        self.keeps_an_admin(before)?;
        Ok(Deed::new("user.delete", &gone.name, json!({"role": gone.role.as_str()})))
    }
}

#[cfg(test)]
mod tests {
    use super::super::password::Cost;
    use super::*;

    const CLI: By<'static> = By::CommandLine { user: "root", now: DateTime::<Utc>::MIN_UTC };
    const DESKTOP: By<'static> = By::Desktop { via: "ui" };

    fn hash(password: &str) -> Hash {
        Hash::of(password, Cost::FOR_TESTS)
    }

    fn account(name: &str, role: Role) -> Account {
        let password = hash("some password");
        Account {
            name: name.into(),
            role,
            enabled: true,
            change_password: false,
            password,
            token_env: Some("X".into()),
            person: 0,
        }
    }

    fn users(accounts: &[(&str, Role)]) -> Users {
        let accounts = accounts.iter().map(|(name, role)| account(name, *role)).collect();
        Users { accounts, ..Users::default() }
    }

    fn new(name: &str, role: Role) -> NewAccount {
        NewAccount { name: name.into(), role, password: String::new(), change_password: None }
    }

    fn signed_in(who: &Account) -> By<'_> {
        By::Account { who, via: "api", signed_in: &|| true }
    }

    fn role(role: Role) -> Patch {
        Patch { role: Some(role), ..Patch::default() }
    }

    fn enabled(enabled: bool) -> Patch {
        Patch { enabled: Some(enabled), ..Patch::default() }
    }

    #[test]
    fn the_first_account_is_an_admin_and_never_has_to_change_its_password() {
        for other in [Role::Viewer, Role::Operator] {
            let refused = users(&[]).create(&new("olga", other), hash("x"));
            assert_eq!(refused, Err(Refused::FirstAdmin));
        }
        let mut node = users(&[]);
        let wants = NewAccount { change_password: Some(true), ..new("anna", Role::Admin) };
        let deed = node.create(&wants, hash("x")).unwrap();
        assert_eq!(deed, Deed::new("user.create", "anna", json!({"role": "admin", "change_password": false})));
        assert!(!node.find("anna").unwrap().change_password);

        node.create(&new("ben", Role::Viewer), hash("x")).unwrap();
        assert!(node.find("ben").unwrap().change_password, "somebody else knows the password");
        node.create(&NewAccount { change_password: Some(false), ..new("script", Role::Viewer) }, hash("x")).unwrap();
        assert!(!node.find("script").unwrap().change_password);
        assert_eq!(node.create(&new("BEN", Role::Viewer), hash("x")), Err(Refused::NameTaken("ben".into())));
    }

    #[test]
    fn while_there_is_no_enabled_admin_only_what_makes_one_is_done() {
        let without = || {
            let mut without = users(&[("olga", Role::Operator), ("anna", Role::Admin)]);
            without.accounts[1].enabled = false;
            without
        };
        for by in [CLI, DESKTOP] {
            assert_eq!(without().change("olga", &enabled(false), None, &by), Err(Refused::FirstAdmin));
            assert_eq!(without().change("olga", &Patch::default(), Some(hash("new")), &by), Err(Refused::FirstAdmin));
            assert_eq!(without().delete("olga", &by), Err(Refused::FirstAdmin));
            assert!(without().change("olga", &role(Role::Admin), None, &by).is_ok());
            assert!(without().change("Anna", &enabled(true), None, &by).is_ok());
        }
        assert_eq!(without().create(&new("ben", Role::Viewer), hash("x")), Err(Refused::FirstAdmin));
        assert!(without().create(&new("ben", Role::Admin), hash("x")).is_ok());
    }

    #[test]
    fn the_last_enabled_admin_stays() {
        for by in [CLI, DESKTOP] {
            let node = || users(&[("anna", Role::Admin), ("ben", Role::Viewer)]);
            assert_eq!(node().delete("anna", &by), Err(Refused::LastAdmin));
            assert_eq!(node().change("anna", &enabled(false), None, &by), Err(Refused::LastAdmin));
            assert_eq!(node().change("anna", &role(Role::Operator), None, &by), Err(Refused::LastAdmin));
            assert!(node().change("anna", &Patch::default(), Some(hash("new")), &by).is_ok());
            assert!(node().delete("ben", &by).is_ok());

            let two = || users(&[("anna", Role::Admin), ("carl", Role::Admin)]);
            assert!(two().delete("anna", &by).is_ok() && two().change("anna", &enabled(false), None, &by).is_ok());
        }
    }

    #[test]
    fn over_the_api_nobody_does_it_to_themselves_and_on_the_command_line_they_can() {
        let node = || users(&[("Anna", Role::Admin), ("carl", Role::Admin)]);
        let anna = node().accounts[0].clone();
        let (patches, me) = ([role(Role::Viewer), enabled(false)], signed_in(&anna));
        for patch in &patches {
            assert_eq!(node().change("anna", patch, None, &me), Err(Refused::OwnAccount));
            assert!(node().change("carl", patch, None, &me).is_ok());
            assert!(node().change("anna", patch, None, &CLI).is_ok());
        }
        assert_eq!(node().delete("ANNA", &me), Err(Refused::OwnAccount));
        assert_eq!(node().change("anna", &Patch::default(), Some(hash("new")), &me), Err(Refused::OwnAccount));
        assert_eq!(node().change("anna", &role(Role::Admin), None, &me), Ok(None), "it has this role already");
        assert!(node().delete("anna", &CLI).is_ok());
    }

    #[test]
    fn a_change_says_which_fields_and_never_the_password() {
        let mut node = users(&[("anna", Role::Admin), ("Ben", Role::Viewer)]);
        let mut change = |patch: Patch, password: Option<&str>| {
            let deed = node.change("ben", &patch, password.map(hash), &CLI).unwrap();
            let ben = node.find("ben").unwrap().clone();
            deed.map(|deed| (deed.action, deed.account, Json::Object(deed.detail), ben))
        };
        let (action, name, detail, ben) = change(Patch { enabled: Some(false), ..role(Role::Operator) }, None).unwrap();
        assert_eq!((action, name.as_str()), ("user.change", "Ben"));
        assert_eq!(detail, json!({"fields": ["role", "enabled"], "role": "operator", "enabled": false}));
        assert!(ben.password_was_token() && !ben.enabled);
        assert_eq!(
            change(Patch { enabled: Some(false), ..role(Role::Operator) }, None),
            None,
            "it is that way already"
        );

        let (action, _, detail, ben) = change(Patch::default(), Some("the new one")).unwrap();
        assert_eq!(action, "user.password");
        assert_eq!(detail, json!({"fields": ["password", "change_password"], "change_password": true}));
        assert!(ben.change_password && ben.password.is_of("the new one") && !ben.password_was_token());

        let for_a_script = Patch { change_password: Some(false), ..Patch::default() };
        let (action, _, detail, _) = change(for_a_script, Some("another one")).unwrap();
        assert_eq!((action, &detail["change_password"]), ("user.password", &json!(false)));
        let (action, _, detail, _) = change(role(Role::Viewer), Some("a third one")).unwrap();
        assert_eq!(action, "user.change", "more than the password");
        assert!(!detail.to_string().contains("one") && !detail.to_string().contains("argon2"), "{detail}");
        assert_eq!(node.change("zoe", &enabled(true), None, &CLI), Err(Refused::Unknown("zoe".into())));
    }

    #[test]
    fn who_was_let_in_as_an_account_that_is_another_one_now_changes_nothing() {
        let node = users(&[("anna", Role::Admin), ("olga", Role::Operator)]);
        let anna = node.accounts[0].clone();
        let may = |users: &Users, who: &Account, there: bool| {
            By::Account { who, via: "api", signed_in: &|| there }.may_manage(users, ManageUsers::Api)
        };
        assert_eq!(may(&node, &anna, true), Ok(()));
        assert_eq!(may(&node, &anna, false), Err(Refused::SignedOut), "the session ended meanwhile");
        assert_eq!(may(&users(&[]), &anna, true), Err(Refused::SignedOut));
        for change in [
            |a: &mut Account| a.role = Role::Operator,
            |a: &mut Account| a.enabled = false,
            |a: &mut Account| a.password = hash("another"),
        ] {
            let mut now = node.clone();
            change(&mut now.accounts[0]);
            assert_eq!(may(&now, &anna, true), Err(Refused::SignedOut));
        }
        assert_eq!(may(&node, &node.accounts[1], true), Err(Refused::Role));
        let mut must_change = node.clone();
        must_change.accounts[0].change_password = true;
        assert_eq!(may(&must_change, &must_change.accounts[0], true), Err(Refused::Role));
    }

    #[test]
    fn with_manage_users_command_line_only_the_command_line_changes_accounts() {
        let node = users(&[("anna", Role::Admin)]);
        for by in [signed_in(&node.accounts[0]), DESKTOP, By::FirstLogin { via: "ui" }] {
            assert_eq!(by.may_manage(&node, ManageUsers::CommandLine), Err(Refused::CommandLineOnly));
            assert_eq!(by.may_manage(&node, ManageUsers::Api), Ok(()));
        }
        assert_eq!(CLI.may_manage(&node, ManageUsers::CommandLine), Ok(()));
    }

    #[test]
    fn the_audit_log_names_who_did_it_and_when_the_command_line_did() {
        let anna = account("Anna", Role::Admin);
        let who = |by: By| {
            let Actor { who, role, via } = by.actor();
            [who, role, via]
        };
        assert_eq!(who(signed_in(&anna)), ["Anna", "admin", "api"]);
        assert_eq!(who(DESKTOP), ["desktop", "admin", "ui"]);
        assert_eq!(who(By::FirstLogin { via: "ui" }), ["setup", "admin", "ui"]);
        let deed = Deed::new("user.delete", "ben", json!({"role": "viewer"}));
        let (actor, change) = Done::new(deed, "root", DateTime::UNIX_EPOCH).entry();
        assert_eq!([actor.who, actor.role, actor.via], ["root", "admin", "cli"]);
        assert_eq!((change.action.as_str(), change.target.as_str()), ("user.delete", "ben"));
        assert_eq!(change.detail, Some(json!({"role": "viewer", "time": "1970-01-01T00:00:00Z"})));
    }
}
