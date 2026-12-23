//! The sessions (RFC 0005 section 2). They are in memory only, by their SHA-256: a restart ends them, and a picture of the memory
//! lets nobody in.

use std::collections::HashMap;
use std::io;
use std::sync::Mutex;
use std::time::Duration;

use opentag_core::accounts::{name, Account};
use opentag_core::sync::lock;
use opentag_shared::child::new_secret;

use super::{sha256, Clock, Digest};

/// Without a request, and at the longest.
const IDLE: Duration = Duration::from_secs(12 * 3600);
const LONGEST: Duration = Duration::from_secs(30 * 24 * 3600);
/// Of one account. The oldest ends when there is one more.
const PER_ACCOUNT: usize = 50;

struct Session {
    /// As it was at the sign-in, or after it changed its own password in this session.
    account: Account,
    began: Duration,
    seen: Duration,
    /// Counts the sessions, so that one is the oldest whatever the clock says.
    number: u64,
    /// It is giving its account another password now, and goes on with that one.
    is_changing: bool,
}

impl Session {
    fn is_over(&self, now: Duration) -> bool {
        now.saturating_sub(self.seen) >= IDLE || now.saturating_sub(self.began) >= LONGEST
    }
}

pub(super) struct Sessions {
    clock: Clock,
    open: Mutex<HashMap<Digest, Session>>,
}

impl Sessions {
    pub fn new(clock: Clock) -> Self {
        Self { clock, open: Mutex::default() }
    }

    /// The secret of a new session. `Err`: the system has no random numbers.
    pub fn begin(&self, account: Account) -> io::Result<String> {
        let secret = new_secret()?;
        let now = (self.clock)();
        let mut open = lock(&self.open);
        open.retain(|_, session| !session.is_over(now));
        let own = open.iter().filter(|(_, session)| name::is_same(&session.account.name, &account.name));
        let mut own: Vec<(u64, Digest)> = own.map(|(key, session)| (session.number, *key)).collect();
        own.sort_unstable();
        for (_, oldest) in own.iter().take((own.len() + 1).saturating_sub(PER_ACCOUNT)) {
            open.remove(oldest);
        }
        let number = open.values().map(|session| session.number + 1).max().unwrap_or(0);
        open.insert(sha256(&secret), Session { account, began: now, seen: now, number, is_changing: false });
        Ok(secret)
    }

    /// Whose session this is. Whether the account is still the same one is for the caller to ask. Looking keeps it alive.
    pub fn account(&self, key: &Digest) -> Option<Account> {
        let now = (self.clock)();
        let mut open = lock(&self.open);
        let session = open.get_mut(key)?;
        if session.is_over(now) {
            open.remove(key);
            return None;
        }
        session.seen = now;
        Some(session.account.clone())
    }

    pub fn is_open(&self, key: &Digest) -> bool {
        let now = (self.clock)();
        lock(&self.open).get(key).is_some_and(|session| !session.is_over(now))
    }

    pub fn end(&self, key: &Digest) {
        lock(&self.open).remove(key);
    }

    /// The account is about to get another password in this session, which does not end by that.
    pub fn changes_password<'a>(&'a self, key: &'a Digest) -> Changing<'a> {
        self.set_changing(key, true, None);
        Changing { sessions: self, key, account: None }
    }

    fn set_changing(&self, key: &Digest, is_changing: bool, account: Option<Account>) {
        if let Some(session) = lock(&self.open).get_mut(key) {
            session.is_changing = is_changing;
            session.account = account.unwrap_or_else(|| session.account.clone());
        }
    }

    /// Ends those whose account is not the one it was.
    pub fn keep(&self, is_current: impl Fn(&Account) -> bool) {
        lock(&self.open).retain(|_, session| session.is_changing || is_current(&session.account));
    }
}

/// A session whose account is getting another password, until this is dropped.
pub(super) struct Changing<'a> {
    sessions: &'a Sessions,
    key: &'a Digest,
    /// The account as it is then, when it worked.
    pub account: Option<Account>,
}

impl Drop for Changing<'_> {
    fn drop(&mut self) {
        self.sessions.set_changing(self.key, false, self.account.take());
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{account, Time};
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    fn is_open(sessions: &Sessions, secret: &str) -> bool {
        sessions.account(&sha256(secret)).is_some()
    }

    #[test]
    fn a_session_is_256_random_bits_and_nothing_of_it_is_kept() {
        let sessions = Sessions::new(Time::default().clock());
        let (a, b) = (sessions.begin(account("anna")).unwrap(), sessions.begin(account("anna")).unwrap());
        assert!(a != b && a.len() == 64 && a.chars().all(|c| c.is_ascii_hexdigit()), "{a}");
        let kept: Vec<String> = lock(&sessions.open).keys().map(|key| opentag_core::text::hex(key)).collect();
        assert!(!kept.contains(&a) && !kept.contains(&b));
        assert!(is_open(&sessions, &a) && !is_open(&sessions, &a.to_uppercase()) && !is_open(&sessions, ""));
    }

    #[test]
    fn a_session_ends_after_12_hours_without_a_request_and_after_30_days() {
        let time = Time::default();
        let sessions = Sessions::new(time.clock());
        let (idle, busy) = (sessions.begin(account("anna")).unwrap(), sessions.begin(account("anna")).unwrap());
        for hours in (0..30 * 24).step_by(11) {
            assert!(is_open(&sessions, &busy), "after {hours} hours");
            assert!(sessions.is_open(&sha256(&busy)));
            time.pass(11 * HOUR);
        }
        assert!(!sessions.is_open(&sha256(&idle)) && !is_open(&sessions, &idle));
        assert!(!sessions.is_open(&sha256(&busy)) && !is_open(&sessions, &busy), "30 days are over");

        let idle = sessions.begin(account("anna")).unwrap();
        time.pass(12 * HOUR - Duration::from_secs(1));
        assert!(sessions.is_open(&sha256(&idle)), "to ask whether it is open keeps nothing alive");
        time.pass(Duration::from_secs(1));
        assert!(!is_open(&sessions, &idle));
        sessions.begin(account("ben")).unwrap();
        assert_eq!(lock(&sessions.open).len(), 1, "what is over is not kept");
    }

    #[test]
    fn an_account_has_50_sessions_and_the_oldest_ends_for_the_next() {
        let sessions = Sessions::new(Time::default().clock());
        let other = sessions.begin(account("ben")).unwrap();
        let all: Vec<String> = (0..52).map(|_| sessions.begin(account("anna")).unwrap()).collect();
        let open: Vec<bool> = all.iter().map(|secret| is_open(&sessions, secret)).collect();
        assert_eq!((&open[..2], open[2..].iter().all(|open| *open)), (&[false, false][..], true));
        assert!(is_open(&sessions, &other));
    }

    #[test]
    fn the_session_that_changes_the_password_goes_on_and_the_others_end() {
        let sessions = Sessions::new(Time::default().clock());
        let [own, other, ben] = ["anna", "anna", "ben"].map(|name| sessions.begin(account(name)).unwrap());
        let now = account("anna"); // another salt, so it is another password
        let key = sha256(&own);
        let mut changing = sessions.changes_password(&key);
        let is_current = |a: &Account| a.name == "ben" || a.is_unchanged(&now);
        // somebody else's change is looked at in the middle of it
        sessions.keep(is_current);
        assert!(is_open(&sessions, &own) && !is_open(&sessions, &other) && is_open(&sessions, &ben));
        changing.account = Some(now.clone());
        drop(changing);
        sessions.keep(is_current);
        assert!(sessions.account(&sha256(&own)).unwrap().is_unchanged(&now));

        drop(sessions.changes_password(&key));
        sessions.keep(|_| false);
        assert!(!is_open(&sessions, &own), "it failed, and the account is another one");
    }
}
