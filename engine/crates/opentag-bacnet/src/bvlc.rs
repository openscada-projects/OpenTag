//! BACnet Virtual Link Control (ASHRAE 135 Annex J): the four bytes in front of every B/IP datagram.

use std::net::{Ipv4Addr, SocketAddrV4};

use crate::{DecodeError, Result};

pub const TYPE_BIP: u8 = 0x81;

pub mod function {
    pub const RESULT: u8 = 0x00;
    pub const FORWARDED_NPDU: u8 = 0x04;
    pub const REGISTER_FOREIGN_DEVICE: u8 = 0x05;
    pub const DISTRIBUTE_BROADCAST: u8 = 0x09;
    pub const ORIGINAL_UNICAST: u8 = 0x0A;
    pub const ORIGINAL_BROADCAST: u8 = 0x0B;
}

/// BVLC-Result codes.
pub mod result {
    pub const SUCCESS: u16 = 0x0000;
    pub const REGISTER_FOREIGN_DEVICE_NAK: u16 = 0x0030;
    pub const DISTRIBUTE_BROADCAST_NAK: u16 = 0x0060;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bvlc<'a> {
    Result(u16),
    /// An NPDU a BBMD passes on, with the address of the station that sent it.
    Forwarded {
        origin: SocketAddrV4,
        npdu: &'a [u8],
    },
    RegisterForeignDevice {
        ttl: u16,
    },
    DistributeBroadcast(&'a [u8]),
    OriginalUnicast(&'a [u8]),
    OriginalBroadcast(&'a [u8]),
    /// A function the read subset does not use.
    Other(u8),
}

impl<'a> Bvlc<'a> {
    pub fn npdu(&self) -> Option<&'a [u8]> {
        match self {
            Bvlc::Forwarded { npdu, .. }
            | Bvlc::DistributeBroadcast(npdu)
            | Bvlc::OriginalUnicast(npdu)
            | Bvlc::OriginalBroadcast(npdu) => Some(npdu),
            _ => None,
        }
    }
}

pub fn parse(data: &[u8]) -> Result<Bvlc<'_>> {
    let head: [u8; 4] =
        data.get(..4).and_then(|h| h.try_into().ok()).ok_or_else(|| DecodeError::new("shorter than a BVLC header"))?;
    if head[0] != TYPE_BIP {
        return Err(DecodeError::new(format!("BVLC type 0x{:02X} is not BACnet/IP", head[0])));
    }
    let length = usize::from(u16::from_be_bytes([head[2], head[3]]));
    if length < 4 || length > data.len() {
        return Err(DecodeError::new(format!("BVLC length {length} of a datagram of {} bytes", data.len())));
    }
    let body = &data[4..length];
    let two = || -> Result<u16> {
        body.get(..2).map(|b| u16::from_be_bytes([b[0], b[1]])).ok_or_else(|| DecodeError::new("short BVLC body"))
    };
    Ok(match head[1] {
        function::RESULT => Bvlc::Result(two()?),
        function::FORWARDED_NPDU => {
            if body.len() < 6 {
                return Err(DecodeError::new("a Forwarded-NPDU without the originating address"));
            }
            let ip = Ipv4Addr::new(body[0], body[1], body[2], body[3]);
            let port = u16::from_be_bytes([body[4], body[5]]);
            Bvlc::Forwarded { origin: SocketAddrV4::new(ip, port), npdu: &body[6..] }
        }
        function::REGISTER_FOREIGN_DEVICE => Bvlc::RegisterForeignDevice { ttl: two()? },
        function::DISTRIBUTE_BROADCAST => Bvlc::DistributeBroadcast(body),
        function::ORIGINAL_UNICAST => Bvlc::OriginalUnicast(body),
        function::ORIGINAL_BROADCAST => Bvlc::OriginalBroadcast(body),
        other => Bvlc::Other(other),
    })
}

/// A datagram of function `function` around `body`.
pub fn frame(function: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&[TYPE_BIP, function]);
    out.extend_from_slice(&((body.len() + 4) as u16).to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// Register-Foreign-Device with a time-to-live in seconds.
pub fn register_foreign_device(ttl: u16) -> Vec<u8> {
    frame(function::REGISTER_FOREIGN_DEVICE, &ttl.to_be_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_are_checked() {
        assert_eq!(register_foreign_device(60), [0x81, 0x05, 0x00, 0x06, 0x00, 0x3C]);
        assert_eq!(parse(&[0x81, 0x00, 0x00, 0x06, 0x00, 0x30]).unwrap(), Bvlc::Result(0x30));
        let fwd = [0x81, 0x04, 0x00, 0x0C, 192, 0, 2, 7, 0xBA, 0xC0, 0x01, 0x00];
        match parse(&fwd).unwrap() {
            Bvlc::Forwarded { origin, npdu } => {
                assert_eq!(origin.to_string(), "192.0.2.7:47808");
                assert_eq!(npdu, [0x01, 0x00]);
            }
            other => panic!("{other:?}"),
        }
        for bad in [&[][..], &[0x82, 0x0A, 0, 4], &[0x81, 0x0A, 0, 9, 1], &[0x81, 0x0A, 0, 3], &[0x81, 4, 0, 6, 1, 2]] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
