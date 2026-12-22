//! One condition's state machine (`docs/spec/alarms.md` sections 3 and 5). Pure: time is a number of milliseconds
//! the caller supplies (a monotonic clock in the engine, any number in a test).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlarmState {
    /// The condition is gone and nothing is waiting.
    #[default]
    Cleared,
    /// Met, not acknowledged.
    Active,
    /// Met and acknowledged.
    Acknowledged,
    /// Gone before anybody acknowledged it.
    UnackedCleared,
}

impl AlarmState {
    pub fn as_str(&self) -> &'static str {
        match self {
            AlarmState::Cleared => "cleared",
            AlarmState::Active => "active",
            AlarmState::Acknowledged => "acknowledged",
            AlarmState::UnackedCleared => "unacked_cleared",
        }
    }

    pub fn parse(s: &str) -> Option<AlarmState> {
        [AlarmState::Cleared, AlarmState::Active, AlarmState::Acknowledged, AlarmState::UnackedCleared]
            .into_iter()
            .find(|x| x.as_str() == s)
    }

    /// The condition is met (as far as opentag knows).
    pub fn raised(&self) -> bool {
        matches!(self, AlarmState::Active | AlarmState::Acknowledged)
    }

    pub fn unacknowledged(&self) -> bool {
        matches!(self, AlarmState::Active | AlarmState::UnackedCleared)
    }
}

/// What one reading says about a condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Raw {
    /// The condition is met.
    Set,
    /// The condition is gone.
    Reset,
    /// Neither (inside the deadband, bad quality, not enough history): keep things as they are.
    Hold,
}

/// A change of a condition, as the history records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Activated,
    Cleared,
    Acknowledged,
    /// The definition or the limit was deleted, or the definition now names another tag.
    Removed,
    Disabled,
}

impl Event {
    pub fn as_str(&self) -> &'static str {
        match self {
            Event::Activated => "activated",
            Event::Cleared => "cleared",
            Event::Acknowledged => "acknowledged",
            Event::Removed => "removed",
            Event::Disabled => "disabled",
        }
    }

    pub fn parse(s: &str) -> Option<Event> {
        [Event::Activated, Event::Cleared, Event::Acknowledged, Event::Removed, Event::Disabled]
            .into_iter()
            .find(|x| x.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Delays {
    pub on_ms: i64,
    pub off_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckError {
    /// The condition is `cleared` or already acknowledged.
    NothingToAcknowledge,
    /// The condition was raised again after the occurrence the caller saw.
    OtherOccurrence { current: u64 },
}

impl std::fmt::Display for AckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AckError::NothingToAcknowledge => write!(f, "there is nothing to acknowledge"),
            AckError::OtherOccurrence { current } => {
                write!(
                    f,
                    "the alarm has been raised again since (occurrence {current}); look at it and acknowledge that one"
                )
            }
        }
    }
}

impl std::error::Error for AckError {}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Condition {
    state: AlarmState,
    occurrence: u64,
    /// Since when the readings have asked for a change that its delay still holds back.
    pending: Option<i64>,
}

impl Condition {
    /// As it was persisted. A pending delay is not persisted: it starts again.
    pub fn restore(state: AlarmState, occurrence: u64) -> Self {
        Self { state, occurrence, pending: None }
    }

    pub fn state(&self) -> AlarmState {
        self.state
    }

    /// How many times the condition has been raised.
    pub fn occurrence(&self) -> u64 {
        self.occurrence
    }

    /// One reading's answer at `now`. A change whose delay is over happens at once.
    pub fn observe(&mut self, raw: Raw, now: i64, delays: Delays) -> Option<Event> {
        let wants_change = matches!((self.state.raised(), raw), (false, Raw::Set) | (true, Raw::Reset));
        if !wants_change {
            self.pending = None;
            return None;
        }
        // a clock that stepped back starts the wait again instead of stretching it
        if self.pending.is_none_or(|since| since > now) {
            self.pending = Some(now);
        }
        self.tick(now, delays)
    }

    /// Time passed without a new reading.
    pub fn tick(&mut self, now: i64, delays: Delays) -> Option<Event> {
        if self.deadline(delays)? > now {
            return None;
        }
        self.pending = None;
        let (next, event) = match self.state {
            AlarmState::Cleared | AlarmState::UnackedCleared => {
                self.occurrence += 1;
                (AlarmState::Active, Event::Activated)
            }
            AlarmState::Active => (AlarmState::UnackedCleared, Event::Cleared),
            AlarmState::Acknowledged => (AlarmState::Cleared, Event::Cleared),
        };
        self.state = next;
        Some(event)
    }

    /// When [`Condition::tick`] has something to do, if no other reading comes first.
    pub fn deadline(&self, delays: Delays) -> Option<i64> {
        let delay = if self.state.raised() { delays.off_ms } else { delays.on_ms };
        self.pending.map(|since| since.saturating_add(delay))
    }

    /// Forget a delay that is running (the definition changed).
    pub fn cancel_pending(&mut self) {
        self.pending = None;
    }

    /// An operator saw it. `occurrence`: the one they saw, when the caller knows it.
    pub fn check_ack(&self, occurrence: Option<u64>) -> Result<(), AckError> {
        if !self.state.unacknowledged() {
            return Err(AckError::NothingToAcknowledge);
        }
        if occurrence.is_some_and(|o| o != self.occurrence) {
            return Err(AckError::OtherOccurrence { current: self.occurrence });
        }
        Ok(())
    }

    pub fn ack(&mut self, occurrence: Option<u64>) -> Result<Event, AckError> {
        self.check_ack(occurrence)?;
        self.state = match self.state {
            AlarmState::Active => AlarmState::Acknowledged,
            _ => AlarmState::Cleared,
        };
        // a running delay is about being raised or not, which an acknowledgement does not change
        Ok(Event::Acknowledged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Delays = Delays { on_ms: 0, off_ms: 0 };

    #[test]
    fn the_table_of_the_spec() {
        let mut c = Condition::default();
        assert_eq!(c.ack(None), Err(AckError::NothingToAcknowledge));
        assert_eq!(c.observe(Raw::Reset, 0, NONE), None);
        assert_eq!(c.observe(Raw::Set, 1, NONE), Some(Event::Activated));
        assert_eq!((c.state(), c.occurrence()), (AlarmState::Active, 1));
        assert_eq!(c.observe(Raw::Set, 2, NONE), None);
        assert_eq!(c.observe(Raw::Hold, 3, NONE), None);
        // active -> goes away -> unacked_cleared -> raised again: a new occurrence
        assert_eq!(c.observe(Raw::Reset, 4, NONE), Some(Event::Cleared));
        assert_eq!(c.state(), AlarmState::UnackedCleared);
        assert_eq!(c.observe(Raw::Set, 5, NONE), Some(Event::Activated));
        assert_eq!((c.state(), c.occurrence()), (AlarmState::Active, 2));
        // an acknowledgement of the first occurrence is refused
        assert_eq!(c.ack(Some(1)), Err(AckError::OtherOccurrence { current: 2 }));
        assert_eq!(c.ack(Some(2)), Ok(Event::Acknowledged));
        assert_eq!(c.state(), AlarmState::Acknowledged);
        assert_eq!(c.ack(None), Err(AckError::NothingToAcknowledge));
        assert_eq!(c.observe(Raw::Reset, 6, NONE), Some(Event::Cleared));
        assert_eq!(c.state(), AlarmState::Cleared);
        // unacked_cleared -> acknowledged -> cleared
        c.observe(Raw::Set, 7, NONE);
        c.observe(Raw::Reset, 8, NONE);
        assert_eq!(c.ack(None), Ok(Event::Acknowledged));
        assert_eq!(c.state(), AlarmState::Cleared);
    }

    #[test]
    fn delays_need_the_answer_to_hold() {
        let d = Delays { on_ms: 100, off_ms: 200 };
        let mut c = Condition::default();
        assert_eq!(c.observe(Raw::Set, 0, d), None);
        assert_eq!(c.deadline(d), Some(100));
        assert_eq!(c.observe(Raw::Hold, 60, d), None, "inside the deadband: the wait starts again");
        assert_eq!(c.deadline(d), None);
        c.observe(Raw::Set, 70, d);
        c.observe(Raw::Set, 150, d);
        assert_eq!(c.tick(169, d), None);
        assert_eq!(c.tick(170, d), Some(Event::Activated));
        assert_eq!(c.observe(Raw::Reset, 200, d), None);
        assert_eq!(c.observe(Raw::Set, 300, d), None, "back before the off delay was over");
        assert_eq!(c.tick(10_000, d), None);
        c.observe(Raw::Reset, 20_000, d);
        assert_eq!(c.observe(Raw::Reset, 20_200, d), Some(Event::Cleared), "a reading past the delay is enough");
    }

    #[test]
    fn a_clock_that_steps_back_starts_the_wait_again() {
        let d = Delays { on_ms: 100, off_ms: 0 };
        let mut c = Condition::default();
        c.observe(Raw::Set, 1_000_000, d);
        c.observe(Raw::Set, 500, d);
        assert_eq!(c.deadline(d), Some(600));
    }

    #[test]
    fn restore_keeps_state_and_occurrence() {
        let mut c = Condition::restore(AlarmState::Acknowledged, 7);
        assert_eq!(c.observe(Raw::Set, 0, NONE), None, "still met after a restart: no new event");
        assert_eq!(c.observe(Raw::Reset, 1, NONE), Some(Event::Cleared));
        assert_eq!(c.occurrence(), 7);
        for s in [AlarmState::Cleared, AlarmState::Active, AlarmState::Acknowledged, AlarmState::UnackedCleared] {
            assert_eq!(AlarmState::parse(s.as_str()), Some(s));
        }
    }
}
