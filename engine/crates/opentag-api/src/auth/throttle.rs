//! How long an address has to wait after wrong passwords (RFC 0005 section 2).
//!
//! A try counts from the moment it begins, so that many at once do not get past the limit, and is taken back when the password was
//! right. Whoever is told to wait has not tried, so waiting never makes the wait longer. Logins of one name from one address go one after
//! the other: more than five right ones at the same moment would otherwise count as wrong ones that are not decided yet.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opentag_core::sync::lock;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use super::address::Address;
use super::{sha256, Clock, Digest};

/// So many wrong tries for one name from one address, and then it waits: 1 s, and twice as long after each of the next ones.
const PER_NAME: usize = 5;
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// So many in a minute from one address, whatever the names.
const PER_MINUTE: usize = 30;
const MINUTE: Duration = Duration::from_secs(60);
const FORGOTTEN_AFTER: Duration = Duration::from_secs(15 * 60);
/// Of each kind of count. The one that was not used for the longest time makes room.
const MOST_KEPT: usize = 10_000;
/// Of one name: as many as the longest wait needs.
const TRIES_KEPT: usize = PER_NAME + 6;
/// So many logins of one name from one address wait for each other. An account has no more sessions than that.
const MOST_AT_ONCE: usize = 50;

/// Where from, and for which name in lower case. A name can be as long as a request, so what is kept is its hash.
type Key = (Address, Digest);

pub(super) struct Throttle {
    clock: Clock,
    state: Mutex<State>,
    /// Of the names somebody is signing in as at this moment.
    turns: Mutex<HashMap<Key, Arc<AsyncMutex<()>>>>,
}

#[derive(Default)]
struct State {
    number: u64,
    names: HashMap<Key, Tries>,
    addresses: HashMap<Address, Tries>,
    /// Who has signed in from where since the start.
    known: HashMap<Key, Duration>,
}

/// The tries that were wrong or are not decided, the newest last, each with its number.
#[derive(Default)]
struct Tries(VecDeque<(u64, Duration)>);

/// A try that has begun. It is a wrong one unless it is taken back.
pub(super) struct Try {
    number: u64,
    key: Key,
}

impl Tries {
    fn last(&self) -> Duration {
        self.0.back().map_or(Duration::ZERO, |(_, at)| *at)
    }

    fn forget_until(&mut self, now: Duration, after: Duration) {
        while self.0.front().is_some_and(|(_, at)| now.saturating_sub(*at) >= after) {
            self.0.pop_front();
        }
    }

    /// The newest ones, `most` of them at the most.
    fn add(&mut self, entry: (u64, Duration), most: usize) {
        self.0.push_back(entry);
        if self.0.len() > most {
            self.0.pop_front();
        }
    }

    /// For one name: until when, if it has to wait.
    fn next_for_a_name(&self) -> Option<Duration> {
        let too_many = self.0.len().checked_sub(PER_NAME)?;
        let wait = Duration::from_secs(1 << too_many.min(6)).min(LONGEST_WAIT);
        Some(self.last() + wait)
    }

    /// For one address: until fewer than 30 are within the last minute.
    fn next_for_an_address(&self) -> Option<Duration> {
        let oldest = self.0.len().checked_sub(PER_MINUTE)?;
        Some(self.0[oldest].1 + MINUTE)
    }
}

impl Throttle {
    pub fn new(clock: Clock) -> Self {
        Self { clock, state: Mutex::default(), turns: Mutex::default() }
    }

    /// Before a login begins: waits for the ones of this name from this address that came before, until each has let go of what it got
    /// here. `None` when too many wait already.
    pub async fn turn(&self, from: Address, name: &str) -> Option<OwnedMutexGuard<()>> {
        let turn = {
            let mut turns = lock(&self.turns);
            // whoever waits or has the turn holds the other end
            turns.retain(|_, turn| Arc::strong_count(turn) > 1);
            let turn = turns.entry(key(from, name)).or_default();
            if Arc::strong_count(turn) > MOST_AT_ONCE {
                return None;
            }
            turn.clone()
        };
        Some(turn.lock_owned().await)
    }

    /// Before a password is looked at. `Err`: how long to wait.
    pub fn begin(&self, from: Address, name: &str) -> Result<Try, Duration> {
        let now = (self.clock)();
        let key = key(from, name);
        let from = key.0;
        let state = &mut *lock(&self.state);
        let of_name = state.names.get(&key).filter(|tries| now.saturating_sub(tries.last()) < FORGOTTEN_AFTER);
        let of_address = state.addresses.get_mut(&from).filter(|_| !state.known.contains_key(&key));
        let of_address = of_address.and_then(|tries| {
            tries.forget_until(now, MINUTE);
            tries.next_for_an_address()
        });
        let until = of_name.and_then(Tries::next_for_a_name).max(of_address).unwrap_or(now);
        if until > now {
            return Err(until - now);
        }

        state.number += 1;
        let entry = (state.number, now);
        let names = place_for(&mut state.names, key, |tries| tries.last());
        if now.saturating_sub(names.last()) >= FORGOTTEN_AFTER {
            names.0.clear();
        }
        names.add(entry, TRIES_KEPT);
        place_for(&mut state.addresses, from, |tries| tries.last()).add(entry, PER_MINUTE);
        Ok(Try { number: state.number, key })
    }

    /// The password was right, and whoever knows it is known at this address.
    pub fn was_right(&self, tried: &Try) {
        let now = (self.clock)();
        self.take_back(tried);
        *place_for(&mut lock(&self.state).known, tried.key, |at| *at) = now;
    }

    /// No password was compared after all.
    pub fn take_back(&self, tried: &Try) {
        let state = &mut *lock(&self.state);
        for tries in [state.names.get_mut(&tried.key), state.addresses.get_mut(&tried.key.0)].into_iter().flatten() {
            tries.0.retain(|(number, _)| *number != tried.number);
        }
    }
}

fn key(from: Address, name: &str) -> Key {
    (from.network(), sha256(name.to_lowercase()))
}

/// The value of `key`, a new one if there is none. When there are too many, the oldest makes room.
fn place_for<K: Hash + Eq + Copy, V: Default>(map: &mut HashMap<K, V>, key: K, at: impl Fn(&V) -> Duration) -> &mut V {
    if map.len() >= MOST_KEPT && !map.contains_key(&key) {
        if let Some(oldest) = map.iter().min_by_key(|(_, value)| at(value)).map(|(key, _)| *key) {
            map.remove(&oldest);
        }
    }
    map.entry(key).or_default()
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;

    use super::super::testing::{address, Time};
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn wrong(throttle: &Throttle, from: &str, name: &str) -> Result<(), u64> {
        throttle.begin(address(from), name).map(drop).map_err(|wait| wait.as_secs())
    }

    #[test]
    fn after_5_wrong_tries_a_name_waits_from_that_address_twice_as_long_each_time() {
        let time = Time::default();
        let throttle = Throttle::new(time.clock());
        for _ in 0..5 {
            assert_eq!(wrong(&throttle, "192.0.2.7", "anna"), Ok(()));
        }
        for wait in [1, 2, 4, 8, 16, 32, 60, 60, 60] {
            assert_eq!(wrong(&throttle, "192.0.2.7", "ANNA"), Err(wait), "whatever the case");
            assert_eq!(wrong(&throttle, "192.0.2.7", "anna"), Err(wait), "to be told to wait is no try");
            time.pass(Duration::from_secs(wait - 1));
            assert_eq!(wrong(&throttle, "192.0.2.7", "anna"), Err(1));
            assert_eq!(wrong(&throttle, "192.0.2.7", "ben"), Ok(()), "another name");
            assert_eq!(wrong(&throttle, "192.0.2.8", "anna"), Ok(()), "another address");
            time.pass(5 * 60 * SECOND);
            throttle.state.lock().unwrap().names.retain(|(from, _), _| *from == address("192.0.2.7"));
            throttle.state.lock().unwrap().names.retain(|(_, name), _| *name == sha256("anna"));
            assert_eq!(wrong(&throttle, "192.0.2.7", "anna"), Ok(()));
        }
    }

    #[test]
    fn many_tries_at_once_do_not_get_past_the_limit() {
        let throttle = Throttle::new(Time::default().clock());
        let begun: Vec<_> = (0..500).filter_map(|_| throttle.begin(address("192.0.2.7"), "anna").ok()).collect();
        assert_eq!(begun.len(), 5);
        // one of them was right: it is as if it had not been made
        throttle.was_right(&begun[2]);
        assert_eq!(wrong(&throttle, "192.0.2.7", "anna"), Ok(()));
        assert_eq!(wrong(&throttle, "192.0.2.7", "anna"), Err(1));
    }

    #[tokio::test]
    async fn logins_of_one_name_from_one_address_wait_for_each_other_and_not_too_many_of_them() {
        let throttle = Throttle::new(Time::default().clock());
        let turn = |from, name| Box::pin(throttle.turn(address(from), name));
        let has_the_turn = turn("192.0.2.7", "anna").await.unwrap();
        let mut waiting: Vec<_> = (1..MOST_AT_ONCE).map(|_| turn("192.0.2.7", "ANNA")).collect();
        for one in &mut waiting {
            assert!(one.now_or_never().is_none(), "it waits");
        }
        assert!(turn("192.0.2.7", "anna").await.is_none(), "one too many");
        for (from, name) in [("192.0.2.7", "ben"), ("192.0.2.8", "anna")] {
            assert!(turn(from, name).await.is_some(), "{from} {name}");
        }
        drop(has_the_turn);
        for one in waiting {
            assert!(one.await.is_some());
        }
        assert!(turn("192.0.2.7", "ben").await.is_some());
        assert_eq!(throttle.turns.lock().unwrap().len(), 1, "the names of before are forgotten");
    }

    #[test]
    fn a_right_password_takes_back_its_own_try_and_no_other() {
        let time = Time::default();
        let throttle = Throttle::new(time.clock());
        for _ in 0..4 {
            wrong(&throttle, "192.0.2.7", "anna").unwrap();
        }
        for _ in 0..20 {
            throttle.was_right(&throttle.begin(address("192.0.2.7"), "anna").unwrap());
        }
        wrong(&throttle, "192.0.2.7", "anna").unwrap();
        assert_eq!(wrong(&throttle, "192.0.2.7", "anna"), Err(1), "somebody else at this address guesses");
        time.pass(SECOND);
        for _ in 0..3 {
            throttle.was_right(&throttle.begin(address("192.0.2.7"), "anna").unwrap());
        }
    }

    #[test]
    fn after_30_wrong_tries_in_a_minute_an_address_waits_for_names_it_has_not_signed_in_as() {
        let time = Time::default();
        let throttle = Throttle::new(time.clock());
        throttle.was_right(&throttle.begin(address("192.0.2.7"), "anna").unwrap());
        for n in 0..30 {
            assert_eq!(wrong(&throttle, "192.0.2.7", &format!("name{n}")), Ok(()));
            time.pass(SECOND);
        }
        assert_eq!(wrong(&throttle, "192.0.2.7", "ben"), Err(30), "the first of them is a minute old then");
        assert_eq!(wrong(&throttle, "192.0.2.7", "name0"), Err(30));
        assert_eq!(wrong(&throttle, "192.0.2.8", "ben"), Ok(()), "another address");
        for _ in 0..5 {
            assert_eq!(wrong(&throttle, "192.0.2.7", "Anna"), Ok(()), "who has signed in from there");
        }
        assert_eq!(wrong(&throttle, "192.0.2.7", "anna"), Err(1), "has the limit of the name");
        time.pass(35 * SECOND);
        assert_eq!(wrong(&throttle, "192.0.2.7", "ben"), Ok(()));
        time.pass(60 * SECOND);
        assert_eq!(wrong(&throttle, "192.0.2.7", "name0"), Ok(()));
    }

    #[test]
    fn a_count_is_forgotten_15_minutes_after_the_last_try() {
        let time = Time::default();
        let throttle = Throttle::new(time.clock());
        for _ in 0..5 {
            wrong(&throttle, "192.0.2.7", "anna").unwrap();
        }
        time.pass(15 * 60 * SECOND - SECOND);
        wrong(&throttle, "192.0.2.7", "anna").unwrap();
        assert_eq!(wrong(&throttle, "192.0.2.7", "anna"), Err(2), "the sixth");
        time.pass(15 * 60 * SECOND);
        for _ in 0..5 {
            assert_eq!(wrong(&throttle, "192.0.2.7", "anna"), Ok(()));
        }
        assert_eq!(wrong(&throttle, "192.0.2.7", "anna"), Err(1));
    }

    #[test]
    fn a_computer_with_many_ipv6_addresses_is_one_and_ipv4_in_ipv6_is_ipv4() {
        let throttle = Throttle::new(Time::default().clock());
        for n in 1..=5 {
            assert_eq!(wrong(&throttle, &format!("2001:db8:1:2::{n}"), "anna"), Ok(()));
        }
        assert_eq!(wrong(&throttle, "2001:db8:1:2:a::1", "anna"), Err(1));
        assert_eq!(wrong(&throttle, "2001:db8:1:3::1", "anna"), Ok(()));
        for from in ["192.0.2.7", "::ffff:192.0.2.7", "192.0.2.7", "::ffff:192.0.2.7", "192.0.2.7"] {
            assert_eq!(wrong(&throttle, from, "anna"), Ok(()));
        }
        assert_eq!(wrong(&throttle, "::ffff:192.0.2.7", "anna"), Err(1));
    }

    #[test]
    fn at_most_10_000_counts_are_kept_and_the_oldest_makes_room() {
        let time = Time::default();
        let throttle = Throttle::new(time.clock());
        // a network of its own each time
        let from = |n: u32| format!("2001:db8:0:{n:x}::");
        for n in 0..10_010 {
            wrong(&throttle, &from(n), "anna").unwrap();
            time.pass(Duration::from_millis(1));
        }
        let state = throttle.state.lock().unwrap();
        assert_eq!((state.names.len(), state.addresses.len()), (10_000, 10_000));
        let is_kept = |n: u32| state.addresses.contains_key(&address(&from(n)));
        assert!(!is_kept(9) && is_kept(10));
    }
}
