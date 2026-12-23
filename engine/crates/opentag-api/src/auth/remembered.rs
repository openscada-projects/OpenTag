//! The names and passwords of HTTP Basic that were right a moment ago, so that a script that asks often does not cost a hash each
//! time (RFC 0005 section 2). What is kept is a hash with a key that is only in the memory of this process.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use opentag_core::accounts::Account;
use opentag_core::sync::lock;
use opentag_shared::child::new_secret;
use ring::hmac;

use super::{Clock, Digest};

const KEPT_FOR: Duration = Duration::from_secs(5 * 60);
/// More than there are accounts and scripts. A pair that has no place is checked each time.
const MOST_KEPT: usize = 10_000;

pub(super) struct Remembered {
    clock: Clock,
    key: hmac::Key,
    pairs: Mutex<HashMap<Digest, (Account, Duration)>>,
}

impl Remembered {
    pub fn new(clock: Clock) -> Self {
        let key = new_secret().expect("the operating system has random numbers");
        Self { clock, key: hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes()), pairs: Mutex::default() }
    }

    fn digest(&self, name: &str, password: &str) -> Digest {
        let mut hash = hmac::Context::with_key(&self.key);
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update(password.as_bytes());
        hash.sign().as_ref().try_into().expect("SHA-256 has 32 bytes")
    }

    /// The account this was right for. Whether it is still the same one is for the caller to ask.
    pub fn find(&self, name: &str, password: &str) -> Option<Account> {
        let now = (self.clock)();
        let pairs = lock(&self.pairs);
        let (account, until) = pairs.get(&self.digest(name, password))?;
        (now < *until).then(|| account.clone())
    }

    pub fn remember(&self, name: &str, password: &str, account: Account) {
        let now = (self.clock)();
        let mut pairs = lock(&self.pairs);
        pairs.retain(|_, (_, until)| now < *until);
        if pairs.len() < MOST_KEPT {
            pairs.insert(self.digest(name, password), (account, now + KEPT_FOR));
        }
    }

    /// Forgets the pairs of the accounts that are not what they were.
    pub fn keep(&self, is_current: impl Fn(&Account) -> bool) {
        lock(&self.pairs).retain(|_, (account, _)| is_current(account));
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{account, Time};
    use super::*;

    #[test]
    fn a_pair_is_remembered_for_5_minutes_and_only_as_it_was_sent() {
        let time = Time::default();
        let pairs = Remembered::new(time.clock());
        pairs.remember("anna", "b:c", account("anna"));
        assert_eq!(pairs.find("anna", "b:c").unwrap().name, "anna");
        for (name, password) in [("anna", "b:d"), ("annab", ":c"), ("ann", "ab:c"), ("ben", "b:c"), ("", "")] {
            assert!(pairs.find(name, password).is_none(), "{name} {password}");
        }
        time.pass(KEPT_FOR - Duration::from_secs(1));
        assert!(pairs.find("anna", "b:c").is_some());
        time.pass(Duration::from_secs(1));
        assert!(pairs.find("anna", "b:c").is_none(), "to use it does not make it last longer");
        pairs.remember("ben", "x", account("ben"));
        assert_eq!(lock(&pairs.pairs).len(), 1, "what is over is not kept");
        pairs.keep(|_| false);
        assert!(pairs.find("ben", "x").is_none());
    }
}
