//! ADR-0008: what `opentag_north::server` gives the servers (Modbus TCP, IEC 60870-5-104, DNP3) can read a value and nothing
//! more. Each server crate has its own `no_write_path.rs`; this is the same promise for the code they share.

/// The shared code without its comments and its tests.
fn source(file: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file);
    let text = std::fs::read_to_string(path).unwrap();
    let code = text.split("#[cfg(test)]").next().unwrap();
    code.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n")
}

#[test]
fn the_only_thing_a_protocol_can_read_is_one_value_by_name() {
    let code = source("server.rs");
    let at = code.find("pub trait TagSource").expect("the trait");
    let block = &code[at..at + code[at..].find("\n}\n").unwrap()];
    assert_eq!(block.matches("fn ").count(), 1, "{block}");
    assert!(block.contains("fn get(&self"), "{block}");
}

#[test]
fn the_shared_code_names_nothing_with_which_a_tag_or_a_device_could_be_written() {
    for file in ["server.rs", "server_status.rs"] {
        let code = source(file);
        for word in [
            "DeviceWriter",
            "TagStore::",
            "TagStore {",
            "store.register(",
            "opentag_core::driver",
            "opentag_core::push",
            "PushSink",
            "opentag_core::config::grants",
            "opentag_core::writes",
            "WriteService",
            "opentag_drivers",
            "opentag_driver_",
            "opentag_serial",
            "plctag",
        ] {
            assert!(!code.contains(word), "src/{file} names {word:?}");
        }
    }
}
