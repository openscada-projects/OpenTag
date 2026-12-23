//! The ADS date and time types against code that was not written for opentag (D-509).
//!
//! Until D-509 the epoch, unit and width of DT, DATE, TIME, TOD, LDT, LDATE and LTIME rested on the driver's reading of
//! Beckhoff's documentation, checked only by simulators written from the same reading. Here two independent
//! implementations run as separate processes and are made to agree with the driver on the same bytes:
//!
//! * `ads-client` 2.2.0 (MIT, a Node.js ADS client that people run against real TwinCAT systems, `peer_node/`): its type
//!   table encodes known instants to bytes and decodes bytes to instants. It has DT, DATE_AND_TIME and DATE (seconds
//!   since 1970-01-01 as a 32-bit unsigned number, a JavaScript Date), TIME and TOD (32-bit unsigned numbers) and LTIME
//!   (64-bit unsigned). It has NO LDT, LDATE or LTOD.
//! * pyads 3.6.0 (`peer_types.py`): its constants give the width and sign of DATE, DT, DATE_AND_TIME, TIME and TOD (all
//!   a DWORD, except TOD, a signed DINT) and the bytes its own encoder writes. It has no epoch or unit and no 64-bit type.
//!   `tests/peer.rs` also reads variables pyads' test server holds.
//! * ads-rs, the other oracle of this driver, has no date types at all.
//!
//! So for the 64-bit LDT and LDATE (nanoseconds since 1970-01-01) there is NO independent implementation: the vectors
//! here are arithmetic done by Python's `datetime` and a test of this repository, and the reading itself rests on the
//! Beckhoff documentation cited in D-509 and on a real TwinCAT controller, which has not been looked at.
//!
//! Without Node, the installed `ads-client` or Python with pyads the peer tests print that they are skipped and pass,
//! unless `OPENTAG_REQUIRE_ADS_PEER` is set (`.github/workflows/ads-peer.yml` installs both and sets it).
//! `OPENTAG_ADS_NODE` names the Node executable, `OPENTAG_ADS_NODE_MODULES` the directory `npm ci` filled
//! (default `tests/peer_node/node_modules`), `OPENTAG_ADS_PYTHON` the interpreter with pyads.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use opentag_core::config::DType;
use opentag_core::device_time::DeviceZone;
use opentag_core::value::Value;
use opentag_driver_ads::symbols::{adst, base_from_name};
use opentag_driver_ads::value::{date_of, date_units, decode, raw_of_base};
use serde_json::{json, Value as Json};

fn required() -> bool {
    std::env::var_os("OPENTAG_REQUIRE_ADS_PEER").is_some()
}

fn run_with_stdin(mut cmd: Command, input: &Json) -> Result<Json, String> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn: {e}"))?;
    child.stdin.take().expect("stdin").write_all(input.to_string().as_bytes()).map_err(|e| format!("stdin: {e}"))?;
    let out = child.wait_with_output().map_err(|e| format!("wait: {e}"))?;
    if !out.status.success() {
        return Err(format!("{}: {}", out.status, String::from_utf8_lossy(&out.stderr)));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("answer: {e}: {}", String::from_utf8_lossy(&out.stdout)))
}

/// The jobs through `peer_node/convert.mjs`; `None` (skipped) when Node or the installed ads-client is missing.
fn ads_client(jobs: &Json) -> Option<Vec<Json>> {
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/peer_node");
    let modules = std::env::var_os("OPENTAG_ADS_NODE_MODULES").map_or_else(|| here.join("node_modules"), PathBuf::from);
    let node = std::env::var("OPENTAG_ADS_NODE").unwrap_or_else(|_| "node".into());
    let mut cmd = Command::new(&node);
    cmd.arg(here.join("convert.mjs")).arg(&modules);
    let have = modules.join("ads-client/package.json").exists()
        && Command::new(&node)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
    if !have {
        assert!(
            !required(),
            "OPENTAG_REQUIRE_ADS_PEER is set but Node with ads-client is not available at {modules:?}"
        );
        eprintln!("skipped: no Node with ads-client 2.2.0 (cd tests/peer_node && npm ci)");
        return None;
    }
    let answers = run_with_stdin(cmd, jobs).expect("convert.mjs runs");
    Some(answers.as_array().expect("a list").clone())
}

fn pyads(samples: &Json) -> Option<Json> {
    let mut candidates: Vec<String> = std::env::var("OPENTAG_ADS_PYTHON").into_iter().collect();
    candidates.extend(["python3".to_string(), "python".to_string()]);
    let python = candidates.into_iter().find(|p| {
        Command::new(p)
            .args(["-c", "import pyads"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    });
    let Some(python) = python else {
        assert!(!required(), "OPENTAG_REQUIRE_ADS_PEER is set but Python with pyads is not available");
        eprintln!("skipped: no Python with pyads (pip install pyads==3.6.0)");
        return None;
    };
    let mut cmd = Command::new(python);
    cmd.arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/peer_types.py"));
    Some(run_with_stdin(cmd, samples).expect("peer_types.py runs"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex")).collect()
}

const UTC: DeviceZone = DeviceZone::Utc;

/// Instants as seconds since 1970-01-01T00:00:00Z and as the text a `date` tag gives. The texts come from Python's
/// `datetime` (`datetime(1970,1,1,tzinfo=utc) + timedelta(seconds=s)`), not from this repository.
const SECONDS: [(u32, &str, &str); 8] = [
    (0, "1970-01-01T00:00:00.000Z", "the epoch"),
    (1, "1970-01-01T00:00:01.000Z", "one second"),
    (946_684_799, "1999-12-31T23:59:59.000Z", "before 2000"),
    (951_782_400, "2000-02-29T00:00:00.000Z", "a leap day"),
    (1_794_824_100, "2026-11-16T10:15:00.000Z", "a date of this decade"),
    (2_147_483_647, "2038-01-19T03:14:07.000Z", "the last second a signed 32-bit counter holds"),
    (2_147_483_648, "2038-01-19T03:14:08.000Z", "after 2038: the counter is unsigned"),
    (4_294_967_295, "2106-02-07T06:28:15.000Z", "the last second of the unsigned 32-bit counter"),
];

#[test]
fn the_driver_reads_the_32_bit_dates_as_ads_client_encodes_them() {
    let types = ["DT", "DATE_AND_TIME", "DATE"];
    let jobs: Vec<Json> = types
        .iter()
        .flat_map(|t| SECONDS.iter().map(move |(_, iso, _)| json!({"op": "encode", "type": t, "iso": iso})))
        .collect();
    let Some(answers) = ads_client(&Json::Array(jobs)) else { return };
    let mut at = 0;
    for t in types {
        assert_eq!(date_units(t), Some(1), "{t} counts seconds");
        for (secs, iso, what) in SECONDS {
            let a = &answers[at];
            at += 1;
            // the independent encoder writes four bytes, the seconds, low byte first
            assert_eq!(a["size"], 4, "{t}");
            assert_eq!(a["hex"], hex(&secs.to_le_bytes()), "ads-client encodes {t} {iso} ({what}) differently");
            // and the driver reads those bytes as the instant that was encoded
            assert_eq!(
                date_of(&unhex(a["hex"].as_str().unwrap()), &UTC),
                Ok(Value::Str(iso.into())),
                "the driver reads {t} {what}"
            );
        }
    }
}

#[test]
fn ads_client_and_the_driver_decode_the_same_bytes_to_the_same_instant() {
    let types = ["DT", "DATE_AND_TIME", "DATE"];
    let jobs: Vec<Json> = types
        .iter()
        .flat_map(|t| {
            SECONDS.iter().map(move |(s, _, _)| json!({"op": "decode", "type": t, "hex": hex(&s.to_le_bytes())}))
        })
        .collect();
    let Some(answers) = ads_client(&Json::Array(jobs)) else { return };
    let mut at = 0;
    for t in types {
        for (secs, iso, what) in SECONDS {
            let a = &answers[at];
            at += 1;
            assert_eq!(a["date"], iso, "ads-client decodes {t} {secs} ({what})");
            assert_eq!(date_of(&secs.to_le_bytes(), &UTC), Ok(Value::Str(iso.into())), "the driver decodes {t} {secs}");
        }
    }
}

/// What a count of any of the unsigned types reads as: the number, as text.
fn number_text(v: &Value) -> String {
    match v {
        Value::Int(i) => i.to_string(),
        Value::UInt(u) => u.to_string(),
        other => panic!("not a number: {other:?}"),
    }
}

#[test]
fn time_and_time_of_day_are_numbers_of_milliseconds_not_dates() {
    // the last millisecond of a day (TOD), a second, and the largest value of the counter
    let counts: [(&str, u32); 5] = [("TIME", 0), ("TIME", 1500), ("TIME", u32::MAX), ("TOD", 0), ("TOD", 86_399_999)];
    let jobs: Vec<Json> =
        counts.iter().map(|(t, n)| json!({"op": "decode", "type": t, "hex": hex(&n.to_le_bytes())})).collect();
    let Some(answers) = ads_client(&Json::Array(jobs)) else { return };
    for ((t, n), a) in counts.iter().zip(&answers) {
        // ads-client: a 32-bit unsigned number, not a Date
        assert_eq!(a["size"], 4, "{t}");
        assert_eq!(a["number"], n.to_string(), "ads-client reads {t} {n}");
        assert!(a.get("date").is_none(), "{a}");
        // the driver: the same number, and no date
        assert_eq!(date_units(t), None, "{t} is a span, not a date");
        assert_eq!(base_from_name(t), adst::UINT32, "{t} is four bytes, unsigned");
        let raw = raw_of_base(base_from_name(t), &n.to_le_bytes()).expect("raw");
        assert_eq!(
            number_text(&decode(&raw, DType::Uint64, None).expect("a number")),
            n.to_string(),
            "the driver reads {t} {n}"
        );
    }
}

#[test]
fn ltime_is_a_64_bit_number_of_nanoseconds_and_not_a_date() {
    let counts: [u64; 4] = [0, 1, 86_399_999_999_999, u64::MAX];
    let jobs: Vec<Json> =
        counts.iter().map(|n| json!({"op": "decode", "type": "LTIME", "hex": hex(&n.to_le_bytes())})).collect();
    let Some(answers) = ads_client(&Json::Array(jobs)) else { return };
    assert_eq!(date_units("LTIME"), None);
    assert_eq!(base_from_name("LTIME"), adst::UINT64);
    for (n, a) in counts.iter().zip(&answers) {
        assert_eq!(a["size"], 8);
        assert_eq!(a["number"], n.to_string(), "ads-client reads LTIME {n}");
        let raw = raw_of_base(adst::UINT64, &n.to_le_bytes()).expect("raw");
        assert_eq!(
            number_text(&decode(&raw, DType::Uint64, None).expect("a number")),
            n.to_string(),
            "the driver reads LTIME {n}"
        );
    }
}

#[test]
fn pyads_gives_the_same_widths_signs_and_byte_order() {
    let samples = json!({
        "PLCTYPE_DT": [0, 1_794_824_100u32, u32::MAX],
        "PLCTYPE_DATE": [951_782_400],
        "PLCTYPE_DATE_AND_TIME": [2_147_483_648u32],
        "PLCTYPE_TIME": [90_000],
        "PLCTYPE_TOD": [0, 86_399_999],
    });
    let Some(p) = pyads(&samples) else { return };
    for (constant, name) in [
        ("PLCTYPE_DT", "DT"),
        ("PLCTYPE_DATE", "DATE"),
        ("PLCTYPE_DATE_AND_TIME", "DATE_AND_TIME"),
        ("PLCTYPE_TIME", "TIME"),
        ("PLCTYPE_TOD", "TOD"),
    ] {
        // four bytes in pyads, four bytes in the driver's table (ADST_UINT32)
        assert_eq!(p[constant]["size"], 4, "{constant}");
        assert_eq!(base_from_name(name), adst::UINT32, "{name}");
    }
    // pyads reads a TOD as a signed number: the same bytes while it is under 2^31, and a TOD never gets past 86 399 999
    assert_eq!(p["PLCTYPE_TOD"]["signed"], true);
    assert_eq!(p["PLCTYPE_DT"]["signed"], false);
    // the bytes pyads writes for a count are the bytes the driver reads as that instant
    for (secs, iso, _) in SECONDS {
        if let Some(b) = p["PLCTYPE_DT"]["bytes"].get(secs.to_string()) {
            assert_eq!(date_of(&unhex(b.as_str().unwrap()), &UTC), Ok(Value::Str(iso.into())));
        }
    }
    let bytes = |c: &str, v: &str| unhex(p[c]["bytes"][v].as_str().expect("bytes"));
    assert_eq!(date_of(&bytes("PLCTYPE_DATE", "951782400"), &UTC), Ok(Value::Str("2000-02-29T00:00:00.000Z".into())));
    assert_eq!(
        date_of(&bytes("PLCTYPE_DATE_AND_TIME", "2147483648"), &UTC),
        Ok(Value::Str("2038-01-19T03:14:08.000Z".into()))
    );
    let tod = raw_of_base(adst::UINT32, &bytes("PLCTYPE_TOD", "86399999")).expect("raw");
    assert_eq!(decode(&tod, DType::Uint32, None), Ok(Value::Int(86_399_999)));
}

/// The 64-bit types have no independent implementation (see the top of the file). These vectors are the specification
/// as the driver reads it: nanoseconds since 1970-01-01 as an unsigned 64-bit number, shown to the millisecond (cut,
/// not rounded). The instants come from Python's `datetime`.
#[test]
fn the_64_bit_dates_are_nanoseconds_since_1970_and_the_vectors_are_arithmetic_only() {
    let cases: [(u64, &str, &str); 7] = [
        (0, "1970-01-01T00:00:00.000Z", "the epoch"),
        (1, "1970-01-01T00:00:00.000Z", "one nanosecond is below the millisecond"),
        (951_782_400_999_999_999, "2000-02-29T00:00:00.999Z", "the last nanosecond of the first second of a leap day"),
        (1_794_824_100_123_456_789, "2026-11-16T10:15:00.123Z", "sub-millisecond digits are cut"),
        (4_294_967_296_000_000_000, "2106-02-07T06:28:16.000Z", "past what 32 bits of seconds hold"),
        (9_223_372_036_854_775_807, "2262-04-11T23:47:16.854Z", "the largest signed 64-bit count"),
        (u64::MAX, "2554-07-21T23:34:33.709Z", "the largest unsigned 64-bit count"),
    ];
    for t in ["LDT", "LDATE_AND_TIME", "LDATE"] {
        assert_eq!(date_units(t), Some(1_000_000_000), "{t} counts nanoseconds");
        for (ns, iso, what) in cases {
            assert_eq!(date_of(&ns.to_le_bytes(), &UTC), Ok(Value::Str(iso.into())), "{t} {ns}: {what}");
        }
    }
    // LTOD is a span of nanoseconds since midnight, not a date
    assert_eq!(date_units("LTOD"), None);
}
