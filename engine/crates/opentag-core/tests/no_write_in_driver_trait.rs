//! ADR-0008, amended by D-115 and D-420: RFC 0002 §10 says a write is a separate `Writer` capability compiled only with
//! the `writes` feature, "not a method every driver inherits". The `Driver` trait has no method that could write, and
//! the capability exists only in `src/writes.rs` and `src/writes/`, behind `#[cfg(feature = "writes")]`. A build
//! without the feature has no `Writer`, no pipeline and no write route (the other crates' guard tests check theirs).

use opentag_testkit::guard::{self, file, Source};

fn sources() -> Vec<Source> {
    guard::sources(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn the_driver_trait_has_no_write_method() {
    let files = sources();
    let lines = file(&files, "driver.rs").item("pub trait Driver: ").lines().map(str::trim);
    let methods: Vec<&str> = lines
        .filter_map(|l| l.strip_prefix("async fn ").or_else(|| l.strip_prefix("fn ")))
        .map(|l| l.split(['(', '<']).next().unwrap_or(l))
        .collect();
    assert!(methods.contains(&"plan") && methods.contains(&"read"), "{methods:?}");
    for method in methods {
        assert!(
            !["write", "set", "put", "send", "command", "operate", "select"].iter().any(|w| method.starts_with(w)),
            "Driver::{method} looks like a write: writes are a separate capability (RFC 0002 §10)"
        );
    }
}

/// The write capability lives in `src/writes.rs` and `src/writes/` only. Anywhere else a mention of `Writer` or of the
/// feature must be a `cfg` line (the one accessor on `Driver`, the worker's `write`, the loader's warning switch).
#[test]
fn the_writer_capability_exists_only_in_the_writes_module() {
    let mut files = sources();
    files.retain(|f| f.name != "writes.rs" && !f.name.starts_with("writes/"));
    guard::assert_never_named(
        &files,
        &["trait Writer", "struct Writer", "trait DriverWriter"],
        "the write capability is in src/writes.rs and src/writes/ (RFC 0002)",
    );
    for f in files {
        for (n, line) in f.code.lines().enumerate().filter(|(_, l)| l.contains("feature = \"writes\"")) {
            let l = line.trim();
            assert!(
                l.starts_with("#[cfg(feature = \"writes\")]")
                    || l.starts_with("#[cfg(not(feature = \"writes\"))]")
                    || l.contains("cfg!(feature = \"writes\")"),
                "{}:{}: the feature is named outside a cfg: {l}",
                f.name,
                n + 1
            );
        }
    }
}

/// A build without the feature has no `writes` module at all.
#[test]
fn a_build_without_the_feature_has_no_writes_module() {
    let files = guard::read_path(env!("CARGO_MANIFEST_DIR"));
    assert!(files.iter().all(|f| !f.name.starts_with("writes")), "the module must sit behind the feature");
    // the closed reason list is always built, the pipeline is not
    assert!(opentag_core::reasons::is_reason("write.killswitch"));
}

/// `WriteFrame::unchecked_for_tests` builds a frame nobody approved: only tests may call it.
#[test]
fn no_source_file_builds_an_unapproved_frame() {
    let mut files: Vec<Source> = ["crates", "drivers", "north"].into_iter().flat_map(guard::sources_in).collect();
    // where it is defined
    files.retain(|f| f.name != "crates/opentag-core/src/writes.rs");
    guard::assert_never_named(&files, &["unchecked_for_tests"], "a WriteFrame comes from the pipeline (RFC 0002)");
}
