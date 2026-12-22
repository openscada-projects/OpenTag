//! What the controlling station may send. [`Request`] is closed on purpose: general interrogation, counter
//! interrogation with FRZ = 0 and the read command. There is no way to build any other ASDU, so no command, set
//! point, clock synchronisation, process reset, parameter or file transfer can leave this client (ADR-0008, ADR-0017).
//! `tests/read_only.rs` checks the type ids that come out of every constructor and that no source names the others.

use crate::asdu::{cot, type_id};

/// The type ids a [`Request`] can produce.
pub const SENDABLE_TYPE_IDS: [u8; 3] = [type_id::C_IC_NA_1, type_id::C_CI_NA_1, type_id::C_RD_NA_1];

/// The counter groups a counter interrogation may name (request code 1..=5 of QCC). The freeze field is not
/// a choice: it is always 0, "no freeze or reset", which only reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CounterGroup {
    Group1,
    Group2,
    Group3,
    Group4,
    General,
}

impl CounterGroup {
    fn rqt(self) -> u8 {
        match self {
            CounterGroup::Group1 => 1,
            CounterGroup::Group2 => 2,
            CounterGroup::Group3 => 3,
            CounterGroup::Group4 => 4,
            CounterGroup::General => 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// C_IC_NA_1 with QOI 20 (station) or 21..=36 (group 1..16).
    GeneralInterrogation { common_address: u16, originator: u8, qoi: u8 },
    /// C_CI_NA_1, FRZ = 0.
    CounterInterrogation { common_address: u16, originator: u8, group: CounterGroup },
    /// C_RD_NA_1: ask for one object.
    Read { common_address: u16, originator: u8, ioa: u32 },
}

/// QOI of an interrogation of the whole station.
pub const QOI_STATION: u8 = 20;

impl Request {
    pub fn station_interrogation(common_address: u16, originator: u8) -> Self {
        Request::GeneralInterrogation { common_address, originator, qoi: QOI_STATION }
    }

    pub fn counter_interrogation(common_address: u16, originator: u8) -> Self {
        Request::CounterInterrogation { common_address, originator, group: CounterGroup::General }
    }

    pub fn common_address(&self) -> u16 {
        match self {
            Request::GeneralInterrogation { common_address, .. }
            | Request::CounterInterrogation { common_address, .. }
            | Request::Read { common_address, .. } => *common_address,
        }
    }

    /// The ASDU: activation (cause 6) for the interrogations, request (cause 5) for the read command.
    /// A QOI outside 20..=36 is sent as 20: the station is asked for everything it has.
    pub fn asdu(&self) -> Vec<u8> {
        let (id, cause, originator, ca, object): (u8, u8, u8, u16, [u8; 4]) = match *self {
            Request::GeneralInterrogation { common_address, originator, qoi } => {
                let qoi = if (20..=36).contains(&qoi) { qoi } else { 20 };
                (type_id::C_IC_NA_1, cot::ACTIVATION, originator, common_address, [0, 0, 0, qoi])
            }
            // QCC: request in bits 0..=5, freeze in bits 6..=7, here always 0
            Request::CounterInterrogation { common_address, originator, group } => {
                (type_id::C_CI_NA_1, cot::ACTIVATION, originator, common_address, [0, 0, 0, group.rqt()])
            }
            Request::Read { common_address, originator, ioa } => {
                let a = ioa.to_le_bytes();
                // the object of a read command is its address alone, 3 octets
                (type_id::C_RD_NA_1, cot::REQUEST, originator, common_address, [a[0], a[1], a[2], 0])
            }
        };
        let ca = ca.to_le_bytes();
        let mut out = vec![id, 1, cause, originator, ca[0], ca[1]];
        out.extend(&object[..if id == type_id::C_RD_NA_1 { 3 } else { 4 }]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_general_interrogation_bytes() {
        assert_eq!(Request::station_interrogation(47, 0).asdu(), [100, 1, 6, 0, 47, 0, 0, 0, 0, 20]);
    }

    #[test]
    fn the_counter_interrogation_never_freezes() {
        let b = Request::counter_interrogation(1, 3).asdu();
        assert_eq!(b, [101, 1, 6, 3, 1, 0, 0, 0, 0, 5]);
        assert_eq!(b[9] >> 6, 0, "FRZ is 0");
    }

    #[test]
    fn the_read_command_has_the_address_only() {
        assert_eq!(
            Request::Read { common_address: 2, originator: 0, ioa: 0x010203 }.asdu(),
            [102, 1, 5, 0, 2, 0, 3, 2, 1]
        );
    }

    #[test]
    fn a_bad_qoi_asks_for_the_station() {
        let b = Request::GeneralInterrogation { common_address: 1, originator: 0, qoi: 3 }.asdu();
        assert_eq!(b[9], 20);
    }
}
