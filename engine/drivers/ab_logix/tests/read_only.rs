//! Read-only guard (ADR-0004 section 5, ADR-0008, CONTRIBUTING rule 1): no CIP write service can
//! be built or sent by the read path of this driver.

use opentag_driver_ab_logix::cip::{self, ObjectService, WRITE_SERVICES};
use opentag_testkit::guard::{self, file};

#[test]
fn every_buildable_service_is_a_read() {
    for s in ObjectService::ALL {
        assert!(!WRITE_SERVICES.contains(&s.code()), "{s:?} is a write service");
    }
    let path = cip::symbolic_path("TAG").unwrap();
    let requests = [
        cip::read_tag_request(&path, 1).unwrap(),
        cip::read_fragmented_request(&path, 1, 0).unwrap(),
        cip::get_attribute_list_request(&path, &[1]).unwrap(),
        cip::get_instance_attribute_list_request(&path, &[1]).unwrap(),
        cip::get_attributes_all_request(1, 1).unwrap(),
        cip::read_template_request(0x10, 0, 10).unwrap(),
    ];
    for r in &requests {
        assert!(!WRITE_SERVICES.contains(&r[0]), "{:#04x}", r[0]);
    }
    let msp = cip::multiple_service_request(&requests).unwrap();
    assert_eq!(msp[0], 0x0A);
}

#[test]
fn a_write_service_is_refused_even_inside_a_multiple_service_packet() {
    for code in WRITE_SERVICES {
        assert!(cip::multiple_service_request(&[vec![code, 0]]).is_err(), "{code:#04x}");
    }
}

#[test]
fn the_read_path_never_names_a_write_service() {
    let mut files = guard::read_path(env!("CARGO_MANIFEST_DIR"));
    // cip.rs names the codes once, in the list of what is refused
    files.retain(|f| f.name != "cip.rs");
    guard::assert_never_named(
        &files,
        &["0x4D", "0x4d", "0x53", "WriteTag", "write_tag", "SetAttribute", "set_attribute"],
        "without the feature `writes` the Logix driver is read-only (ADR-0008)",
    );
    // the last door before the socket refuses them, too
    assert!(file(&files, "conn.rs").text.contains("opentag is read-only: CIP service"));
}

/// The Logix write path (RFC 0002): one module behind the feature, which can put Write Tag (0x4D) on the wire and no
/// other service; the general connected send keeps refusing every write service.
#[test]
fn the_write_module_is_feature_gated_and_carries_one_service() {
    let files = guard::write_path(env!("CARGO_MANIFEST_DIR"));
    guard::assert_never_named(
        &files,
        &["0x53", "0x4E", "0x4e", "0x10", "SetAttribute", "set_attribute", "Fragmented"],
        "the write module carries one service, Write Tag",
    );
    let write = &file(&files, "write.rs").code;
    assert!(write.contains("const WRITE_TAG: u8 = 0x4D;"));
    assert!(write.contains("request.first() != Some(&WRITE_TAG)"), "send_write refuses every other service");
}
