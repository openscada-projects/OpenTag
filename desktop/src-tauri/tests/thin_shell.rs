//! The windows and the tray draw what `opentag-desktop-core` knows. What they did themselves could only be tested with a
//! display, on each system.

use std::fs;
use std::path::Path;

/// What each file of the shell may not name, except the self-test, which has folders of its own and ends the process.
const NOT_HERE: [&str; 7] = ["std::fs", "std::net", "Command", "keyring", "ureq", "opentag_shared", "cfg("];

#[test]
fn the_shell_only_draws() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = 0;
    for file in fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        if name == "selftest.rs" {
            continue;
        }
        files += 1;
        let text = fs::read_to_string(&path).unwrap();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            // its tests, and the console window that Windows would open
            let allowed = line.starts_with("//") || line == "#[cfg(test)]" || line.starts_with("#![cfg_attr(");
            for word in NOT_HERE {
                assert!(allowed || !line.contains(word), "{name}:{}: `{word}` belongs in opentag-desktop-core", n + 1);
            }
        }
    }
    assert!(files >= 5, "the files of the shell are elsewhere");
}

/// Only the launcher may ask the app for something: the web UI of an engine is a page from another computer.
#[test]
fn a_page_of_an_engine_has_no_command() {
    let text = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities/default.json")).unwrap();
    let capability: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(capability["windows"], serde_json::json!(["launcher"]));
    assert!(capability.get("remote").is_none(), "no page from elsewhere");
    let events = ["core:event:allow-listen", "core:event:allow-unlisten"];
    assert_eq!(capability["permissions"], serde_json::json!(events));
}
