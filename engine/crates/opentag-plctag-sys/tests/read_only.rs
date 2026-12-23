//! ADR-0008 / ADR-0018: no write path to a PLC through libplctag. The FFI crate may declare only the allow-listed read
//! functions, and no engine source may name a libplctag write or set function, with the feature `writes` or without it: the
//! drivers that can write (RFC 0002) do not use libplctag. (libplctag's own write code is compiled in but unreachable from
//! Rust.)

use opentag_testkit::guard::{self, file, Source};

/// Every function the FFI crate may declare.
const ALLOWED: &[&str] = &[
    "plc_tag_create",
    "plc_tag_destroy",
    "plc_tag_read",
    "plc_tag_status",
    "plc_tag_decode_error",
    "plc_tag_get_size",
    "plc_tag_get_bit",
    "plc_tag_get_uint32",
    "plc_tag_get_int32",
    "plc_tag_get_uint16",
    "plc_tag_get_int16",
    "plc_tag_get_float32",
    "plc_tag_get_raw_bytes",
    "plc_tag_get_string_length",
    "plc_tag_get_string",
    "plc_tag_set_debug_level",
    "plc_tag_shutdown",
];

#[test]
fn the_ffi_crate_declares_only_allow_listed_read_functions() {
    let files = guard::sources(env!("CARGO_MANIFEST_DIR"));
    let declared: Vec<&str> = file(&files, "lib.rs")
        .code
        .lines()
        .filter_map(|l| l.trim().strip_prefix("pub fn ")?.split('(').next())
        .filter(|name| name.starts_with("plc_tag_"))
        .collect();
    assert!(declared.len() >= 10, "the check is not reading the crate: {declared:?}");
    for name in declared {
        assert!(ALLOWED.contains(&name), "{name} is not on the read-only allow-list (ADR-0008)");
    }
}

#[test]
fn no_engine_source_binds_or_calls_a_write_function() {
    let mut files: Vec<Source> = ["crates", "drivers", "north"].into_iter().flat_map(guard::sources_in).collect();
    files.iter_mut().for_each(|f| f.code = f.code.replace("plc_tag_set_debug_level", ""));
    guard::assert_never_named(
        &files,
        &["plc_tag_write", "plc_tag_set_", "plc_tag_lock", "plc_tag_unlock", "plc_tag_abort"],
        "no write path through libplctag (ADR-0008)",
    );
}
