//! A write grant (RFC 0002 §4) exists only because an engineer wrote it in `project.json` (§14.2: no wildcard grants,
//! no grants created by an import). No production code builds or sets a `TagWrite` or a `DeviceWrites`: the importers
//! of the configuration API, the project editor, a driver or a north plugin that did would be creating grants. The one
//! place that parses them is `config/grants.rs` (serde), and the one place that sets a field of that name is a test.

use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "tests" || n == "target") {
                continue;
            }
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn no_production_code_creates_a_write_grant() {
    let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in ["crates", "drivers", "north"] {
        rust_files(&engine.join(dir), &mut files);
    }
    assert!(files.len() > 100, "the scan found only {} files", files.len());
    let patterns = ["write: Some(", "writes: Some(", "TagWrite {", "DeviceWrites {", ".write = Some", ".writes = Some"];
    for f in files {
        let rel = f.strip_prefix(&engine).unwrap().to_string_lossy().replace('\\', "/");
        if rel == "crates/opentag-core/src/config/grants.rs" {
            continue; // the schema itself
        }
        let text = std::fs::read_to_string(&f).unwrap();
        let production = text.split("#[cfg(test)]").next().unwrap_or(&text);
        for (n, line) in production.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            for p in patterns {
                // `writes: Some(write_service)` is the API option that carries the pipeline, not a grant
                if line.contains(p) && !line.contains("writes: Some(write_service") {
                    panic!("{rel}:{}: `{p}` in production code: a grant may only come from project.json", n + 1);
                }
            }
        }
    }
}
