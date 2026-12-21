//! A stream's script `file` (RFC 0006 section 9.3): read from the project directory only, and part of the revision.

use opentag_core::config::streams::{read_script_file, resolve_script_file, MAX_SCRIPT_FILE_BYTES};
use opentag_core::config::{config_revision, script_files};

fn project(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("opentag-script-files-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("cfg/scripts/sub")).unwrap();
    d
}

#[test]
fn a_script_file_is_read_and_a_path_that_leaves_the_project_is_refused() {
    let d = project("read");
    let cfg = d.join("cfg");
    std::fs::write(cfg.join("scripts/a.js"), "\u{feff}export default () => 1").unwrap();
    std::fs::write(cfg.join("scripts/sub/b.js"), "export default () => 2").unwrap();
    std::fs::write(d.join("secret.js"), "export default () => 'secret'").unwrap();
    assert_eq!(read_script_file(&cfg, "scripts/a.js").unwrap(), "export default () => 1", "a BOM is dropped");
    assert!(read_script_file(&cfg, "scripts/sub/b.js").is_ok(), "a sub-directory of scripts is inside the project");
    for (file, why) in [
        ("../secret.js", "relative path"),
        ("scripts/../../secret.js", "relative path"),
        ("/etc/passwd", "relative path"),
        ("scripts\\a.js", "relative path"),
        ("C:/x.js", "relative path"),
        ("secret.js", "scripts/<name>.js"),
        ("scripts/a.txt", "scripts/<name>.js"),
        ("scripts/nope.js", "does not exist"),
    ] {
        let e = resolve_script_file(&cfg, file).unwrap_err();
        assert!(e.contains(why), "{file}: {e}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(d.join("secret.js"), cfg.join("scripts/out.js")).unwrap();
        std::os::unix::fs::symlink(&d, cfg.join("scripts/up")).unwrap();
        std::os::unix::fs::symlink(cfg.join("scripts/a.js"), cfg.join("scripts/same.js")).unwrap();
        for file in ["scripts/out.js", "scripts/up/secret.js"] {
            let e = resolve_script_file(&cfg, file).unwrap_err();
            assert!(e.contains("outside the project"), "{file}: {e}");
        }
        assert!(read_script_file(&cfg, "scripts/same.js").is_ok(), "a link inside the project is fine");
    }
    std::fs::write(cfg.join("scripts/big.js"), vec![b' '; MAX_SCRIPT_FILE_BYTES as usize + 1]).unwrap();
    assert!(read_script_file(&cfg, "scripts/big.js").unwrap_err().contains("larger than"));
    std::fs::write(cfg.join("scripts/bin.js"), [0xff, 0xfe, 0x00]).unwrap();
    assert!(read_script_file(&cfg, "scripts/bin.js").unwrap_err().contains("UTF-8"));
    std::fs::write(cfg.join("scripts/blank.js"), " \n").unwrap();
    assert!(read_script_file(&cfg, "scripts/blank.js").unwrap_err().contains("empty"));
}

#[test]
fn the_revision_covers_the_script_files_and_is_unchanged_without_them() {
    let d = project("revision");
    let cfg = d.join("cfg");
    std::fs::write(cfg.join("project.json"), r#"{"version":2,"channels":[]}"#).unwrap();
    std::fs::write(cfg.join("node.yaml"), "instance: t\n").unwrap();
    std::fs::remove_dir_all(cfg.join("scripts")).unwrap();
    let plain = config_revision(&cfg);
    std::fs::create_dir_all(cfg.join("scripts")).unwrap();
    assert_eq!(config_revision(&cfg), plain, "an empty scripts directory changes nothing");
    assert!(script_files(&cfg).is_empty());
    std::fs::write(cfg.join("scripts/a.js"), "one").unwrap();
    let one = config_revision(&cfg);
    assert_ne!(one, plain);
    assert_eq!(script_files(&cfg), ["scripts/a.js"]);
    // the cache does not trust a file written a moment ago, so a change is seen at once
    std::fs::write(cfg.join("scripts/a.js"), "two").unwrap();
    assert_ne!(config_revision(&cfg), one);
    std::fs::create_dir_all(cfg.join("scripts/sub")).unwrap();
    std::fs::write(cfg.join("scripts/not-a-script.txt"), "x").unwrap();
    std::fs::write(cfg.join("scripts/sub/b.js"), "x").unwrap();
    assert_eq!(script_files(&cfg), ["scripts/a.js", "scripts/sub/b.js"]);
}
