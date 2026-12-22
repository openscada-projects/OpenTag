//! A merge that was committed with its conflict markers left in (README.md reached `main` that way, D-172)
//! must fail CI. Every text file in the repository is checked for a line that starts with the marker of
//! "ours" or "theirs" followed by a space.

use std::path::{Path, PathBuf};

const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules", "dist", "site", ".venv"];
const TEXT: &[&str] = &[
    "rs", "toml", "md", "json", "yaml", "yml", "txt", "html", "css", "js", "ts", "tsx", "proto", "sh", "ps1", "cfg",
    "lock", "csv", "svg", "wxs",
];

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            if !SKIP_DIRS.contains(&name.as_str()) {
                files(&p, out);
            }
        } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| TEXT.contains(&x)) {
            out.push(p);
        }
    }
}

/// The marker lines of a conflict, built here so that this file does not contain one itself.
fn markers() -> [String; 2] {
    [format!("{} ", "<".repeat(7)), format!("{} ", ">".repeat(7))]
}

fn offending(text: &str) -> Vec<usize> {
    let m = markers();
    text.lines().enumerate().filter(|(_, l)| m.iter().any(|m| l.starts_with(m.as_str()))).map(|(i, _)| i + 1).collect()
}

#[test]
fn the_detector_sees_a_conflict() {
    let [open, close] = markers();
    assert_eq!(offending(&format!("a\n{open}HEAD\nb\n=======\nc\n{close}origin/main\n")), vec![2, 6]);
    assert!(offending("a <<<<<<< not at the start\n<<<<<<<no space\n").is_empty());
}

#[test]
fn no_file_in_the_repository_has_a_conflict_marker() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut all = Vec::new();
    files(&root, &mut all);
    assert!(all.len() > 100, "found only {} files: is the walk rooted at the repository?", all.len());
    let mut bad = Vec::new();
    for f in all {
        if let Ok(text) = std::fs::read_to_string(&f) {
            for line in offending(&text) {
                bad.push(format!("{}:{line}", f.strip_prefix(&root).unwrap_or(&f).display()));
            }
        }
    }
    assert!(bad.is_empty(), "conflict markers left in: {bad:?}");
}
