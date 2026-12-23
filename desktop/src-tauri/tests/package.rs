//! What an installer that was given away has fixed, and what has to be the same in two places.

use std::fs;
use std::path::Path;

use opentag_desktop_core::{ENGINE_PROGRAM, IDENTIFIER};
use serde_json::Value;

fn text(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn json(file: &str) -> Value {
    serde_json::from_str(&text(file)).unwrap()
}

/// With another name, identifier or code, the next MSI is installed beside the last one, and the app finds neither its engines nor
/// their passwords. The code is the one Tauri made up for release 1.0.1.
#[test]
fn a_new_version_takes_the_place_of_the_old_one() {
    let conf = json("tauri.conf.json");
    assert_eq!(conf["productName"], "opentag-desktop");
    assert_eq!(conf["identifier"], IDENTIFIER);
    assert_eq!(IDENTIFIER, "org.opentag.desktop");
    assert_eq!(conf["bundle"]["windows"]["wix"]["upgradeCode"], "8d8f1714-93f7-5d76-bac3-57e226ba69f0");
}

/// The app and its engine are installed and tested together (docs/release.md).
#[test]
fn the_app_has_the_version_of_the_engine() {
    let engine = text("../../engine/Cargo.toml");
    let version = engine.lines().find_map(|line| line.strip_prefix("version = \"")?.split('"').next());
    assert_eq!(version, Some(env!("CARGO_PKG_VERSION")), "set the version in desktop/Cargo.toml as well");
    assert!(json("tauri.conf.json").get("version").is_none(), "Tauri takes it from Cargo.toml");
}

#[test]
fn the_app_looks_for_the_engine_where_the_installer_puts_it() {
    let bundled = &json("tauri.engine.conf.json")["bundle"]["externalBin"];
    assert_eq!(*bundled, serde_json::json!([format!("binaries/{ENGINE_PROGRAM}")]));
}
