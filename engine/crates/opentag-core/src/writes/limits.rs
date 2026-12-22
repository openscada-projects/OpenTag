//! Rate limits (RFC 0002 §6): a sliding minute per tag, per device, per principal and per node, all checked
//! before the confirmation step, and the suspension of a client that keeps being refused. The clock is passed in,
//! so tests move time without sleeping.

use std::collections::{HashMap, VecDeque};

use chrono::{DateTime, Duration, Utc};

use super::Code;
use crate::config::grants::WriteLimits;

#[derive(Default)]
pub struct Limiter {
    tags: HashMap<String, VecDeque<DateTime<Utc>>>,
    devices: HashMap<String, VecDeque<DateTime<Utc>>>,
    principals: HashMap<String, VecDeque<DateTime<Utc>>>,
    node: VecDeque<DateTime<Utc>>,
    refusals: HashMap<String, VecDeque<DateTime<Utc>>>,
    suspended_until: HashMap<String, DateTime<Utc>>,
}

fn prune(q: &mut VecDeque<DateTime<Utc>>, now: DateTime<Utc>) {
    while q.front().is_some_and(|t| now - *t >= Duration::seconds(60)) {
        q.pop_front();
    }
}

fn over(q: &mut VecDeque<DateTime<Utc>>, now: DateTime<Utc>, limit: i64) -> bool {
    prune(q, now);
    q.len() as i64 >= limit
}

impl Limiter {
    /// Is `who` suspended now?
    pub fn suspended(&mut self, who: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self.suspended_until.get(who) {
            Some(until) if *until > now => Some(*until),
            Some(_) => {
                self.suspended_until.remove(who);
                None
            }
            None => None,
        }
    }

    /// The first limit that is used up, without counting this attempt.
    pub fn exceeded(
        &mut self,
        now: DateTime<Utc>,
        who: &str,
        device: &str,
        tag_key: &str,
        tag_limit: i64,
        l: &WriteLimits,
    ) -> Option<Code> {
        if over(self.tags.entry(tag_key.to_string()).or_default(), now, tag_limit) {
            return Some(Code::RateTag);
        }
        if over(self.devices.entry(device.to_string()).or_default(), now, l.per_device_per_min) {
            return Some(Code::RateDevice);
        }
        if over(self.principals.entry(who.to_string()).or_default(), now, l.per_principal_per_min) {
            return Some(Code::RatePrincipal);
        }
        if over(&mut self.node, now, l.per_node_per_min) {
            return Some(Code::RateNode);
        }
        None
    }

    /// Count one attempt that goes to the wire.
    pub fn count(&mut self, now: DateTime<Utc>, who: &str, device: &str, tag_key: &str) {
        self.tags.entry(tag_key.to_string()).or_default().push_back(now);
        self.devices.entry(device.to_string()).or_default().push_back(now);
        self.principals.entry(who.to_string()).or_default().push_back(now);
        self.node.push_back(now);
    }

    /// Note a refusal of `who`; returns the end of the suspension when this one started it.
    pub fn refused(&mut self, now: DateTime<Utc>, who: &str, l: &WriteLimits) -> Option<DateTime<Utc>> {
        let q = self.refusals.entry(who.to_string()).or_default();
        prune(q, now);
        q.push_back(now);
        if q.len() as i64 >= l.refusals_before_suspension && !self.suspended_until.contains_key(who) {
            let until = now + Duration::minutes(l.suspension_minutes);
            self.suspended_until.insert(who.to_string(), until);
            q.clear();
            return Some(until);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lim() -> WriteLimits {
        WriteLimits {
            per_device_per_min: 3,
            per_principal_per_min: 5,
            per_node_per_min: 5,
            refusals_before_suspension: 3,
            suspension_minutes: 10,
        }
    }

    #[test]
    fn each_bucket_in_order_and_the_minute_slides() {
        let mut l = Limiter::default();
        let t0 = Utc::now();
        let ask = |l: &mut Limiter, t, who: &str, dev: &str, tag: &str| l.exceeded(t, who, dev, tag, 2, &lim());
        assert_eq!(ask(&mut l, t0, "a", "d", "d/t"), None);
        l.count(t0, "a", "d", "d/t");
        l.count(t0, "a", "d", "d/t");
        assert_eq!(ask(&mut l, t0, "a", "d", "d/t"), Some(Code::RateTag));
        // another tag of the device: the device bucket has 2 of 3
        assert_eq!(ask(&mut l, t0, "a", "d", "d/u"), None);
        l.count(t0, "a", "d", "d/u");
        assert_eq!(ask(&mut l, t0, "a", "d", "d/v"), Some(Code::RateDevice));
        // another device, same principal: 4 of 5, then 5 of 5
        l.count(t0, "a", "e", "e/t");
        assert_eq!(ask(&mut l, t0, "a", "e", "e/u"), None);
        l.count(t0, "a", "e", "e/t");
        assert_eq!(ask(&mut l, t0, "a", "e", "e/u"), Some(Code::RatePrincipal));
        // another principal: the node has had 2 + 1 + 2 = 5
        assert_eq!(ask(&mut l, t0, "b", "f", "f/t"), Some(Code::RateNode));
        // a minute later everything is free again
        let t1 = t0 + Duration::seconds(60);
        assert_eq!(ask(&mut l, t1, "a", "d", "d/t"), None);
    }

    #[test]
    fn repeated_refusals_suspend_for_the_window() {
        let mut l = Limiter::default();
        let t0 = Utc::now();
        assert_eq!(l.refused(t0, "a", &lim()), None);
        assert_eq!(l.refused(t0, "a", &lim()), None);
        assert!(l.suspended("a", t0).is_none());
        let until = l.refused(t0, "a", &lim()).expect("the third refusal suspends");
        assert_eq!(until, t0 + Duration::minutes(10));
        assert_eq!(l.suspended("a", t0 + Duration::minutes(9)), Some(until));
        assert!(l.suspended("b", t0).is_none(), "only that client");
        assert!(l.suspended("a", t0 + Duration::minutes(10)).is_none());
        // refusals older than a minute do not add up
        let mut l2 = Limiter::default();
        l2.refused(t0, "a", &lim());
        l2.refused(t0 + Duration::seconds(61), "a", &lim());
        assert_eq!(l2.refused(t0 + Duration::seconds(120), "a", &lim()), None);
    }
}
