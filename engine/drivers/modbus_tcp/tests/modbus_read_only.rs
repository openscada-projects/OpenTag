//! Read-only guard (ADR-0004 section 5, ADR-0008, CONTRIBUTING rule 1). Mirrors
//! tests/integration/test_modbus_io.py::test_driver_never_calls_a_modbus_write.

use std::path::Path;

use opentag_core::config::{DType, Device, Tag};
use opentag_driver_modbus_tcp::{ModbusBlock, ModbusTcpDriver};
use serde_json::json;

#[test]
fn driver_sources_never_name_a_write_api() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        // `write.rs` is the RFC 0002 write path, compiled only with the `writes` feature (checked below)
        if path.file_name().is_some_and(|n| n == "write.rs") {
            continue;
        }
        if path.extension().is_some_and(|e| e == "rs") {
            files += 1;
            // (a Windows checkout has CRLF line ends)
            let text = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
            // the one accessor the feature adds to the driver (`Driver::as_writer`), behind its cfg
            let text = text.replace("    #[cfg(feature = \"writes\")]\n    fn as_writer(&mut self) -> Option<&mut dyn opentag_core::writes::Writer> {\n        Some(self)\n    }\n\n", "");
            for needle in ["Writer", "write_", "masked_write", "Client::call", "Request::Write", "ReadWrite"] {
                assert!(!text.contains(needle), "{} mentions {needle:?}", path.display());
            }
        }
    }
    assert!(files >= 4, "scanned the driver sources");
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
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let lib = std::fs::read_to_string(src.join("lib.rs")).unwrap();
    let at = lib.find("pub mod write;").expect("lib.rs declares the write module");
    assert!(
        lib[..at].trim_end().ends_with("#[cfg(feature = \"writes\")]"),
        "the write module must sit behind the writes feature"
    );
    let text = std::fs::read_to_string(src.join("write.rs")).unwrap();
    let code: String = text.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    for allowed in [
        "write_single_coil",
        "write_multiple_coils",
        "write_single_register",
        "write_multiple_registers",
        "masked_write_register",
    ] {
        assert!(code.contains(allowed), "write.rs no longer uses {allowed}");
    }
    for forbidden in
        ["Client::call", "Request::", "read_write_multiple_registers", "ReadWrite", "WriteFileRecord", "std::net"]
    {
        assert!(!code.contains(forbidden), "write.rs uses {forbidden}");
    }
    // every call that writes takes its value from the planned request
    assert!(code.contains("plan_write(frame.address()"), "a frame is built only from the approved frame's address");
}
