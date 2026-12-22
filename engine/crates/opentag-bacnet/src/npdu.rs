//! The network layer header (ASHRAE 135 clause 6), enough to talk to a device directly or through a router.

use crate::{DecodeError, Result};

const VERSION: u8 = 1;
const NETWORK_MESSAGE: u8 = 0x80;
const HAS_DESTINATION: u8 = 0x20;
const HAS_SOURCE: u8 = 0x08;
const EXPECTING_REPLY: u8 = 0x04;
/// The broadcast network number: every network.
pub const GLOBAL_BROADCAST: u16 = 0xFFFF;

/// A station on a remote network. An empty `mac` as a destination means every station of that network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub network: u16,
    pub mac: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Npdu<'a> {
    pub expecting_reply: bool,
    /// A network layer message (type): there is no APDU then.
    pub network_message: Option<u8>,
    pub destination: Option<Address>,
    pub source: Option<Address>,
    pub apdu: &'a [u8],
}

fn address(data: &[u8], at: &mut usize) -> Result<Address> {
    let head = data.get(*at..*at + 3).ok_or_else(|| DecodeError::new("short NPDU address"))?;
    let network = u16::from_be_bytes([head[0], head[1]]);
    let len = usize::from(head[2]);
    *at += 3;
    let mac = data.get(*at..*at + len).ok_or_else(|| DecodeError::new("short NPDU address"))?.to_vec();
    *at += len;
    Ok(Address { network, mac })
}

pub fn parse(data: &[u8]) -> Result<Npdu<'_>> {
    let &[version, control, ..] = data else { return Err(DecodeError::new("shorter than an NPDU")) };
    if version != VERSION {
        return Err(DecodeError::new(format!("NPDU version {version}")));
    }
    let mut at = 2;
    let destination = (control & HAS_DESTINATION != 0).then(|| address(data, &mut at)).transpose()?;
    let source = (control & HAS_SOURCE != 0).then(|| address(data, &mut at)).transpose()?;
    if destination.is_some() {
        at += 1; // hop count
    }
    let mut network_message = None;
    if control & NETWORK_MESSAGE != 0 {
        let kind = *data.get(at).ok_or_else(|| DecodeError::new("short network message"))?;
        network_message = Some(kind);
        at = data.len();
    }
    let apdu = data.get(at..).ok_or_else(|| DecodeError::new("short NPDU"))?;
    Ok(Npdu { expecting_reply: control & EXPECTING_REPLY != 0, network_message, destination, source, apdu })
}

/// An NPDU around `apdu`.
pub fn encode(destination: Option<&Address>, source: Option<&Address>, expecting_reply: bool, apdu: &[u8]) -> Vec<u8> {
    let mut control = 0;
    if destination.is_some() {
        control |= HAS_DESTINATION;
    }
    if source.is_some() {
        control |= HAS_SOURCE;
    }
    if expecting_reply {
        control |= EXPECTING_REPLY;
    }
    let mut out = vec![VERSION, control];
    for a in [destination, source].into_iter().flatten() {
        out.extend_from_slice(&a.network.to_be_bytes());
        out.push(a.mac.len() as u8);
        out.extend_from_slice(&a.mac);
    }
    if destination.is_some() {
        out.push(255); // hop count
    }
    out.extend_from_slice(apdu);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_routed_and_broadcast_headers() {
        assert_eq!(encode(None, None, true, &[0xAA]), [1, 0x04, 0xAA]);
        let dest = Address { network: 5, mac: vec![0x0B] };
        let bytes = encode(Some(&dest), None, true, &[0xAA]);
        assert_eq!(bytes, [1, 0x24, 0, 5, 1, 0x0B, 255, 0xAA]);
        assert_eq!(parse(&bytes).unwrap().destination, Some(dest));
        let all = Address { network: GLOBAL_BROADCAST, mac: vec![] };
        assert_eq!(encode(Some(&all), None, false, &[]), [1, 0x20, 0xFF, 0xFF, 0, 255]);
        // a reply from behind a router
        let reply = [1, 0x08, 0, 5, 1, 0x0B, 0x30];
        let n = parse(&reply).unwrap();
        assert_eq!(n.source, Some(Address { network: 5, mac: vec![0x0B] }));
        assert_eq!(n.apdu, [0x30]);
        // a network layer message has no APDU
        let net = [1, 0x80, 0x01, 0, 5];
        assert_eq!(parse(&net).unwrap().network_message, Some(1));
        for bad in [&[1][..], &[2, 0], &[1, 0x20, 0, 5, 4, 1], &[1, 0x08, 0]] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
