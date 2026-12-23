//! What the logs are told of the sign-ins (RFC 0005 section 5). A wrong password goes to the log of the engine and a right one to
//! the audit log, each so seldom that neither somebody who guesses nor a script that signs in for each request can fill the disk.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use opentag_core::accounts::Account;
use opentag_core::config::audit::{Actor, AuditLog, Change};
use opentag_core::sync::lock;
use serde_json::json;

use super::address::Address;
use super::{Client, Clock};
use crate::refusals::UNKNOWN;

/// Of all wrong passwords together, one line in this time.
const WRONG_EVERY: Duration = Duration::from_secs(1);
/// Of one account from one address, one entry in this time.
const RIGHT_EVERY: Duration = Duration::from_secs(3600);
const MOST_KEPT: usize = 10_000;

pub(super) struct Told {
    clock: Clock,
    /// When the last line was written, and how many were not since.
    wrong: Mutex<(Option<Duration>, u64)>,
    right: Mutex<HashMap<(String, Address), Duration>>,
}

impl Told {
    pub fn new(clock: Clock) -> Self {
        Self { clock, wrong: Mutex::default(), right: Mutex::default() }
    }

    /// A line about this one? Then with how many that had none.
    fn wrong_is_due(&self) -> Option<u64> {
        let now = (self.clock)();
        let mut wrong = lock(&self.wrong);
        if wrong.0.is_some_and(|last| now.saturating_sub(last) < WRONG_EVERY) {
            wrong.1 += 1;
            return None;
        }
        wrong.0 = Some(now);
        Some(std::mem::take(&mut wrong.1))
    }

    /// `account` is the one of that name. Without one the name is not written: people type passwords into that field.
    pub fn wrong(&self, account: Option<&Account>, client: &Client) {
        let Some(suppressed) = self.wrong_is_due() else { return };
        let (who, address) = (account.map_or(UNKNOWN, |a| a.name.as_str()), client.address.text());
        if suppressed > 0 {
            tracing::warn!(who, client = address, via = client.via, suppressed, "api.sign_in_refused");
        } else {
            tracing::warn!(who, client = address, via = client.via, "api.sign_in_refused");
        }
    }

    /// `how` is `login` or `basic`. That it cannot be written stops nobody: they may be needed to repair the disk.
    pub fn right(&self, account: &Account, client: &Client, how: &str, audit: &AuditLog) {
        let now = (self.clock)();
        let who = (account.name.clone(), client.address);
        let is_due = lock(&self.right).get(&who).is_none_or(|last| now.saturating_sub(*last) >= RIGHT_EVERY);
        if !is_due {
            return;
        }
        let actor = Actor { who: account.name.clone(), role: account.role.as_str().into(), via: client.via.into() };
        let change = Change {
            action: "session.login".into(),
            target: account.name.clone(),
            detail: Some(json!({"how": how, "client": client.address.text()})),
            ..Change::default()
        };
        if let Err(e) = audit.record(&actor, &change) {
            tracing::warn!(who = %account.name, error = %e, "api.sign_in_not_recorded");
            return;
        }
        let mut right = lock(&self.right);
        if right.len() >= MOST_KEPT {
            right.retain(|_, last| now.saturating_sub(*last) < RIGHT_EVERY);
        }
        right.insert(who, now);
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{account, address, folder, Time};
    use super::*;

    #[test]
    fn wrong_passwords_have_one_line_a_second_together() {
        let time = Time::default();
        let told = Told::new(time.clock());
        assert_eq!(told.wrong_is_due(), Some(0));
        assert!((0..4).all(|_| told.wrong_is_due().is_none()));
        time.pass(WRONG_EVERY);
        assert_eq!((told.wrong_is_due(), told.wrong_is_due()), (Some(4), None));
        time.pass(WRONG_EVERY);
        assert_eq!(told.wrong_is_due(), Some(1));
    }

    #[test]
    fn a_sign_in_is_recorded_once_an_hour_for_an_account_and_an_address() {
        let folder = folder();
        let audit = AuditLog::new(Some(folder.join("audit.jsonl")));
        let (time, anna) = (Time::default(), account("anna"));
        let told = Told::new(time.clock());
        let sign_in = |from: &str, account: &Account| {
            told.right(account, &Client { address: address(from), via: "api" }, "login", &audit);
            audit.head().unwrap().0
        };
        assert_eq!([sign_in("192.0.2.7", &anna), sign_in("192.0.2.7", &anna)], [1, 1]);
        assert_eq!([sign_in("192.0.2.8", &anna), sign_in("192.0.2.7", &account("ben"))], [2, 3]);
        time.pass(RIGHT_EVERY - Duration::from_secs(1));
        assert_eq!(sign_in("192.0.2.7", &anna), 3);
        time.pass(Duration::from_secs(1));
        assert_eq!([sign_in("192.0.2.7", &anna), sign_in("192.0.2.7", &anna)], [4, 4]);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_sign_in_that_could_not_be_recorded_is_recorded_the_next_time() {
        let folder = folder();
        std::fs::write(folder.join("data"), "a file where the folder should be").unwrap();
        let audit = AuditLog::new(Some(folder.join("data/audit.jsonl")));
        let (told, client) = (Told::new(Time::default().clock()), Client { address: address("192.0.2.7"), via: "api" });
        told.right(&account("anna"), &client, "login", &audit);
        std::fs::remove_file(folder.join("data")).unwrap();
        told.right(&account("anna"), &client, "login", &audit);
        assert_eq!(audit.head().unwrap().0, 1);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
