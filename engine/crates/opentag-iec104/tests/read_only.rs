//! The read-only guard (ADR-0008, ADR-0017, D-341). The client side of the codec can frame three ASDUs: general
//! interrogation, counter interrogation (FRZ = 0) and the read command. Three layers: what every constructor
//! produces, what the source may name, and that the one place that builds an ASDU for sending is `request.rs`.

use opentag_iec104::request::{CounterGroup, Request, SENDABLE_TYPE_IDS};
use opentag_testkit::guard::{self, file, named_in, Source};

fn sources() -> Vec<Source> {
    guard::sources(env!("CARGO_MANIFEST_DIR"))
}

const GROUPS: [CounterGroup; 5] =
    [CounterGroup::Group1, CounterGroup::Group2, CounterGroup::Group3, CounterGroup::Group4, CounterGroup::General];

#[test]
fn every_request_is_an_interrogation_or_a_read() {
    let mut all = vec![];
    for ca in [0u16, 1, 47, 65535] {
        for originator in [0u8, 255] {
            for qoi in 0..=255u8 {
                all.push(Request::GeneralInterrogation { common_address: ca, originator, qoi });
            }
            for group in GROUPS {
                all.push(Request::CounterInterrogation { common_address: ca, originator, group });
            }
            for ioa in [0u32, 1, 0x00FF_FFFF, 0xFFFF_FFFF] {
                all.push(Request::Read { common_address: ca, originator, ioa });
            }
        }
    }
    for r in all {
        let b = r.asdu();
        assert!(SENDABLE_TYPE_IDS.contains(&b[0]), "{r:?} frames type {}", b[0]);
        assert_eq!(b[1], 1, "one object");
        if b[0] == 101 {
            assert_eq!(b[9] >> 6, 0, "{r:?}: FRZ must be 0 (a freeze or reset changes the counter)");
            assert!((1..=5).contains(&(b[9] & 0x3F)));
        }
        if b[0] == 100 {
            assert!((20..=36).contains(&b[9]), "{r:?}: QOI");
        }
        assert_eq!(&b[4..6], &r.common_address().to_le_bytes());
    }
    assert_eq!(SENDABLE_TYPE_IDS, [100, 101, 102]);
}

/// The names of the command, set point, clock, reset, parameter and file ASDUs, and their type ids as the standard
/// numbers them. Neither may appear in the code of the crate.
const FORBIDDEN_NAMES: [&str; 36] = [
    "C_SC_",
    "C_DC_",
    "C_RC_",
    "C_SE_",
    "C_BO_",
    "C_TS_",
    "C_CS_",
    "C_RP_",
    "C_CD_",
    "C_RT_",
    "P_ME_",
    "P_AC_",
    "F_FR_",
    "F_SR_",
    "F_SC_",
    "F_LS_",
    "F_AF_",
    "F_SG_",
    "F_DR_",
    "F_SC",
    "CLOCK_SYNC",
    "ClockSync",
    "ResetProcess",
    "SetPoint",
    "SetPoint",
    "SingleCommand",
    "DoubleCommand",
    "StepCommand",
    "Bitstring32Command",
    "ParameterLoad",
    "FreezeCounter",
    "FileTransfer",
    "TestCommand",
    "Freeze::",
    "frz: 1",
    "frz: 2",
];

#[test]
fn no_source_names_a_command() {
    let files = sources();
    guard::assert_never_named(&files, &FORBIDDEN_NAMES, "the IEC 104 client is read-only (ADR-0008)");
    // type ids 45..=51, 58..=64, 103..=113 and 120..=127 as a constant or in a `type_id::` path
    for file in &files {
        let compact: String = file.code.chars().filter(|ch| !ch.is_whitespace()).collect();
        for id in (45..=51).chain(58..=64).chain(103..=113).chain(120..=127) {
            assert!(
                !compact.contains(&format!("type_id::{id}")) && !compact.contains(&format!("pubconst_:u8={id};")),
                "{} defines type id {id}",
                file.name
            );
        }
    }
}

#[test]
fn only_request_rs_builds_a_sendable_asdu() {
    let files = sources();
    // the module that could: a command type id would be a `pub const X: u8 = n;` in asdu.rs::type_id
    let constants = file(&files, "asdu.rs").item("pub mod type_id").lines().filter(|l| l.contains(": u8 = "));
    let ids: Vec<u32> =
        constants.filter_map(|l| l.split("= ").nth(1)?.trim_end_matches(';').trim().parse().ok()).collect();
    assert!(ids.len() > 10, "{ids:?}");
    for id in ids {
        let command = (45..=64).contains(&id) || (100..=127).contains(&id);
        assert!(!command || [100, 101, 102].contains(&id), "asdu.rs defines type id {id}");
    }
    // request.rs is the only file that writes ASDU headers for sending
    assert_eq!(named_in(&files, "ACTIVATION,"), ["request.rs"], "another file builds an activation");
}
