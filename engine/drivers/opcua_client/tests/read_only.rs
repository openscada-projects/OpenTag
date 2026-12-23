//! ADR-0008: the OPC UA client driver calls no service that changes the server.

use opentag_testkit::guard;

#[test]
fn the_driver_sources_name_no_write_service() {
    guard::assert_never_named(
        &guard::sources(env!("CARGO_MANIFEST_DIR")),
        &[
            ".write(",
            ".write_attributes(",
            ".call(",
            ".history_update(",
            ".add_nodes(",
            ".delete_nodes(",
            ".add_references(",
            ".delete_references(",
            "WriteValue",
            "CallMethodRequest",
        ],
        "the OPC UA client is read-only (ADR-0008)",
    );
}
