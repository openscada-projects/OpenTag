//! ASDUs of the monitor direction. Header: type id, variable structure qualifier (SQ and the object count), cause of
//! transmission (cause with the T and P/N bits, and the originator address) and the common address. Objects follow,
//! each an information object address (3 octets) and an information element, with an optional time tag. With SQ = 1
//! only the first address is sent and the elements follow in sequence.

use std::fmt;

use crate::time::{Cp24, Cp56};

pub const HEADER_LEN: usize = 6;

/// Causes of transmission (IEC 60870-5-101 7.2.3).
pub mod cot {
    pub const PERIODIC: u8 = 1;
    pub const BACKGROUND: u8 = 2;
    pub const SPONTANEOUS: u8 = 3;
    pub const INITIALISED: u8 = 4;
    pub const REQUEST: u8 = 5;
    pub const ACTIVATION: u8 = 6;
    pub const ACTIVATION_CON: u8 = 7;
    pub const DEACTIVATION: u8 = 8;
    pub const DEACTIVATION_CON: u8 = 9;
    pub const ACTIVATION_TERM: u8 = 10;
    pub const INTERROGATED_BY_STATION: u8 = 20;
    /// Group interrogation causes are 21..=36.
    pub const INTERROGATED_BY_GROUP_16: u8 = 36;
    pub const REQUESTED_BY_COUNTER_INTERROGATION: u8 = 37;
    pub const UNKNOWN_TYPE: u8 = 44;
    pub const UNKNOWN_CAUSE: u8 = 45;
    pub const UNKNOWN_COMMON_ADDRESS: u8 = 46;
    pub const UNKNOWN_OBJECT_ADDRESS: u8 = 47;
}

/// Type ids of the monitor direction this codec reads, and the ids of the ASDUs the client may send.
pub mod type_id {
    pub const M_SP_NA_1: u8 = 1;
    pub const M_SP_TA_1: u8 = 2;
    pub const M_DP_NA_1: u8 = 3;
    pub const M_DP_TA_1: u8 = 4;
    pub const M_ST_NA_1: u8 = 5;
    pub const M_ST_TA_1: u8 = 6;
    pub const M_BO_NA_1: u8 = 7;
    pub const M_BO_TA_1: u8 = 8;
    pub const M_ME_NA_1: u8 = 9;
    pub const M_ME_TA_1: u8 = 10;
    pub const M_ME_NB_1: u8 = 11;
    pub const M_ME_TB_1: u8 = 12;
    pub const M_ME_NC_1: u8 = 13;
    pub const M_ME_TC_1: u8 = 14;
    pub const M_IT_NA_1: u8 = 15;
    pub const M_IT_TA_1: u8 = 16;
    pub const M_ME_ND_1: u8 = 21;
    pub const M_SP_TB_1: u8 = 30;
    pub const M_DP_TB_1: u8 = 31;
    pub const M_ST_TB_1: u8 = 32;
    pub const M_BO_TB_1: u8 = 33;
    pub const M_ME_TD_1: u8 = 34;
    pub const M_ME_TE_1: u8 = 35;
    pub const M_ME_TF_1: u8 = 36;
    pub const M_IT_TB_1: u8 = 37;
    pub const M_EI_NA_1: u8 = 70;
    /// Interrogation command: the client sends it; the station mirrors it as the confirmation and termination.
    pub const C_IC_NA_1: u8 = 100;
    pub const C_CI_NA_1: u8 = 101;
    pub const C_RD_NA_1: u8 = 102;
}

/// What a monitor type measures, whatever its time tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Family {
    SinglePoint,
    DoublePoint,
    StepPosition,
    Bitstring,
    Normalized,
    Scaled,
    Float,
    IntegratedTotals,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeTag {
    None,
    Cp24,
    Cp56,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypeInfo {
    pub id: u8,
    pub name: &'static str,
    pub family: Family,
    pub time: TimeTag,
    /// Octets of one information element (without the address and the time tag).
    pub element_len: usize,
}

const fn t(id: u8, name: &'static str, family: Family, time: TimeTag, element_len: usize) -> TypeInfo {
    TypeInfo { id, name, family, time, element_len }
}

use Family::*;
use TimeTag::{Cp24 as T24, Cp56 as T56, None as T0};

/// Every monitor type the codec reads.
pub const TYPES: [TypeInfo; 25] = [
    t(1, "M_SP_NA_1", SinglePoint, T0, 1),
    t(2, "M_SP_TA_1", SinglePoint, T24, 1),
    t(3, "M_DP_NA_1", DoublePoint, T0, 1),
    t(4, "M_DP_TA_1", DoublePoint, T24, 1),
    t(5, "M_ST_NA_1", StepPosition, T0, 2),
    t(6, "M_ST_TA_1", StepPosition, T24, 2),
    t(7, "M_BO_NA_1", Bitstring, T0, 5),
    t(8, "M_BO_TA_1", Bitstring, T24, 5),
    t(9, "M_ME_NA_1", Normalized, T0, 3),
    t(10, "M_ME_TA_1", Normalized, T24, 3),
    t(11, "M_ME_NB_1", Scaled, T0, 3),
    t(12, "M_ME_TB_1", Scaled, T24, 3),
    t(13, "M_ME_NC_1", Float, T0, 5),
    t(14, "M_ME_TC_1", Float, T24, 5),
    t(15, "M_IT_NA_1", IntegratedTotals, T0, 5),
    t(16, "M_IT_TA_1", IntegratedTotals, T24, 5),
    t(21, "M_ME_ND_1", Normalized, T0, 2),
    t(30, "M_SP_TB_1", SinglePoint, T56, 1),
    t(31, "M_DP_TB_1", DoublePoint, T56, 1),
    t(32, "M_ST_TB_1", StepPosition, T56, 2),
    t(33, "M_BO_TB_1", Bitstring, T56, 5),
    t(34, "M_ME_TD_1", Normalized, T56, 3),
    t(35, "M_ME_TE_1", Scaled, T56, 3),
    t(36, "M_ME_TF_1", Float, T56, 5),
    t(37, "M_IT_TB_1", IntegratedTotals, T56, 5),
];

pub fn type_info(id: u8) -> Option<&'static TypeInfo> {
    TYPES.iter().find(|t| t.id == id)
}

/// Quality descriptor bits (SIQ, DIQ and QDS share the high four; OV is the low bit of a QDS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Quality {
    pub invalid: bool,
    pub not_topical: bool,
    pub substituted: bool,
    pub blocked: bool,
    pub overflow: bool,
}

impl Quality {
    pub const IV: u8 = 0x80;
    pub const NT: u8 = 0x40;
    pub const SB: u8 = 0x20;
    pub const BL: u8 = 0x10;
    pub const OV: u8 = 0x01;

    /// `with_overflow`: the octet is a QDS (measurands, step positions and bitstrings), where bit 0 is OV.
    pub fn from_octet(b: u8, with_overflow: bool) -> Self {
        Self {
            invalid: b & Self::IV != 0,
            not_topical: b & Self::NT != 0,
            substituted: b & Self::SB != 0,
            blocked: b & Self::BL != 0,
            overflow: with_overflow && b & Self::OV != 0,
        }
    }

    /// The quality octet (without any value bits).
    pub fn octet(&self) -> u8 {
        [
            (self.invalid, Self::IV),
            (self.not_topical, Self::NT),
            (self.substituted, Self::SB),
            (self.blocked, Self::BL),
            (self.overflow, Self::OV),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .fold(0, |a, (_, m)| a | m)
    }
}

/// The information element of one object.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Element {
    Single {
        on: bool,
        quality: Quality,
    },
    /// State 0 intermediate, 1 off, 2 on, 3 indeterminate.
    Double {
        state: u8,
        quality: Quality,
    },
    Step {
        value: i8,
        transient: bool,
        quality: Quality,
    },
    Bits {
        value: u32,
        quality: Quality,
    },
    /// `quality` is `None` for M_ME_ND_1, which has none.
    Normalized {
        value: i16,
        quality: Option<Quality>,
    },
    Scaled {
        value: i16,
        quality: Quality,
    },
    Float {
        value: f32,
        quality: Quality,
    },
    /// Binary counter reading: `invalid`, `carry` and `adjusted` are the IV, CY and CA bits.
    Counter {
        value: i32,
        sequence: u8,
        carry: bool,
        adjusted: bool,
        invalid: bool,
    },
}

impl Element {
    pub fn family(&self) -> Family {
        match self {
            Element::Single { .. } => SinglePoint,
            Element::Double { .. } => DoublePoint,
            Element::Step { .. } => StepPosition,
            Element::Bits { .. } => Bitstring,
            Element::Normalized { .. } => Normalized,
            Element::Scaled { .. } => Scaled,
            Element::Float { .. } => Float,
            Element::Counter { .. } => IntegratedTotals,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Time {
    Cp24(Cp24),
    Cp56(Cp56),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Object {
    pub ioa: u32,
    pub element: Element,
    pub time: Option<Time>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub type_id: u8,
    pub sequence: bool,
    pub count: u8,
    pub cause: u8,
    /// P/N bit: a negative confirmation.
    pub negative: bool,
    /// T bit: test.
    pub test: bool,
    pub originator: u8,
    pub common_address: u16,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// Monitor objects.
    Objects(Vec<Object>),
    /// M_EI_NA_1: end of initialisation (the cause of initialisation, and whether it follows a local parameter change).
    EndOfInitialisation { cause: u8, local_change: bool },
    /// C_IC_NA_1 mirrored by the station (confirmation, termination, or a negative answer).
    Interrogation { qoi: u8 },
    /// C_CI_NA_1 mirrored by the station.
    CounterInterrogation { request: u8, freeze: u8 },
    /// A type the codec does not read (a command echo, a parameter, a file, a type of another profile, ...).
    Unsupported,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Asdu {
    pub header: Header,
    pub body: Body,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsduError {
    /// Fewer than 6 octets.
    NoHeader,
    /// The objects are cut short or the count does not fit the octets that follow.
    Truncated { need: usize, have: usize },
    /// A count of 0 objects.
    Empty,
    /// More octets than the declared objects use.
    Trailing(usize),
    /// A time tag whose fields cannot be a time.
    BadTime,
}

impl fmt::Display for AsduError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AsduError::NoHeader => f.write_str("ASDU shorter than its 6-octet header"),
            AsduError::Truncated { need, have } => write!(f, "ASDU objects need {need} octets, {have} present"),
            AsduError::Empty => f.write_str("ASDU with no objects"),
            AsduError::Trailing(n) => write!(f, "{n} octets after the last object"),
            AsduError::BadTime => f.write_str("time tag with a field out of range"),
        }
    }
}

impl std::error::Error for AsduError {}

pub fn parse_header(b: &[u8]) -> Result<Header, AsduError> {
    if b.len() < HEADER_LEN {
        return Err(AsduError::NoHeader);
    }
    Ok(Header {
        type_id: b[0],
        sequence: b[1] & 0x80 != 0,
        count: b[1] & 0x7F,
        cause: b[2] & 0x3F,
        negative: b[2] & 0x40 != 0,
        test: b[2] & 0x80 != 0,
        originator: b[3],
        common_address: u16::from_le_bytes([b[4], b[5]]),
    })
}

fn ioa(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], 0])
}

fn element(info: &TypeInfo, b: &[u8]) -> Element {
    match info.family {
        SinglePoint => Element::Single { on: b[0] & 1 != 0, quality: Quality::from_octet(b[0], false) },
        DoublePoint => Element::Double { state: b[0] & 3, quality: Quality::from_octet(b[0], false) },
        StepPosition => {
            let raw = b[0] & 0x7F;
            // 7-bit two's complement
            let value = if raw & 0x40 != 0 { (raw | 0x80) as i8 } else { raw as i8 };
            Element::Step { value, transient: b[0] & 0x80 != 0, quality: Quality::from_octet(b[1], true) }
        }
        Bitstring => Element::Bits {
            value: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            quality: Quality::from_octet(b[4], true),
        },
        Normalized => Element::Normalized {
            value: i16::from_le_bytes([b[0], b[1]]),
            quality: b.get(2).map(|q| Quality::from_octet(*q, true)),
        },
        Scaled => Element::Scaled { value: i16::from_le_bytes([b[0], b[1]]), quality: Quality::from_octet(b[2], true) },
        Float => Element::Float {
            value: f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            quality: Quality::from_octet(b[4], true),
        },
        IntegratedTotals => Element::Counter {
            value: i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            sequence: b[4] & 0x1F,
            carry: b[4] & 0x20 != 0,
            adjusted: b[4] & 0x40 != 0,
            invalid: b[4] & 0x80 != 0,
        },
    }
}

fn time(tag: TimeTag, b: &[u8]) -> Result<Option<Time>, AsduError> {
    match tag {
        TimeTag::None => Ok(None),
        TimeTag::Cp24 => {
            let t = Cp24::decode(b).ok_or(AsduError::BadTime)?;
            if t.millis >= 60_000 || t.minute >= 60 {
                return Err(AsduError::BadTime);
            }
            Ok(Some(Time::Cp24(t)))
        }
        TimeTag::Cp56 => {
            let t = Cp56::decode(b).ok_or(AsduError::BadTime)?;
            // an invalid time (IV) may carry any field values; only a time that claims to be valid is checked
            if !t.invalid && !t.is_plausible() {
                return Err(AsduError::BadTime);
            }
            Ok(Some(Time::Cp56(t)))
        }
    }
}

fn time_len(tag: TimeTag) -> usize {
    match tag {
        TimeTag::None => 0,
        TimeTag::Cp24 => Cp24::LEN,
        TimeTag::Cp56 => Cp56::LEN,
    }
}

fn objects(header: &Header, info: &TypeInfo, b: &[u8]) -> Result<Vec<Object>, AsduError> {
    let n = usize::from(header.count);
    if n == 0 {
        return Err(AsduError::Empty);
    }
    let one = info.element_len + time_len(info.time);
    let need = if header.sequence { 3 + n * one } else { n * (3 + one) };
    if b.len() < need {
        return Err(AsduError::Truncated { need, have: b.len() });
    }
    if b.len() > need {
        return Err(AsduError::Trailing(b.len() - need));
    }
    let mut out = Vec::with_capacity(n);
    let mut p = 0;
    let mut base = 0;
    for i in 0..n {
        let address = if header.sequence {
            if i == 0 {
                base = ioa(&b[p..]);
                p += 3;
            }
            base + i as u32
        } else {
            let a = ioa(&b[p..]);
            p += 3;
            a
        };
        let element = element(info, &b[p..p + info.element_len]);
        p += info.element_len;
        let t = time(info.time, &b[p..p + time_len(info.time)])?;
        p += time_len(info.time);
        out.push(Object { ioa: address, element, time: t });
    }
    Ok(out)
}

/// Read one ASDU (the octets after the APCI control field).
pub fn parse_asdu(b: &[u8]) -> Result<Asdu, AsduError> {
    let header = parse_header(b)?;
    let rest = &b[HEADER_LEN..];
    let body = if let Some(info) = type_info(header.type_id) {
        Body::Objects(objects(&header, info, rest)?)
    } else {
        match header.type_id {
            type_id::M_EI_NA_1 => {
                // one object, address 3 octets and COI 1 octet
                if header.count == 0 {
                    return Err(AsduError::Empty);
                }
                if rest.len() < 4 {
                    return Err(AsduError::Truncated { need: 4, have: rest.len() });
                }
                Body::EndOfInitialisation { cause: rest[3] & 0x7F, local_change: rest[3] & 0x80 != 0 }
            }
            type_id::C_IC_NA_1 => {
                if rest.len() < 4 {
                    return Err(AsduError::Truncated { need: 4, have: rest.len() });
                }
                Body::Interrogation { qoi: rest[3] }
            }
            type_id::C_CI_NA_1 => {
                if rest.len() < 4 {
                    return Err(AsduError::Truncated { need: 4, have: rest.len() });
                }
                Body::CounterInterrogation { request: rest[3] & 0x3F, freeze: rest[3] >> 6 }
            }
            _ => Body::Unsupported,
        }
    };
    Ok(Asdu { header, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(type_id: u8, sq: bool, n: u8, cause: u8, ca: u16) -> Vec<u8> {
        let ca = ca.to_le_bytes();
        vec![type_id, n | if sq { 0x80 } else { 0 }, cause, 0, ca[0], ca[1]]
    }

    #[test]
    fn single_points_with_and_without_sequence() {
        let mut b = header(1, false, 2, 3, 47);
        b.extend([0xE8, 0x03, 0x00, 0x01, 0xE9, 0x03, 0x00, 0x90]);
        let a = parse_asdu(&b).unwrap();
        assert_eq!(a.header.common_address, 47);
        let Body::Objects(o) = a.body else { panic!() };
        assert_eq!(o[0].ioa, 1000);
        assert_eq!(o[0].element, Element::Single { on: true, quality: Quality::default() });
        assert_eq!(o[1].ioa, 1001);
        assert_eq!(
            o[1].element,
            Element::Single { on: false, quality: Quality { invalid: true, blocked: true, ..Quality::default() } }
        );

        let mut b = header(1, true, 3, 20, 1);
        b.extend([0x0A, 0x00, 0x00, 0x01, 0x00, 0x01]);
        let Body::Objects(o) = parse_asdu(&b).unwrap().body else { panic!() };
        assert_eq!(o.iter().map(|o| o.ioa).collect::<Vec<_>>(), [10, 11, 12]);
    }

    #[test]
    fn measurands_counters_and_steps() {
        let mut b = header(13, false, 1, 3, 1);
        b.extend([1, 0, 0]);
        b.extend(231.5f32.to_le_bytes());
        b.push(0x41); // IV is not set, OV and NT are
        let Body::Objects(o) = parse_asdu(&b).unwrap().body else { panic!() };
        assert_eq!(
            o[0].element,
            Element::Float {
                value: 231.5,
                quality: Quality { overflow: true, not_topical: true, ..Quality::default() }
            }
        );

        let mut b = header(15, false, 1, 37, 1);
        b.extend([5, 0, 0]);
        b.extend((-3i32).to_le_bytes());
        b.push(0x65); // sequence 5, CY, CA
        let Body::Objects(o) = parse_asdu(&b).unwrap().body else { panic!() };
        assert_eq!(
            o[0].element,
            Element::Counter { value: -3, sequence: 5, carry: true, adjusted: true, invalid: false }
        );

        let mut b = header(5, false, 1, 3, 1);
        b.extend([7, 0, 0, 0xC0 | 0x7F, 0x00]); // transient, value -1 (7-bit 0x7F)
        let Body::Objects(o) = parse_asdu(&b).unwrap().body else { panic!() };
        assert_eq!(o[0].element, Element::Step { value: -1, transient: true, quality: Quality::default() });
    }

    #[test]
    fn time_tags() {
        let mut b = header(30, false, 1, 3, 1);
        b.extend([1, 0, 0, 1]);
        let t = Cp56 {
            millis: 1500,
            minute: 3,
            invalid: false,
            hour: 4,
            summer: false,
            day: 5,
            weekday: 2,
            month: 6,
            year: 26,
        };
        b.extend(t.encode());
        let Body::Objects(o) = parse_asdu(&b).unwrap().body else { panic!() };
        assert_eq!(o[0].time, Some(Time::Cp56(t)));

        let mut b = header(2, false, 1, 3, 1);
        b.extend([1, 0, 0, 1]);
        b.extend([0x10, 0x27, 0x05]);
        let Body::Objects(o) = parse_asdu(&b).unwrap().body else { panic!() };
        assert_eq!(o[0].time, Some(Time::Cp24(Cp24 { millis: 10_000, minute: 5, invalid: false })));
    }

    #[test]
    fn end_of_initialisation_and_mirrors() {
        let mut b = header(70, false, 1, 4, 1);
        b.extend([0, 0, 0, 0x81]);
        assert_eq!(parse_asdu(&b).unwrap().body, Body::EndOfInitialisation { cause: 1, local_change: true });
        let mut b = header(100, false, 1, 7, 1);
        b.extend([0, 0, 0, 20]);
        assert_eq!(parse_asdu(&b).unwrap().body, Body::Interrogation { qoi: 20 });
        let mut b = header(101, false, 1, 7, 1);
        b.extend([0, 0, 0, 0x05]);
        assert_eq!(parse_asdu(&b).unwrap().body, Body::CounterInterrogation { request: 5, freeze: 0 });
    }

    #[test]
    fn errors_and_unknown_types() {
        assert_eq!(parse_asdu(&[1, 1, 3]), Err(AsduError::NoHeader));
        let mut b = header(1, false, 2, 3, 1);
        b.extend([1, 0, 0, 1]);
        assert_eq!(parse_asdu(&b), Err(AsduError::Truncated { need: 8, have: 4 }));
        let mut b = header(1, false, 1, 3, 1);
        b.extend([1, 0, 0, 1, 9]);
        assert_eq!(parse_asdu(&b), Err(AsduError::Trailing(1)));
        assert_eq!(parse_asdu(&header(1, false, 0, 3, 1)), Err(AsduError::Empty));
        let mut b = header(30, false, 1, 3, 1);
        b.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]); // day 0, month 0
        assert_eq!(parse_asdu(&b), Err(AsduError::BadTime));
        // a type the codec does not read is reported, whatever it carries
        let mut b = header(45, false, 1, 7, 1);
        b.extend([1, 0, 0, 1]);
        assert_eq!(parse_asdu(&b).unwrap().body, Body::Unsupported);
        assert_eq!(parse_asdu(&header(200, false, 1, 3, 1)).unwrap().body, Body::Unsupported);
    }

    #[test]
    fn negative_test_and_originator_bits() {
        let mut b = header(100, false, 1, 0x47, 9);
        b[2] |= 0x80;
        b[3] = 7;
        b.extend([0, 0, 0, 20]);
        let h = parse_asdu(&b).unwrap().header;
        assert!(h.negative && h.test);
        assert_eq!((h.cause, h.originator), (7, 7));
    }
}
