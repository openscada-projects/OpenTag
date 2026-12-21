//! ADR-0008, amended by D-115: RFC 0002 §10 says a write is a separate `Writer` capability compiled only with the
//! `writes` feature, "not a method every driver inherits". The `Driver` trait has no method that could write, and
//! the capability exists only inside `src/writes/`, behind `#[cfg(feature = "writes")]`. A build without the feature
//! has no `Writer`, no pipeline and no write route (the other crates' guard tests check theirs).

use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

fn code_of(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap();
    text.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n")
}

#[test]
fn the_driver_trait_has_no_write_method() {
    let src = code_of(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/driver.rs"));
    let start = src.find("trait Driver").expect("the Driver trait is in driver.rs");
    let body = &src[start..];
    for line in body.lines() {
        let l = line.trim();
        let name = l.strip_prefix("async fn ").or_else(|| l.strip_prefix("fn "));
        if let Some(name) = name {
            let name = name.split(['(', '<']).next().unwrap_or("");
            assert!(
                !["write", "set", "put", "send", "command", "operate", "select"].iter().any(|w| name.starts_with(w)),
                "Driver::{name} looks like a write: writes are a separate capability (RFC 0002 §10)"
            );
        }
    }
}

/// The write capability lives in `src/writes/` only. Anywhere else a mention of `Writer` or of the feature must be
/// a `cfg` line (the one accessor on `Driver`, the worker's `write`, the loader's warning switch).
#[test]
fn the_writer_capability_exists_only_in_the_writes_module() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&root, &mut files);
    assert!(files.len() > 5, "the scan found only {} files", files.len());
    for f in files {
        if f.starts_with(root.join("writes")) {
            continue;
        }
        let code = code_of(&f);
        for bad in ["trait Writer", "struct Writer", "trait DriverWriter"] {
            assert!(!code.contains(bad), "{} defines {bad} outside src/writes/ (RFC 0002)", f.display());
        }
        for (i, line) in code.lines().enumerate() {
            if line.contains("feature = \"writes\"") {
                let l = line.trim();
                assert!(
                    l.starts_with("#[cfg(feature = \"writes\")]")
                        || l.starts_with("#[cfg(not(feature = \"writes\"))]")
                        || l.contains("cfg!(feature = \"writes\")"),
                    "{}:{}: the feature is named outside a cfg: {l}",
                    f.display(),
                    i + 1
                );
            }
        }
    }
}

/// A build without the feature has no `writes` module at all.
#[cfg(not(feature = "writes"))]
#[test]
fn a_build_without_the_feature_has_no_writes_module() {
    let lib = code_of(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs"));
    let at = lib.find("pub mod writes;").expect("lib.rs declares the module");
    assert!(lib[..at].trim_end().ends_with("#[cfg(feature = \"writes\")]"), "the module must sit behind the feature");
    let mut files = Vec::new();
    rust_files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
    // the closed reason list is always built, the pipeline is not
    assert!(opentag_core::reasons::is_reason("write.killswitch"));
}

/// `WriteFrame::unchecked_for_tests` builds a frame nobody approved: only tests may call it.
#[cfg(feature = "writes")]
#[test]
fn no_source_file_builds_an_unapproved_frame() {
    let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in ["crates", "drivers", "north"] {
        rust_files(&engine.join(dir), &mut files);
    }
    assert!(files.len() > 50, "the scan found only {} files", files.len());
    for f in files {
        let rel = f.strip_prefix(&engine).unwrap().to_string_lossy().replace('\\', "/");
        let in_tests = rel.contains("/tests/");
        let defines = rel == "crates/opentag-core/src/writes/mod.rs";
        // a `#[cfg(test)]` module of a src file is also a test: such a file may name it only below that marker
        let text = std::fs::read_to_string(&f).unwrap();
        let production = text.split("#[cfg(test)]").next().unwrap_or(&text);
        if !in_tests && !defines {
            assert!(
                !production.contains("unchecked_for_tests"),
                "{rel} builds an unapproved WriteFrame outside a test"
            );
        }
    }
}
