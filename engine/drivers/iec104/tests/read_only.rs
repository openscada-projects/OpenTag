//! The read-only guard of the driver (ADR-0008, ADR-0017, D-341). The codec's own guard (`opentag-iec104/tests/read_only.rs`)
//! shows that only C_IC_NA_1, C_CI_NA_1 (FRZ = 0) and C_RD_NA_1 can be framed. Here: no driver source names a command,
//! a set-point, a clock synchronisation, a reset or a parameter ASDU, an address with a write prefix is refused, and the
//! one place that writes to the socket is `conn.rs`, once, with a frame the APCI encoder made.

use std::path::Path;

use opentag_core::config::DType;
use opentag_driver_iec104::{parse_address, Reason};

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
    assert!(out.len() >= 6, "the driver's sources were not found");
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

const FORBIDDEN: [&str; 30] = [
    "C_SC_",
    "C_DC_",
    "C_RC_",
    "C_SE_",
    "C_BO_",
    "C_CS_",
    "C_RP_",
    "C_TS_",
    "C_CD_",
    "P_ME_",
    "P_AC_",
    "F_FR_",
    "F_SR_",
    "F_SC_",
    "F_SG_",
    "F_AF_",
    "F_SC_NA",
    "CommandKind",
    "SetPoint",
    "Setpoint",
    "ClockSync",
    "ResetProcess",
    "Select",
    "Execute",
    ".write(",
    "write_vectored",
    "write_buf",
    "send_command",
    "DoubleCommand",
    "SingleCommand",
];

#[test]
fn no_source_names_a_command() {
    for (name, src) in sources() {
        let text = code(&src);
        for forbidden in FORBIDDEN {
            assert!(!text.contains(forbidden), "{name} names `{forbidden}`: the IEC 104 driver is read-only");
        }
    }
}

#[test]
fn the_socket_is_written_only_from_conn_rs_and_only_once() {
    let mut found = Vec::new();
    for (name, src) in sources() {
        let n = code(&src).matches("write_all(").count();
        if n > 0 {
            found.push((name, n));
        }
    }
    assert_eq!(found, [("conn.rs".to_string(), 1)], "only conn.rs sends bytes, in one place");
    for (name, src) in sources() {
        if name != "conn.rs" {
            let c = code(&src);
            assert!(!c.contains("TcpStream"), "{name} uses a socket directly");
            assert!(!c.contains("encode_i("), "{name} builds an I frame");
        }
    }
}

#[test]
fn what_conn_rs_frames_comes_from_the_closed_request_type() {
    let (_, conn) = sources().into_iter().find(|(n, _)| n == "conn.rs").unwrap();
    let c = code(&conn);
    // every I frame carries `request.asdu()` of a `Request` constructor of the codec
    assert_eq!(c.matches("encode_i(").count(), 1, "one place frames ASDUs");
    assert!(c.contains("self.send_asdu(&request.asdu())"));
    for ctor in ["Request::station_interrogation(", "Request::counter_interrogation("] {
        assert!(c.contains(ctor), "{ctor}");
    }
    // the U frames are link control only
    for f in c.split("encode_u(").skip(1) {
        let f = f.split(')').next().unwrap_or("");
        assert!(
            [
                "UFunction::StartDtAct",
                "UFunction::StopDtAct",
                "UFunction::TestFrAct",
                "UFunction::TestFrCon",
                "UFunction::StopDtCon"
            ]
            .contains(&f.trim()),
            "unexpected U frame {f}"
        );
    }
}

#[test]
fn a_write_prefix_is_refused_at_address_check() {
    for prefix in ["write", "set", "select", "cmd", "command", "execute", "operate", "sync", "clock", "reset", "freeze"]
    {
        for body in ["1.100", "47.1001.NC", "5.0"] {
            let e = parse_address(&format!("{prefix}:{body}"), DType::Float32, 1).unwrap_err();
            assert_eq!(e.reason, Reason::Write, "{prefix}:{body}");
        }
    }
}

#[test]
fn the_guard_sees_a_command() {
    assert!(code("let t = C_SC_NA_1;").contains("C_SC_"));
    assert!(!code("// C_SC_NA_1\nlet a = 1;").contains("C_SC_"));
    assert!(!code(r#"let s = "C_SE_NC_1";"#).contains("C_SE_"));
    assert!(!code("fn a() {}\n#[cfg(test)]\nmod t { fn b() { C_SC_NA_1 } }").contains("C_SC_"));
}
