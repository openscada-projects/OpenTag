//! Read-only guard (ADR-0004 section 5, ADR-0008, CONTRIBUTING rule 1).

use opentag_core::config::{DType, Device, Tag};
use opentag_driver_modbus_tcp::{ModbusBlock, ModbusTcpDriver};
use opentag_testkit::guard::{self, file};
use serde_json::json;

#[test]
fn the_read_path_never_names_a_write_api() {
    guard::assert_never_named(
        &guard::read_path(env!("CARGO_MANIFEST_DIR")),
        &["Writer", "write_", "Client::call", "Request::Write", "ReadWrite"],
        "without the feature `writes` the Modbus driver is read-only (ADR-0008)",
    );
}

#[test]
fn a_planned_block_only_uses_read_function_codes() {
    let mut dev = Device::new("SITE/PLC", "SITE", "PLC", "modbus_tcp", "127.0.0.1", 502, vec![]);
    dev.params = json!({}).as_object().unwrap().clone();
    let driver = ModbusTcpDriver::new(&dev).unwrap();
    let tags: Vec<Tag> = ["000001", "100001", "300001", "400001", "400100"]
        .iter()
        .enumerate()
        .map(|(i, a)| {
            Tag::new(
                &format!("T{i}"),
                a,
                if a.starts_with('0') || a.starts_with('1') { DType::Bool } else { DType::Uint16 },
            )
        })
        .collect();
    let plan = driver.plan_tags(&tags);
    assert!(!plan.blocks.is_empty());
    for b in &plan.blocks {
        let fc = b.as_any().downcast_ref::<ModbusBlock>().unwrap().fc;
        assert!((1..=4).contains(&fc) || fc == 43, "planned FC {fc}");
    }
}

/// The write path (RFC 0002): one module, behind the feature, that builds only FC05, 06, 15, 16 and 22 and never
/// calls a function that reads and writes in one request.
#[test]
fn the_write_module_is_feature_gated_and_uses_only_the_listed_requests() {
    let files = guard::write_path(env!("CARGO_MANIFEST_DIR"));
    guard::assert_never_named(
        &files,
        &["Client::call", "Request::", "read_write_multiple_registers", "ReadWrite", "WriteFileRecord", "std::net"],
        "the write module uses the five listed requests",
    );
    let write = &file(&files, "write.rs").code;
    for request in [
        "write_single_coil",
        "write_multiple_coils",
        "write_single_register",
        "write_multiple_registers",
        "masked_write_register",
    ] {
        assert!(write.contains(request), "write.rs no longer uses {request}");
    }
    // every call that writes takes its value from the planned request
    assert!(write.contains("plan_write(frame.address()"), "a frame is built only from the approved frame's address");
}
