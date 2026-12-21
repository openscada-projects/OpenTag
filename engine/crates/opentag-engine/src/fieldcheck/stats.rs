//! The numbers of a field check: cycle-time statistics and the quality tally of each tag. Pure.

use std::collections::BTreeMap;

use serde_json::{json, Value as Json};

/// One decimal, as the engine reports cycle times.
pub fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// Cycle times of a run, in milliseconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Timing {
    pub cycles: usize,
    pub min_ms: f64,
    pub avg_ms: f64,
    /// Nearest rank: the smallest sample that at least 95 % of the samples do not exceed.
    pub p95_ms: f64,
    pub max_ms: f64,
}

impl Timing {
    /// `None` when there is no sample.
    pub fn of(samples_ms: &[f64]) -> Option<Timing> {
        if samples_ms.is_empty() {
            return None;
        }
        let mut sorted = samples_ms.to_vec();
        sorted.sort_by(f64::total_cmp);
        let n = sorted.len();
        let rank = ((0.95 * n as f64).ceil() as usize).clamp(1, n);
        Some(Timing {
            cycles: n,
            min_ms: sorted[0],
            avg_ms: sorted.iter().sum::<f64>() / n as f64,
            p95_ms: sorted[rank - 1],
            max_ms: sorted[n - 1],
        })
    }

    pub fn to_json(&self) -> Json {
        json!({"cycles": self.cycles, "min_ms": round1(self.min_ms), "avg_ms": round1(self.avg_ms),
               "p95_ms": round1(self.p95_ms), "max_ms": round1(self.max_ms)})
    }
}

/// What a tag's qualities over the cycles of a run say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagState {
    /// Good in every cycle.
    Good,
    /// Read in every cycle and never good.
    NeverGood,
    /// Good in some cycles and not in others.
    Flapping,
    /// The driver's plan rejected the tag: nothing was sent for it.
    BadConfig,
    /// No cycle ran.
    NotRead,
}

impl TagState {
    pub fn as_str(self) -> &'static str {
        match self {
            TagState::Good => "good",
            TagState::NeverGood => "never_good",
            TagState::Flapping => "flapping",
            TagState::BadConfig => "bad_config",
            TagState::NotRead => "not_read",
        }
    }
}

/// The quality of one tag, cycle after cycle.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tally {
    /// Quality name -> cycles with it.
    pub counts: BTreeMap<String, u32>,
    pub reads: u32,
    pub good: u32,
    /// Times the quality differed from the cycle before.
    pub changes: u32,
    last: Option<String>,
}

impl Tally {
    pub fn record(&mut self, quality: &str) {
        *self.counts.entry(quality.to_string()).or_default() += 1;
        self.reads += 1;
        if quality == "good" {
            self.good += 1;
        }
        if self.last.as_deref().is_some_and(|l| l != quality) {
            self.changes += 1;
        }
        self.last = Some(quality.to_string());
    }

    /// `rejected`: the plan refused the tag before anything was sent.
    pub fn state(&self, rejected: bool) -> TagState {
        if rejected {
            TagState::BadConfig
        } else if self.reads == 0 {
            TagState::NotRead
        } else if self.good == self.reads {
            TagState::Good
        } else if self.good == 0 {
            TagState::NeverGood
        } else {
            TagState::Flapping
        }
    }

    /// The qualities other than good, most frequent first: `bad_comm x3, bad_decode x1`.
    pub fn other_qualities(&self) -> String {
        let mut others: Vec<(&String, &u32)> = self.counts.iter().filter(|(q, _)| q.as_str() != "good").collect();
        others.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        others.iter().map(|(q, n)| format!("{q} x{n}")).collect::<Vec<_>>().join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycle_statistics() {
        assert_eq!(Timing::of(&[]), None);
        let one = Timing::of(&[7.0]).unwrap();
        assert_eq!((one.cycles, one.min_ms, one.avg_ms, one.p95_ms, one.max_ms), (1, 7.0, 7.0, 7.0, 7.0));
        // unsorted input; 20 samples: the 95th percentile is the 19th smallest
        let samples: Vec<f64> = (1..=20).rev().map(f64::from).collect();
        let t = Timing::of(&samples).unwrap();
        assert_eq!((t.cycles, t.min_ms, t.avg_ms, t.p95_ms, t.max_ms), (20, 1.0, 10.5, 19.0, 20.0));
        // fewer than 20 samples: the 95th percentile is the largest
        let t = Timing::of(&[3.0, 1.0, 2.0, 100.0]).unwrap();
        assert_eq!((t.min_ms, t.avg_ms, t.p95_ms, t.max_ms), (1.0, 26.5, 100.0, 100.0));
        // 100 samples: the 95th
        let samples: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(Timing::of(&samples).unwrap().p95_ms, 95.0);
        assert_eq!(
            Timing::of(&[1.04, 1.28]).unwrap().to_json(),
            json!({"cycles": 2, "min_ms": 1.0, "avg_ms": 1.2, "p95_ms": 1.3, "max_ms": 1.3})
        );
        assert_eq!(round1(2.25), 2.3);
        assert_eq!(round1(0.04), 0.0);
    }

    fn tally(qualities: &[&str]) -> Tally {
        let mut t = Tally::default();
        for q in qualities {
            t.record(q);
        }
        t
    }

    #[test]
    fn a_tag_is_good_never_good_or_flapping() {
        let good = tally(&["good", "good", "good"]);
        assert_eq!((good.state(false), good.reads, good.good, good.changes), (TagState::Good, 3, 3, 0));
        assert_eq!(good.other_qualities(), "");
        let never = tally(&["bad_comm", "bad_comm"]);
        assert_eq!((never.state(false), never.good, never.changes), (TagState::NeverGood, 0, 0));
        let mixed_bad = tally(&["bad_comm", "bad_decode", "bad_comm"]);
        assert_eq!((mixed_bad.state(false), mixed_bad.changes), (TagState::NeverGood, 2), "changing, but never good");
        assert_eq!(mixed_bad.other_qualities(), "bad_comm x2, bad_decode x1");
        let flap = tally(&["good", "bad_comm", "good", "good", "bad_decode"]);
        assert_eq!((flap.state(false), flap.reads, flap.good, flap.changes), (TagState::Flapping, 5, 3, 3));
        assert_eq!(flap.other_qualities(), "bad_comm x1, bad_decode x1");
        assert_eq!(flap.counts["good"], 3);
        // one bad cycle at the end or at the start is flapping too
        assert_eq!(tally(&["good", "good", "bad_comm"]).state(false), TagState::Flapping);
        assert_eq!(tally(&["bad_comm", "good"]).state(false), TagState::Flapping);
        assert_eq!(tally(&[]).state(false), TagState::NotRead);
        // a tag the plan rejected is bad_config whatever was recorded for it
        assert_eq!(tally(&["bad_config", "bad_config"]).state(true), TagState::BadConfig);
        assert_eq!(tally(&[]).state(true), TagState::BadConfig);
        assert_eq!(TagState::NeverGood.as_str(), "never_good");
    }
}
