//! The Logix driver against pycomm3 (1.2.14, MIT), an independent client that people run against real ControlLogix and
//! CompactLogix controllers, in a separate process (D-509, ADR-0007: test-only, never linked or shipped).
//!
//! What this is evidence for, and what it is not:
//!
//! * **The path of an element-addressed read** (`Grid[1,2]`, `Program:Main.Grid[0,1]`, `Stations[3].Grid[1,2]`): pycomm3
//!   builds the EPATH from its own encoder (one member segment per index, in the order written, 8 or 16 bits); the
//!   driver's bytes must be identical. This is independent of the simulator and of how either client unpacks a block.
//!   It does NOT settle which element a controller returns for `[1,2]`: the controller does (row-major: the last index
//!   varies fastest). No independent server that serves a multi-dimensional Logix array exists (D-509: cpppo takes the
//!   first index only; `ab_server` of libplctag 2.7.2 cannot define one on its command line).
//! * **The `date` type**: pycomm3's `get_plc_time` reads the controller's Wall Clock Time as a 64-bit count of
//!   microseconds and shows it as `datetime(1970, 1, 1) + timedelta(microseconds=n)`; `set_plc_time` sends
//!   `time.time() * 1e6`. The driver's reading of a LINT as a `date` must give the same instant (to the millisecond).
//! * What is NOT here: pycomm3 reading a 2-D tag from a server. It opens a connection with a List Identity, an unconnected
//!   Get Attributes All on the Identity object and a Program Name read first, which the simulator does not answer, and
//!   whatever order the simulator keeps is opentag's own: the clients would only agree with each other about the
//!   request, which the path test above already pins byte for byte.
//!
//! Without Python and pycomm3 the tests print that they are skipped and pass, unless `OPENTAG_REQUIRE_LOGIX_PEER` is set
//! (`.github/workflows/logix-peer.yml` installs pycomm3 and sets it). `OPENTAG_LOGIX_PYTHON` names the interpreter.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use opentag_core::config::DType;
use opentag_core::value::Value;
use opentag_driver_ab_logix::cip::symbolic_path;
use opentag_driver_ab_logix::coerce_value;
use serde_json::Value as Json;

fn required() -> bool {
    std::env::var_os("OPENTAG_REQUIRE_LOGIX_PEER").is_some()
}

fn python() -> Option<String> {
    let mut candidates: Vec<String> = std::env::var("OPENTAG_LOGIX_PYTHON").into_iter().collect();
    candidates.extend(["python3".to_string(), "python".to_string()]);
    let found = candidates.into_iter().find(|p| {
        Command::new(p)
            .args(["-c", "import pycomm3"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    });
    if found.is_none() {
        assert!(!required(), "OPENTAG_REQUIRE_LOGIX_PEER is set but Python with pycomm3 is not available");
        eprintln!("skipped: no Python with pycomm3 (pip install pycomm3==1.2.14)");
    }
    found
}

/// The script's answer, run on a thread of its own so that a tokio test is not blocked while pycomm3 talks to the
/// simulator that runs on the same runtime.
async fn pycomm3(args: Vec<String>) -> Option<Json> {
    let python = python()?;
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/peer_pycomm3.py");
    let out = tokio::task::spawn_blocking(move || Command::new(python).arg(script).args(args).output().expect("run"))
        .await
        .expect("join");
    assert!(out.status.success(), "{}: {}", out.status, String::from_utf8_lossy(&out.stderr));
    Some(
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout))),
    )
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[tokio::test]
async fn the_path_of_an_element_addressed_read_is_the_one_pycomm3_builds() {
    // 8-bit and 16-bit indexes. A 32-bit index is left out on purpose: pycomm3 writes the format bits 0b11 (0x2B) where
    // libplctag (cip.c, "4-byte segment value") and this driver write 0x2A, and no array that long was met (D-509).
    let names = [
        "Grid",
        "Grid[1,2]",
        "Grid[0,0]",
        "Grid[2,3]",
        "Grid[0,0,0]",
        "Grid[1,2,3]",
        "Grid[255,256]",
        "Grid[256,255]",
        "Grid[65535,0]",
        "Levels[4]",
        "Levels[300]",
        "Program:Main.Grid[1,2]",
        "Stations[3].Grid[1,2]",
        "Pump.Temps[1].Alarm",
        "A.B",
    ];
    let args = std::iter::once("paths".to_string()).chain(names.iter().map(ToString::to_string)).collect();
    let Some(theirs) = pycomm3(args).await else { return };
    for name in names {
        let mine = symbolic_path(name).expect("a path");
        // the length of the path in 16-bit words comes first
        let mut with_len = vec![u8::try_from(mine.len() / 2).expect("short")];
        with_len.extend(&mine);
        assert_eq!(theirs[name], hex(&with_len).as_str(), "the request path of {name}");
    }
}

#[tokio::test]
async fn a_lint_is_the_wall_clock_time_pycomm3_shows() {
    // microseconds since 1970-01-01 (UTC): the epoch, below a millisecond, a leap day, 2038, 2106 and the last
    // microsecond pycomm3's datetime can show
    let micros: [u64; 10] = [
        0,
        1,
        999,
        1_000,
        951_782_400_999_999,
        1_794_824_100_123_456,
        2_147_483_648_000_000,
        4_294_967_296_000_000,
        4_102_444_800_000_000,
        253_402_300_799_999_999,
    ];
    let args = std::iter::once("lint".to_string()).chain(micros.iter().map(|m| hex(&m.to_le_bytes()))).collect();
    let Some(theirs) = pycomm3(args).await else { return };
    for m in micros {
        let t = &theirs[hex(&m.to_le_bytes())];
        assert_eq!(t["us"], m, "pycomm3 reads the 8 bytes as the count");
        let iso = t["iso"].as_str().expect("pycomm3 shows it");
        // pycomm3: 2026-11-16T10:15:00.123456; the driver gives the millisecond, cut
        let want = format!("{}Z", &iso[..23]);
        let n = i64::try_from(m).unwrap();
        assert_eq!(coerce_value(&Value::Int(n), DType::Date), Ok(Value::Str(want)), "{m} microseconds");
    }
}
