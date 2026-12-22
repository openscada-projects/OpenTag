//! Read-only guard (ADR-0004 section 5, ADR-0008, CONTRIBUTING rule 1): the read path cannot build or send an MC write
//! or remote-control command. The write path (RFC 0002 phase 3, D-592) is one
//! module behind the `writes` feature with its own door on the connection; the checks below keep every write command out
//! of everything else, and the last two pin what that module may send.

use opentag_driver_melsec_mc::frame::{
    batch_read_words, check_read_only, read_cpu_model, request_command, READ_COMMANDS, WRITE_COMMANDS,
};
use opentag_driver_melsec_mc::McParams;
use opentag_testkit::guard::{self, file};

#[test]
fn every_buildable_request_is_a_read() {
    for plc_type in ["Q", "L", "QnA", "iQ-L", "iQ-R"] {
        let p = McParams { plc_type, ..McParams::default() };
        let frames =
            [batch_read_words(&p, 4, 0xA8, 0, 1), batch_read_words(&p, 4, 0x90, 16, 960), read_cpu_model(&p, 4)];
        for f in frames {
            let cmd = request_command(&f).expect("a 3E request");
            assert!(READ_COMMANDS.contains(&cmd), "{plc_type}: {cmd:?}");
            assert!(!WRITE_COMMANDS.contains(&cmd.0));
            assert_eq!(check_read_only(&f), None);
        }
    }
}

#[test]
fn a_write_or_control_frame_is_refused_for_every_subcommand() {
    let p = McParams::default();
    for cmd in WRITE_COMMANDS {
        for sub in [0x0000u16, 0x0001, 0x0002, 0x0003] {
            let mut f = read_cpu_model(&p, 4);
            f[11..13].copy_from_slice(&cmd.to_le_bytes());
            f[13..15].copy_from_slice(&sub.to_le_bytes());
            assert!(check_read_only(&f).is_some(), "{cmd:#06x}/{sub:#06x}");
        }
    }
    // device write, remote RUN, remote STOP are in the list
    for must in [0x1401u16, 0x1402, 0x1001, 0x1002] {
        assert!(WRITE_COMMANDS.contains(&must));
    }
}

#[test]
fn the_read_path_never_names_a_write_command() {
    let mut files = guard::read_path(env!("CARGO_MANIFEST_DIR"));
    // its door has the guard, and the door of the write path is not there
    assert!(file(&files, "conn.rs").item("pub async fn exchange(").contains("check_read_only(frame)"));
    // frame.rs names the codes once, in the list of what is refused
    files.retain(|f| f.name != "frame.rs");
    guard::assert_never_named(
        &files,
        &[
            "0x1401",
            "0x1402",
            "0x1001",
            "0x1002",
            "0x1003",
            "0x1005",
            "0x1006",
            "write_words",
            "batchwrite",
            "exchange_write",
        ],
        "without the feature `writes` the MELSEC driver is read-only (ADR-0008)",
    );
}

/// The write path: one module, behind the feature, that sends only the batch write (1401, four subcommands), through its
/// own door; the door of the read path (`exchange`) refuses it.
#[test]
fn the_write_module_is_feature_gated_and_sends_only_the_batch_write() {
    let files = guard::write_path(env!("CARGO_MANIFEST_DIR"));
    // every other write and control command, and the door of the read path
    guard::assert_never_named(
        &files,
        &[
            "0x1402",
            "0x1403",
            "0x1406",
            "0x1001",
            "0x1002",
            "0x1003",
            "0x1005",
            "0x1006",
            "0x1630",
            "0x1631",
            "0x1617",
            ".exchange(",
        ],
        "the write module sends the batch write, through its own door",
    );
    let write = &file(&files, "write.rs").code;
    assert!(write.contains("0x1401"));
    assert!(write.contains("plan_write(frame.address()"), "a frame is built only from the approved frame's address");
    assert!(write.contains("exchange_write("), "writes go through the write door");
}
