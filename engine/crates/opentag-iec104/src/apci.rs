//! APCI: the start octet 0x68, a length octet and a four-octet control field. Three formats: I (numbered
//! information transfer, carries an ASDU), S (numbered supervisory: acknowledges) and U (unnumbered control:
//! STARTDT, STOPDT, TESTFR, each as act and con).

use std::fmt;

pub const START: u8 = 0x68;
/// The length octet counts the control field and the ASDU: at most 253.
pub const MAX_LENGTH: usize = 253;
/// Sequence numbers are 15 bits.
pub const SEQ_MOD: u16 = 0x8000;

/// `a + n` modulo 2^15.
pub fn seq_add(a: u16, n: u16) -> u16 {
    ((u32::from(a) + u32::from(n)) % u32::from(SEQ_MOD)) as u16
}

/// Distance from `from` forward to `to` modulo 2^15.
pub fn seq_dist(from: u16, to: u16) -> u16 {
    ((u32::from(to) + u32::from(SEQ_MOD) - u32::from(from)) % u32::from(SEQ_MOD)) as u16
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UFunction {
    StartDtAct,
    StartDtCon,
    StopDtAct,
    StopDtCon,
    TestFrAct,
    TestFrCon,
}

impl UFunction {
    pub fn code(self) -> u8 {
        match self {
            UFunction::StartDtAct => 0x07,
            UFunction::StartDtCon => 0x0B,
            UFunction::StopDtAct => 0x13,
            UFunction::StopDtCon => 0x23,
            UFunction::TestFrAct => 0x43,
            UFunction::TestFrCon => 0x83,
        }
    }

    pub fn from_code(c: u8) -> Option<Self> {
        Some(match c {
            0x07 => UFunction::StartDtAct,
            0x0B => UFunction::StartDtCon,
            0x13 => UFunction::StopDtAct,
            0x23 => UFunction::StopDtCon,
            0x43 => UFunction::TestFrAct,
            0x83 => UFunction::TestFrCon,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Apdu {
    I { send: u16, recv: u16, asdu: Vec<u8> },
    S { recv: u16 },
    U(UFunction),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApciError {
    /// The first octet of a frame is not 0x68: the stream has lost its framing.
    BadStart(u8),
    /// A length below 4 (no control field) or above 253.
    BadLength(u8),
    /// An S frame that is not 4 octets, or a U frame with no or several functions.
    BadControl,
    /// An I frame too short to hold an ASDU header (6 octets) is left to the ASDU layer; this is for the encoder.
    AsduTooLong,
}

impl fmt::Display for ApciError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApciError::BadStart(b) => write!(f, "frame starts with {b:#04x}, not 0x68"),
            ApciError::BadLength(n) => write!(f, "APDU length {n} is outside 4..=253"),
            ApciError::BadControl => f.write_str("control field is not a valid I, S or U format"),
            ApciError::AsduTooLong => f.write_str("ASDU is longer than 249 octets"),
        }
    }
}

impl std::error::Error for ApciError {}

pub fn encode_i(send: u16, recv: u16, asdu: &[u8]) -> Result<Vec<u8>, ApciError> {
    if asdu.len() > MAX_LENGTH - 4 {
        return Err(ApciError::AsduTooLong);
    }
    let mut out = Vec::with_capacity(6 + asdu.len());
    out.extend([START, (4 + asdu.len()) as u8]);
    out.extend(((send & 0x7FFF) << 1).to_le_bytes());
    out.extend(((recv & 0x7FFF) << 1).to_le_bytes());
    out.extend(asdu);
    Ok(out)
}

pub fn encode_s(recv: u16) -> Vec<u8> {
    let r = ((recv & 0x7FFF) << 1).to_le_bytes();
    vec![START, 4, 0x01, 0x00, r[0], r[1]]
}

pub fn encode_u(f: UFunction) -> Vec<u8> {
    vec![START, 4, f.code(), 0, 0, 0]
}

/// One complete frame (as `Decoder` hands them out, start octet and length included) to an [`Apdu`].
pub fn decode(frame: &[u8]) -> Result<Apdu, ApciError> {
    let start = *frame.first().ok_or(ApciError::BadControl)?;
    if start != START {
        return Err(ApciError::BadStart(start));
    }
    let len = *frame.get(1).ok_or(ApciError::BadControl)?;
    if !(4..=MAX_LENGTH as u8).contains(&len) {
        return Err(ApciError::BadLength(len));
    }
    let body = frame.get(2..2 + usize::from(len)).ok_or(ApciError::BadControl)?;
    let c = &body[..4];
    if c[0] & 0x01 == 0 {
        let send = u16::from_le_bytes([c[0], c[1]]) >> 1;
        let recv = u16::from_le_bytes([c[2], c[3]]) >> 1;
        return Ok(Apdu::I { send, recv, asdu: body[4..].to_vec() });
    }
    if c[0] & 0x03 == 0x01 {
        if len != 4 {
            return Err(ApciError::BadControl);
        }
        return Ok(Apdu::S { recv: u16::from_le_bytes([c[2], c[3]]) >> 1 });
    }
    if len != 4 {
        return Err(ApciError::BadControl);
    }
    UFunction::from_code(c[0]).map(Apdu::U).ok_or(ApciError::BadControl)
}

/// Collects bytes as they arrive and hands out complete frames. After an error the stream is not in step with the
/// frames any more; the caller closes the connection (the decoder discards what it holds).
#[derive(Debug, Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Octets held that do not yet make a frame.
    pub fn pending(&self) -> usize {
        self.buf.len()
    }

    /// The next complete frame, `Ok(None)` when more bytes are needed.
    pub fn next_apdu(&mut self) -> Result<Option<Apdu>, ApciError> {
        let Some(&start) = self.buf.first() else { return Ok(None) };
        if start != START {
            self.buf.clear();
            return Err(ApciError::BadStart(start));
        }
        let Some(&len) = self.buf.get(1) else { return Ok(None) };
        if !(4..=MAX_LENGTH as u8).contains(&len) {
            self.buf.clear();
            return Err(ApciError::BadLength(len));
        }
        let total = 2 + usize::from(len);
        if self.buf.len() < total {
            return Ok(None);
        }
        let frame: Vec<u8> = self.buf.drain(..total).collect();
        match decode(&frame) {
            Ok(a) => Ok(Some(a)),
            Err(e) => {
                self.buf.clear();
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u_frames_are_the_standard_octets() {
        assert_eq!(encode_u(UFunction::StartDtAct), [0x68, 0x04, 0x07, 0, 0, 0]);
        assert_eq!(encode_u(UFunction::StartDtCon), [0x68, 0x04, 0x0B, 0, 0, 0]);
        assert_eq!(encode_u(UFunction::StopDtAct), [0x68, 0x04, 0x13, 0, 0, 0]);
        assert_eq!(encode_u(UFunction::TestFrAct), [0x68, 0x04, 0x43, 0, 0, 0]);
        assert_eq!(encode_u(UFunction::TestFrCon), [0x68, 0x04, 0x83, 0, 0, 0]);
    }

    #[test]
    fn s_and_i_frames_round_trip_including_the_wrap() {
        assert_eq!(encode_s(5), [0x68, 4, 1, 0, 10, 0]);
        for (s, r) in [(0, 0), (1, 2), (32767, 32767), (12345, 321)] {
            let f = encode_i(s, r, &[1, 2, 3]).unwrap();
            assert_eq!(decode(&f), Ok(Apdu::I { send: s, recv: r, asdu: vec![1, 2, 3] }));
            assert_eq!(decode(&encode_s(r)), Ok(Apdu::S { recv: r }));
        }
    }

    #[test]
    fn sequence_arithmetic_wraps_at_32768() {
        assert_eq!(seq_add(32767, 1), 0);
        assert_eq!(seq_dist(32766, 2), 4);
        assert_eq!(seq_dist(5, 5), 0);
    }

    #[test]
    fn decoder_waits_for_the_rest_and_splits_frames() {
        let mut d = Decoder::new();
        let mut bytes = encode_u(UFunction::TestFrAct);
        bytes.extend(encode_s(3));
        d.push(&bytes[..3]);
        assert_eq!(d.next_apdu(), Ok(None));
        d.push(&bytes[3..9]);
        assert_eq!(d.next_apdu(), Ok(Some(Apdu::U(UFunction::TestFrAct))));
        assert_eq!(d.next_apdu(), Ok(None));
        d.push(&bytes[9..]);
        assert_eq!(d.next_apdu(), Ok(Some(Apdu::S { recv: 3 })));
        assert_eq!(d.pending(), 0);
    }

    #[test]
    fn framing_errors() {
        let mut d = Decoder::new();
        d.push(&[0x69, 4, 7, 0, 0, 0]);
        assert_eq!(d.next_apdu(), Err(ApciError::BadStart(0x69)));
        d.push(&[0x68, 3, 0, 0, 0]);
        assert_eq!(d.next_apdu(), Err(ApciError::BadLength(3)));
        d.push(&[0x68, 4, 0x0F, 0, 0, 0]); // two U functions at once
        assert_eq!(d.next_apdu(), Err(ApciError::BadControl));
        d.push(&[0x68, 5, 1, 0, 0, 0, 9]); // an S frame with a body
        assert_eq!(d.next_apdu(), Err(ApciError::BadControl));
        assert_eq!(encode_i(0, 0, &[0; 250]), Err(ApciError::AsduTooLong));
    }
}
