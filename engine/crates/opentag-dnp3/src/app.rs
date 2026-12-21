//! The application requests of a read-only master (ADR-0008, ADR-0015).
//!
//! [`Request`] is the only way to make an application fragment in opentag, and it has three variants:
//! READ (`0x01`), CONFIRM (`0x00`) and ENABLE_UNSOLICITED (`0x14`, sent only when the user turns unsolicited
//! reporting on; it changes which reports the outstation sends by itself, never a process value). WRITE (and with
//! it time synchronisation and clearing the restart bit), SELECT, OPERATE, DIRECT_OPERATE, the FREEZE family,
//! restarts, ASSIGN_CLASS and the file services cannot be expressed.

const FIR: u8 = 0x80;
const FIN: u8 = 0x40;
const UNS: u8 = 0x10;
const SEQ: u8 = 0x0F;

pub mod function {
    pub const CONFIRM: u8 = 0x00;
    pub const READ: u8 = 0x01;
    pub const ENABLE_UNSOLICITED: u8 = 0x14;
}

/// Qualifiers of requests: all objects, or a start and stop index of one or two bytes.
const ALL: u8 = 0x06;
const RANGE_8: u8 = 0x00;
const RANGE_16: u8 = 0x01;

/// Class data objects: g60v1 is class 0, v2..v4 are classes 1..3.
const CLASS_GROUP: u8 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadItem {
    /// All data of class 0 (static), 1, 2 or 3 (events). A number above 3 reads as 3.
    Class(u8),
    /// Every point of a group in one variation (variation 0: the outstation's default).
    All { group: u8, variation: u8 },
    /// Points `start..=stop` of a group.
    Range { group: u8, variation: u8, start: u16, stop: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Classes {
    pub c1: bool,
    pub c2: bool,
    pub c3: bool,
}

impl Classes {
    pub fn any(&self) -> bool {
        self.c1 || self.c2 || self.c3
    }

    /// The selected class numbers, in order.
    pub fn numbers(&self) -> Vec<u8> {
        [(1, self.c1), (2, self.c2), (3, self.c3)].into_iter().filter(|c| c.1).map(|c| c.0).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Read(Vec<ReadItem>),
    /// Acknowledge a response that asks for it; `unsolicited` for an unsolicited response.
    Confirm {
        unsolicited: bool,
    },
    EnableUnsolicited(Classes),
}

impl Request {
    /// One application fragment with application sequence `seq` (four bits are used).
    pub fn encode(&self, seq: u8) -> Vec<u8> {
        let control = FIR | FIN | (seq & SEQ);
        match self {
            Request::Read(items) => {
                let mut out = vec![control, function::READ];
                for item in items {
                    push_item(&mut out, *item);
                }
                out
            }
            Request::Confirm { unsolicited } => {
                vec![control | if *unsolicited { UNS } else { 0 }, function::CONFIRM]
            }
            Request::EnableUnsolicited(classes) => {
                let mut out = vec![control, function::ENABLE_UNSOLICITED];
                for n in classes.numbers() {
                    push_item(&mut out, ReadItem::Class(n));
                }
                out
            }
        }
    }
}

fn push_item(out: &mut Vec<u8>, item: ReadItem) {
    match item {
        ReadItem::Class(n) => out.extend_from_slice(&[CLASS_GROUP, n.min(3) + 1, ALL]),
        ReadItem::All { group, variation } => out.extend_from_slice(&[group, variation, ALL]),
        ReadItem::Range { group, variation, start, stop } => match (u8::try_from(start), u8::try_from(stop)) {
            (Ok(a), Ok(b)) => out.extend_from_slice(&[group, variation, RANGE_8, a, b]),
            _ => {
                out.extend_from_slice(&[group, variation, RANGE_16]);
                out.extend_from_slice(&start.to_le_bytes());
                out.extend_from_slice(&stop.to_le_bytes());
            }
        },
    }
}
