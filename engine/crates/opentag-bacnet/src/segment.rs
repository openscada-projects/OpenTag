//! Reassembly of a segmented ComplexACK (ASHRAE 135 clause 5.4), the receiving side only: opentag never
//! sends a segmented request.
//!
//! The first segment is acknowledged on its own and fixes the window (the smaller of what the device proposes
//! and [`WINDOW`]); after that one SegmentACK follows each full window and the last segment. A segment out of
//! order is answered with one negative SegmentACK naming the last segment received in order.

use crate::apdu::Segment;

/// The window opentag grants.
pub const WINDOW: u8 = 16;
/// The most bytes one reassembled reply may have.
pub const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ack {
    pub negative: bool,
    pub sequence: u8,
    pub window: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Wait for the next segment.
    Wait,
    /// Send this SegmentACK, then wait.
    Send(Ack),
    /// Send this SegmentACK; the reply is complete.
    Done(Ack, Vec<u8>),
}

#[derive(Debug)]
pub struct Reassembly {
    data: Vec<u8>,
    window: u8,
    /// the sequence number expected next (modulo 256)
    next: u8,
    in_window: u8,
    /// a negative SegmentACK went out and nothing new has arrived since
    complained: bool,
    pub segments: usize,
}

impl Reassembly {
    /// Begin with the first segment (sequence number 0).
    pub fn start(segment: Segment, data: &[u8]) -> Result<(Reassembly, Step), String> {
        if segment.sequence != 0 {
            return Err(format!("the first segment received has sequence number {}", segment.sequence));
        }
        let window = segment.window.clamp(1, WINDOW);
        let r = Reassembly { data: data.to_vec(), window, next: 1, in_window: 0, complained: false, segments: 1 };
        let ack = Ack { negative: false, sequence: 0, window };
        let step = if segment.more { Step::Send(ack) } else { Step::Done(ack, r.data.clone()) };
        Ok((r, step))
    }

    /// The SegmentACK that repeats where the transfer stands (after a silence).
    pub fn last_ack(&self) -> Ack {
        Ack { negative: true, sequence: self.next.wrapping_sub(1), window: self.window }
    }

    pub fn push(&mut self, segment: Segment, data: &[u8]) -> Result<Step, String> {
        if segment.sequence != self.next {
            if self.complained {
                return Ok(Step::Wait);
            }
            self.complained = true;
            self.in_window = 0;
            return Ok(Step::Send(self.last_ack()));
        }
        if self.data.len() + data.len() > MAX_BYTES {
            return Err(format!("the segmented reply is longer than {MAX_BYTES} bytes"));
        }
        self.data.extend_from_slice(data);
        self.segments += 1;
        self.complained = false;
        let ack = Ack { negative: false, sequence: self.next, window: self.window };
        self.next = self.next.wrapping_add(1);
        if !segment.more {
            return Ok(Step::Done(ack, std::mem::take(&mut self.data)));
        }
        self.in_window += 1;
        if self.in_window >= self.window {
            self.in_window = 0;
            return Ok(Step::Send(ack));
        }
        Ok(Step::Wait)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(sequence: u8, more: bool) -> Segment {
        Segment { sequence, window: 3, more }
    }

    fn ack(negative: bool, sequence: u8) -> Ack {
        Ack { negative, sequence, window: 3 }
    }

    #[test]
    fn segments_are_acknowledged_by_window() {
        let (mut r, step) = Reassembly::start(seg(0, true), &[0]).unwrap();
        assert_eq!(step, Step::Send(ack(false, 0)));
        assert_eq!(r.push(seg(1, true), &[1]).unwrap(), Step::Wait);
        assert_eq!(r.push(seg(2, true), &[2]).unwrap(), Step::Wait);
        assert_eq!(r.push(seg(3, true), &[3]).unwrap(), Step::Send(ack(false, 3)));
        assert_eq!(r.push(seg(4, false), &[4]).unwrap(), Step::Done(ack(false, 4), vec![0, 1, 2, 3, 4]));
    }

    #[test]
    fn a_lost_or_repeated_segment_is_complained_about_once() {
        let (mut r, _) = Reassembly::start(seg(0, true), &[0]).unwrap();
        assert_eq!(r.push(seg(2, true), &[2]).unwrap(), Step::Send(ack(true, 0)));
        assert_eq!(r.push(seg(3, true), &[3]).unwrap(), Step::Wait);
        assert_eq!(r.push(seg(1, true), &[1]).unwrap(), Step::Wait);
        assert_eq!(r.push(seg(1, true), &[1]).unwrap(), Step::Send(ack(true, 1)), "a repeat");
        assert_eq!(r.push(seg(2, false), &[2]).unwrap(), Step::Done(ack(false, 2), vec![0, 1, 2]));
    }

    #[test]
    fn sequence_numbers_wrap_and_the_size_is_bounded() {
        let (mut r, _) = Reassembly::start(Segment { sequence: 0, window: 200, more: true }, &[0]).unwrap();
        for i in 1..600u32 {
            let step = r.push(seg((i % 256) as u8, true), &[1]).unwrap();
            assert_eq!(matches!(step, Step::Send(a) if !a.negative && a.window == WINDOW), i % 16 == 0, "{i}");
        }
        let big = vec![0u8; MAX_BYTES];
        assert!(r.push(seg((600 % 256) as u8, true), &big).is_err());
        assert!(Reassembly::start(seg(4, true), &[]).is_err());
        let (_, one) = Reassembly::start(seg(0, false), &[9]).unwrap();
        assert!(matches!(one, Step::Done(_, d) if d == [9]));
    }
}
