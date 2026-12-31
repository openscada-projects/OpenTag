//! Read-only guard (ADR-0004 section 5, ADR-0008, CONTRIBUTING rule 1): the read path cannot build or send a FINS write or
//! control command. The write path (RFC 0002 phase 3, D-827) is one module behind the `writes` feature with its own door on
//! the connection; the last test pins what that module may send. `wire.rs` has the tests of the guard itself.

use opentag_testkit::guard::{self, file};

/// Fill, transfer, parameter and program area, RUN and STOP, the clock, access rights, forced set and reset, file memory:
/// nothing in this driver names them, with or without the feature. (0x0401, 0x0402, 0x2301 and 0x2302 are end codes too.)
const NEVER: [&str; 14] = [
    "0x0103", "0x0105", "0x0202", "0x0203", "0x0307", "0x0308", "0x0702", "0x0C01", "0x0C02", "0x2101", "0x2103",
    "0x2203", "0x2205", "0x2803",
];

#[test]
fn the_read_path_never_names_a_write() {
    let files = guard::read_path(env!("CARGO_MANIFEST_DIR"));
    // its door has the guard, and the door of the write path is not there
    assert!(file(&files, "conn.rs").item("pub async fn request(").contains("check_read_only(&frame)"));
    assert_eq!(file(&files, "wire.rs").variants("Command"), ["Read", "MultiRead", "CpuUnitData"]);
    let rule = "without the feature `writes` the FINS driver is read-only (ADR-0008)";
    guard::assert_never_named(&files, &["0x0102", "request_write", "plan_write", "as_writer", "FinsWrite"], rule);
    guard::assert_never_named(&files, &NEVER, rule);
}

/// The write path: one module, behind the feature, that sends only MEMORY AREA WRITE (0102), through its own door; the door
/// of the read path (`request`) refuses it.
#[test]
fn the_write_module_is_feature_gated_and_sends_only_the_memory_area_write() {
    let files = guard::write_path(env!("CARGO_MANIFEST_DIR"));
    assert_eq!(files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["write.rs"]);
    let rule = "the write module sends the memory area write, through its own door";
    guard::assert_never_named(&files, &[".request("], rule);
    guard::assert_never_named(&files, &NEVER, rule);
    let write = &file(&files, "write.rs").code;
    assert!(write.contains("CMD_WRITE: u16 = 0x0102"));
    assert!(write.contains("plan_write(frame.address()"), "a frame is built only from the approved frame's address");
    assert!(write.contains("request_write("), "writes go through the write door");
}
