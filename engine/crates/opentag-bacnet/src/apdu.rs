//! APDU headers (ASHRAE 135 clause 20.1). Parsing covers every PDU type; the only encoders here are the ones
//! a read-only client needs (Who-Is travels unconfirmed, and a segmented reply is acknowledged). Confirmed
//! requests are built by [`crate::service::Request`], which has no write service.

use crate::{DecodeError, Result};

pub mod pdu {
    pub const CONFIRMED_REQUEST: u8 = 0;
    pub const UNCONFIRMED_REQUEST: u8 = 1;
    pub const SIMPLE_ACK: u8 = 2;
    pub const COMPLEX_ACK: u8 = 3;
    pub const SEGMENT_ACK: u8 = 4;
    pub const ERROR: u8 = 5;
    pub const REJECT: u8 = 6;
    pub const ABORT: u8 = 7;
}

const SEGMENTED: u8 = 0x08;
const MORE_FOLLOWS: u8 = 0x04;
/// Confirmed request: segmented responses are accepted. SegmentACK: negative. Abort: sent by the server.
const FLAG_2: u8 = 0x02;
const SERVER: u8 = 0x01;

/// Max-APDU-length-accepted codes 0..5.
pub const APDU_SIZES: [u16; 6] = [50, 128, 206, 480, 1024, 1476];

/// The code of the largest standard size not above `size` (50 at least).
pub fn apdu_size_code(size: u16) -> u8 {
    APDU_SIZES.iter().rposition(|s| *s <= size).unwrap_or(0) as u8
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub sequence: u8,
    /// proposed window size
    pub window: u8,
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Apdu<'a> {
    ConfirmedRequest {
        segment: Option<Segment>,
        accepts_segments: bool,
        /// max-segments (high nibble) and max-APDU code (low nibble)
        limits: u8,
        invoke: u8,
        service: u8,
        data: &'a [u8],
    },
    Unconfirmed {
        service: u8,
        data: &'a [u8],
    },
    SimpleAck {
        invoke: u8,
        service: u8,
    },
    ComplexAck {
        invoke: u8,
        segment: Option<Segment>,
        service: u8,
        data: &'a [u8],
    },
    SegmentAck {
        negative: bool,
        server: bool,
        invoke: u8,
        sequence: u8,
        window: u8,
    },
    Error {
        invoke: u8,
        service: u8,
        class: u32,
        code: u32,
    },
    Reject {
        invoke: u8,
        reason: u8,
    },
    Abort {
        server: bool,
        invoke: u8,
        reason: u8,
    },
}

impl Apdu<'_> {
    /// The invoke id of a reply to a confirmed request.
    pub fn reply_invoke(&self) -> Option<u8> {
        match self {
            Apdu::SimpleAck { invoke, .. }
            | Apdu::ComplexAck { invoke, .. }
            | Apdu::Error { invoke, .. }
            | Apdu::Reject { invoke, .. }
            | Apdu::Abort { invoke, server: true, .. } => Some(*invoke),
            _ => None,
        }
    }
}

pub fn parse(data: &[u8]) -> Result<Apdu<'_>> {
    let byte = |i: usize| data.get(i).copied().ok_or_else(|| DecodeError::new("truncated APDU header"));
    let from = |i: usize| data.get(i..).ok_or_else(|| DecodeError::new("truncated APDU"));
    let first = byte(0)?;
    Ok(match first >> 4 {
        pdu::CONFIRMED_REQUEST => {
            let segmented = first & SEGMENTED != 0;
            let (segment, at) = if segmented {
                (Some(Segment { sequence: byte(3)?, window: byte(4)?, more: first & MORE_FOLLOWS != 0 }), 5)
            } else {
                (None, 3)
            };
            Apdu::ConfirmedRequest {
                segment,
                accepts_segments: first & FLAG_2 != 0,
                limits: byte(1)?,
                invoke: byte(2)?,
                service: byte(at)?,
                data: from(at + 1)?,
            }
        }
        pdu::UNCONFIRMED_REQUEST => Apdu::Unconfirmed { service: byte(1)?, data: from(2)? },
        pdu::SIMPLE_ACK => Apdu::SimpleAck { invoke: byte(1)?, service: byte(2)? },
        pdu::COMPLEX_ACK => {
            let segmented = first & SEGMENTED != 0;
            let (segment, at) = if segmented {
                (Some(Segment { sequence: byte(2)?, window: byte(3)?, more: first & MORE_FOLLOWS != 0 }), 4)
            } else {
                (None, 2)
            };
            Apdu::ComplexAck { invoke: byte(1)?, segment, service: byte(at)?, data: from(at + 1)? }
        }
        pdu::SEGMENT_ACK => Apdu::SegmentAck {
            negative: first & FLAG_2 != 0,
            server: first & SERVER != 0,
            invoke: byte(1)?,
            sequence: byte(2)?,
            window: byte(3)?,
        },
        pdu::ERROR => {
            let (invoke, service) = (byte(1)?, byte(2)?);
            let mut r = crate::tag::Reader::new(from(3)?);
            // some services wrap the error in the context tag 0
            let wrapped = r.at_opening(0);
            if wrapped {
                r.opening(0)?;
            }
            let class = r.app_enumerated()?;
            let code = r.app_enumerated()?;
            Apdu::Error { invoke, service, class, code }
        }
        pdu::REJECT => Apdu::Reject { invoke: byte(1)?, reason: byte(2)? },
        pdu::ABORT => Apdu::Abort { server: first & SERVER != 0, invoke: byte(1)?, reason: byte(2)? },
        other => return Err(DecodeError::new(format!("unknown PDU type {other}"))),
    })
}

/// An unconfirmed request.
pub fn unconfirmed(service: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![pdu::UNCONFIRMED_REQUEST << 4, service];
    out.extend_from_slice(data);
    out
}

/// The SimpleACK of a confirmed request (the client sends it for a ConfirmedCOVNotification, D-494).
pub fn simple_ack(invoke: u8, service: u8) -> Vec<u8> {
    vec![pdu::SIMPLE_ACK << 4, invoke, service]
}

/// The client's SegmentACK of a segmented reply.
pub fn segment_ack(negative: bool, invoke: u8, sequence: u8, window: u8) -> Vec<u8> {
    let flags = if negative { FLAG_2 } else { 0 };
    vec![(pdu::SEGMENT_ACK << 4) | flags, invoke, sequence, window]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_codes() {
        for (size, code) in [(10, 0), (50, 0), (127, 0), (128, 1), (480, 3), (1475, 4), (1476, 5), (60_000, 5)] {
            assert_eq!(apdu_size_code(size), code, "{size}");
        }
    }

    #[test]
    fn replies_parse() {
        assert_eq!(parse(&[0x20, 7, 5]).unwrap(), Apdu::SimpleAck { invoke: 7, service: 5 });
        assert_eq!(
            parse(&[0x3C, 7, 2, 4, 14, 0xAA]).unwrap(),
            Apdu::ComplexAck {
                invoke: 7,
                segment: Some(Segment { sequence: 2, window: 4, more: true }),
                service: 14,
                data: &[0xAA]
            }
        );
        let error = parse(&[0x50, 1, 12, 0x91, 1, 0x91, 31]).unwrap();
        assert_eq!(error, Apdu::Error { invoke: 1, service: 12, class: 1, code: 31 });
        let wrapped = parse(&[0x50, 1, 15, 0x0E, 0x91, 2, 0x91, 40, 0x0F]).unwrap();
        assert_eq!(wrapped, Apdu::Error { invoke: 1, service: 15, class: 2, code: 40 });
        assert_eq!(parse(&[0x60, 3, 9]).unwrap(), Apdu::Reject { invoke: 3, reason: 9 });
        assert_eq!(parse(&[0x71, 3, 4]).unwrap(), Apdu::Abort { server: true, invoke: 3, reason: 4 });
        assert_eq!(segment_ack(false, 3, 1, 4), [0x40, 3, 1, 4]);
        assert_eq!(segment_ack(true, 3, 1, 4), [0x42, 3, 1, 4]);
        for bad in [&[][..], &[0x30], &[0x3C, 1, 2], &[0x90, 0], &[0x50, 1, 12, 0x91]] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
