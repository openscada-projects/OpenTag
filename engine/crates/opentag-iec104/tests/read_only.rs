//! The read-only guard (ADR-0008, ADR-0017, D-341). The client side of the codec can frame three ASDUs: general
//! interrogation, counter interrogation (FRZ = 0) and the read command. Three layers: what every constructor
//! produces, what the source may name, and that the one place that builds an ASDU for sending is `request.rs`.

use std::path::Path;

use opentag_iec104::request::{CounterGroup, Request, SENDABLE_TYPE_IDS};

fn sources() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).expect("src") {
        let path = entry.expect("entry").path();
        if path.extension().is_some_and(|e| e == "rs") {
            out.push((
                path.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read_to_string(&path).unwrap(),
            ));
        }
    }
    assert!(out.len() >= 5);
    out
}

/// Code only: comments and string contents blanked, test modules dropped.
fn code(src: &str) -> String {
    let src = src.split("#[cfg(test)]").next().unwrap_or(src);
    let mut out = String::new();
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'/') => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '"' => {
                out.push('"');
                while let Some(n) = chars.next() {
                    match n {
                        '\\' => {
                            chars.next();
                        }
                        '"' => break,
                        _ => {}
                    }
                }
                out.push('"');
            }
            c => out.push(c),
        }
    }
    out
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
    for (name, src) in sources() {
        let c = code(&src);
        for forbidden in FORBIDDEN_NAMES {
            assert!(!c.contains(forbidden), "{name} names `{forbidden}`: the IEC 104 client is read-only");
        }
        // type ids 45..=51, 58..=64, 103..=113 and 120..=127 as a constant or in a `type_id::` path
        let compact: String = c.chars().filter(|ch| !ch.is_whitespace()).collect();
        for id in (45..=51).chain(58..=64).chain(103..=113).chain(120..=127) {
            assert!(
                !compact.contains(&format!("type_id::{id}")) && !compact.contains(&format!("pubconst_:u8={id};")),
                "{name} defines type id {id}"
            );
        }
    }
}

#[test]
fn only_request_rs_builds_a_sendable_asdu() {
    // the modules that could: a constant of a command type id would be a `pub const X: u8 = n;` in asdu.rs::type_id
    let (_, asdu) = sources().into_iter().find(|(n, _)| n == "asdu.rs").unwrap();
    let text = code(&asdu);
    let text = text.split("pub mod type_id").nth(1).expect("type_id module").to_string();
    let ids: Vec<u32> = text
        .lines()
        .filter(|l| l.trim_start().starts_with("pub const ") && l.contains(": u8 = "))
        .filter_map(|l| l.split("= ").nth(1)?.trim_end_matches(';').trim().parse().ok())
        .collect();
    let allowed_commands = [100u32, 101, 102];
    for id in ids {
        let command = (45..=64).contains(&id) || (100..=127).contains(&id);
        assert!(!command || allowed_commands.contains(&id) || id == 70, "asdu.rs defines type id {id}");
    }
    // request.rs is the only file that writes ASDU headers for sending
    for (name, src) in sources() {
        if name != "request.rs" {
            assert!(!code(&src).contains("ACTIVATION,"), "{name} builds an activation");
        }
    }
}
