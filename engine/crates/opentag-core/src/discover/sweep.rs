//! One run over the addresses of a [`Range`]: whom to ask next, when, and who has answered.
//!
//! Whoever has the socket asks [`Sweep::next`] what to do, does it, and tells of each answer. Then these hold:
//!
//! - From one question to the next at least [`PACE`] goes by, also when the caller comes late, and from run to run: a new run is
//!   given the time that [`Sweep::not_before`] of the last one has.
//! - Each address is asked once in each of the [`ROUNDS`], and not again when it has answered.
//! - After the last question of a round the run waits for answers as long as `timeout` says. It is over when all have answered.

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use super::{Range, PACE, ROUNDS};

/// What to do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Send the question to this address, now. It counts as asked; if it could not be sent, say so with [`Sweep::not_sent`].
    Ask(Ipv4Addr),
    /// Take answers until then, and ask for the next step after each of them.
    Wait(Instant),
    /// The run is over.
    Done,
}

#[derive(Debug)]
struct Target {
    address: Ipv4Addr,
    /// The questions that were sent to it.
    questions: u32,
    answered: bool,
}

#[derive(Debug)]
pub struct Sweep {
    /// In the order they are asked in.
    targets: Vec<Target>,
    timeout: Duration,
    /// The rounds that are over.
    rounds: u32,
    /// The first of `targets` whose turn in this round is still to come.
    turn: usize,
    not_before: Instant,
    /// How long to wait for the answers of this round.
    wait_until: Instant,
}

impl Sweep {
    /// `timeout` is one of [`TIMEOUT_MS`](super::TIMEOUT_MS). `not_before` is when the first question may be sent.
    pub fn new(range: &Range, timeout: Duration, not_before: Instant) -> Self {
        let target = |address: &Ipv4Addr| Target { address: *address, questions: 0, answered: false };
        Self {
            targets: range.addresses().iter().map(target).collect(),
            timeout,
            rounds: 0,
            turn: 0,
            not_before,
            wait_until: not_before,
        }
    }

    /// The longest time a run over `range` takes, from its first question on.
    pub fn longest(range: &Range, timeout: Duration) -> Duration {
        (PACE * range.addresses().len() as u32 + timeout) * ROUNDS
    }

    /// What to do at the time `now`.
    pub fn next(&mut self, now: Instant) -> Step {
        if self.targets.iter().all(|t| t.answered) {
            return Step::Done;
        }
        while self.rounds < ROUNDS {
            let waiting = self.targets[self.turn..].iter().position(|t| !t.answered);
            if let Some(ahead) = waiting {
                if now < self.not_before {
                    return Step::Wait(self.not_before);
                }
                let target = &mut self.targets[self.turn + ahead];
                target.questions += 1;
                self.turn += ahead + 1;
                self.not_before = now + PACE;
                self.wait_until = now + self.timeout;
                return Step::Ask(target.address);
            }
            if now < self.wait_until {
                return Step::Wait(self.wait_until);
            }
            self.rounds += 1;
            self.turn = 0;
        }
        Step::Done
    }

    /// The question to `to` could not be sent: it does not count. The address has its turn in the next round as any other.
    pub fn not_sent(&mut self, to: Ipv4Addr) {
        if let Some(target) = self.target(to) {
            target.questions = target.questions.saturating_sub(1);
        }
    }

    /// An answer came from `from`, a datagram that [`Search::read`](super::Search::read) could read. False for an address that was
    /// not asked or has answered already: that answer does not count.
    pub fn answered(&mut self, from: Ipv4Addr) -> bool {
        match self.target(from) {
            Some(target) if target.questions > 0 && !target.answered => {
                target.answered = true;
                true
            }
            _ => false,
        }
    }

    /// How many addresses were asked, each counted once.
    pub fn asked(&self) -> usize {
        self.targets.iter().filter(|t| t.questions > 0).count()
    }

    /// When the next question may be sent, of this run or, when it has ended or was given up, of the next one.
    pub fn not_before(&self) -> Instant {
        self.not_before
    }

    fn target(&mut self, address: Ipv4Addr) -> Option<&mut Target> {
        self.targets.iter_mut().find(|t| t.address == address)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DEFAULT_TIMEOUT_MS, TIMEOUT_MS};
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn range(text: &str) -> Range {
        Range::parse(text).unwrap()
    }

    fn last_number(address: Ipv4Addr) -> u32 {
        u32::from(address.octets()[3])
    }

    /// What became of a run.
    struct Run {
        questions: Vec<(Instant, Ipv4Addr)>,
        found: Vec<Ipv4Addr>,
        end: Instant,
    }

    impl Run {
        fn times_asked(&self, address: Ipv4Addr) -> usize {
            self.questions.iter().filter(|(_, to)| *to == address).count()
        }
    }

    /// Runs `sweep` on a clock of its own, which starts at `now`. `answer` says how long an address takes to answer, `late` how
    /// long after the time it wanted the caller comes back.
    fn run(
        sweep: &mut Sweep,
        mut now: Instant,
        late: impl Fn(usize) -> Duration,
        answer: impl Fn(Ipv4Addr) -> Option<Duration>,
    ) -> Run {
        let (mut questions, mut found) = (Vec::new(), Vec::new());
        let mut on_the_way: Vec<(Instant, Ipv4Addr)> = Vec::new();
        for step in 0..10_000 {
            match sweep.next(now) {
                Step::Ask(to) => {
                    questions.push((now, to));
                    on_the_way.extend(answer(to).map(|after| (now + after, to)));
                }
                Step::Wait(until) => {
                    assert!(until > now, "a wait for a time that is over");
                    let first = on_the_way.iter().copied().filter(|(at, _)| *at <= until).min();
                    if let Some((at, from)) = first {
                        on_the_way.retain(|a| *a != (at, from));
                        now = now.max(at);
                        if sweep.answered(from) {
                            found.push(from);
                        }
                    } else {
                        now = until + late(step);
                    }
                }
                Step::Done => {
                    assert_eq!(sweep.next(now + PACE), Step::Done, "the end is an end");
                    return Run { questions, found, end: now };
                }
            }
        }
        panic!("the run does not end");
    }

    fn silent(_: Ipv4Addr) -> Option<Duration> {
        None
    }

    fn in_time(_: usize) -> Duration {
        Duration::ZERO
    }

    fn closest(questions: &[(Instant, Ipv4Addr)]) -> Duration {
        questions.windows(2).map(|two| two[1].0 - two[0].0).min().unwrap()
    }

    #[test]
    fn an_address_that_does_not_answer_is_asked_once_in_each_round() {
        let (range, start) = (range("192.0.2.0/28"), Instant::now());
        let run = run(&mut Sweep::new(&range, 500 * MS, start), start, in_time, silent);
        let order: Vec<Ipv4Addr> = run.questions.iter().map(|(_, to)| *to).collect();
        assert_eq!(order, [range.addresses(), range.addresses()].concat());
        // the second round starts when the answers to the last question of the first had their time
        assert_eq!(run.questions[14].0 - run.questions[13].0, 500 * MS);
        assert_eq!(run.end - run.questions[27].0, 500 * MS);
    }

    #[test]
    fn two_questions_are_never_closer_than_the_pace_however_late_the_caller_is() {
        let start = Instant::now();
        for late in [0, 1, 299, 300, 301, 2000] {
            let mut sweep = Sweep::new(&range("192.168.1.0/24"), 500 * MS, start);
            let late = |step: usize| if step % 5 == 0 { late * MS } else { Duration::ZERO };
            let run = run(&mut sweep, start, late, |to| (last_number(to) % 3 == 0).then_some(7 * MS));
            assert!(closest(&run.questions) >= Duration::from_millis(300), "{:?}", closest(&run.questions));
        }
    }

    #[test]
    fn many_short_runs_are_no_faster_than_a_long_one() {
        let start = Instant::now();
        let (mut now, mut not_before, mut questions) = (start, start, Vec::new());
        for n in 0..20 {
            let mut sweep = Sweep::new(&range("192.168.1.12"), 500 * MS, not_before);
            if n % 2 == 0 {
                // it answers at once, so the run is over long before the next question may be sent
                let run = run(&mut sweep, now, in_time, |_| Some(MS));
                questions.extend(run.questions);
                now = run.end;
            } else {
                // cancelled right after its first question
                if let Step::Wait(until) = sweep.next(now) {
                    now = until;
                }
                assert!(matches!(sweep.next(now), Step::Ask(_)));
                questions.push((now, Ipv4Addr::LOCALHOST));
            }
            not_before = sweep.not_before();
        }
        assert_eq!(questions.len(), 20);
        assert_eq!(closest(&questions), PACE);
        // a run that ends before it asks anybody hands on what it was given
        assert_eq!(Sweep::new(&range("192.168.1.12"), 500 * MS, not_before).not_before(), not_before);
    }

    #[test]
    fn who_has_answered_is_not_asked_again() {
        let start = Instant::now();
        let mut sweep = Sweep::new(&range("192.168.1.0/24"), 2500 * MS, start);
        // some answer at once, some after a second, some so late that the second round has begun for the last of them, some never
        let run = run(&mut sweep, start, in_time, |to| match last_number(to) % 4 {
            0 => Some(MS),
            1 => Some(1000 * MS),
            2 => Some(10_000 * MS),
            _ => None,
        });
        for address in range("192.168.1.0/24").addresses() {
            let answers = last_number(*address) % 4 != 3;
            assert_eq!(run.times_asked(*address), if answers { 1 } else { 2 }, "{address}");
            assert_eq!(run.found.iter().filter(|f| *f == address).count(), usize::from(answers), "{address}");
        }
        assert_eq!(sweep.asked(), 254);
    }

    #[test]
    fn a_run_is_over_when_all_have_answered() {
        let start = Instant::now();
        let mut sweep = Sweep::new(&range("192.0.2.0/28"), 5000 * MS, start);
        let run = run(&mut sweep, start, in_time, |_| Some(20 * MS));
        assert_eq!((run.questions.len(), run.found.len()), (14, 14));
        assert_eq!(run.end - start, 13 * PACE + 20 * MS);
    }

    #[test]
    fn an_answer_to_the_second_question_counts() {
        let start = Instant::now();
        let mut sweep = Sweep::new(&range("192.168.1.10-13"), 500 * MS, start);
        for _ in 0..4 {
            let Step::Ask(_) = sweep.next(sweep.not_before()) else { panic!("the first round") };
        }
        let second = sweep.not_before() + 500 * MS;
        assert_eq!(sweep.next(second), Step::Ask(Ipv4Addr::new(192, 168, 1, 10)));
        assert!(sweep.answered(Ipv4Addr::new(192, 168, 1, 10)));
        // one that is late from the first round is not asked a second time
        assert!(sweep.answered(Ipv4Addr::new(192, 168, 1, 11)));
        assert_eq!(sweep.next(second + PACE), Step::Ask(Ipv4Addr::new(192, 168, 1, 12)));
    }

    #[test]
    fn a_run_ends_within_the_time_that_was_said() {
        let start = Instant::now();
        // the times that people are told, so with the limits themselves
        let (shortest, usual, most) = (*TIMEOUT_MS.start(), DEFAULT_TIMEOUT_MS, *TIMEOUT_MS.end());
        for (text, timeout, longest) in [
            ("192.168.1.12", shortest, 1_600),
            ("192.0.2.0/28", usual, 13_400),
            ("192.168.1.0/24", usual, 157_400),
            ("10.0.0.0/8", most, 163_600),
        ] {
            let (range, timeout) = (range(text), Duration::from_millis(timeout));
            assert_eq!(Sweep::longest(&range, timeout), longest * MS, "{text}");
            for answer in [silent, |to: Ipv4Addr| (last_number(to) % 2 == 0).then_some(400 * MS)] {
                let run = run(&mut Sweep::new(&range, timeout, start), start, in_time, answer);
                assert!(run.end - start <= longest * MS, "{text}: {:?}", run.end - start);
            }
        }
    }

    #[test]
    fn only_the_first_answer_of_an_address_that_was_asked_counts() {
        let start = Instant::now();
        let mut sweep = Sweep::new(&range("192.168.1.10-12"), 500 * MS, start);
        let [first, second] = [Ipv4Addr::new(192, 168, 1, 10), Ipv4Addr::new(192, 168, 1, 11)];
        assert!(!sweep.answered(first), "before the question");
        assert_eq!(sweep.next(start), Step::Ask(first));
        assert!(!sweep.answered(second), "its turn has not come");
        assert!(!sweep.answered(Ipv4Addr::new(192, 168, 1, 99)), "outside of the range");
        assert!(sweep.answered(first));
        assert!(!sweep.answered(first), "a second time");
        assert_eq!(sweep.asked(), 1);
    }

    #[test]
    fn a_question_that_could_not_be_sent_does_not_count() {
        let start = Instant::now();
        let mut sweep = Sweep::new(&range("192.168.1.12"), 500 * MS, start);
        let address = Ipv4Addr::new(192, 168, 1, 12);
        assert_eq!(sweep.next(start), Step::Ask(address));
        sweep.not_sent(address);
        assert_eq!(sweep.asked(), 0);
        assert!(!sweep.answered(address));
        assert_eq!(sweep.not_before(), start + PACE, "the system may have looked for the address all the same");
        // the second round tries it again; when only that fails, the address was asked
        assert_eq!(sweep.next(start + 500 * MS), Step::Ask(address));
        assert_eq!(sweep.asked(), 1);
        assert!(sweep.answered(address));
        assert_eq!(sweep.next(start + 501 * MS), Step::Done);

        let mut sweep = Sweep::new(&range("192.168.1.12"), 500 * MS, start);
        assert_eq!(sweep.next(start), Step::Ask(address));
        assert_eq!(sweep.next(start + 500 * MS), Step::Ask(address));
        sweep.not_sent(address);
        assert_eq!(sweep.asked(), 1);
        assert_eq!(sweep.next(start + 1000 * MS), Step::Done);
    }
}
