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

/// With another name, identifier or code, the next installer puts the app beside the last one, and the app finds neither its engines
/// nor their passwords.
///
/// Release 1.0.1 was called `opencap-desktop`. The code is the one of its MSI, which Tauri made of that name. The published file
/// says it: `msiinfo export opencap-desktop_1.0.1_x64_en-US.msi Property`, the line `UpgradeCode`. Tauri would make another one of
/// the name of today, and no published file has that. A deb has no code: there the package names the one it takes the place of.
#[test]
fn a_new_version_takes_the_place_of_the_old_one() {
    let conf = json("tauri.conf.json");
    assert_eq!(conf["productName"], "opentag-desktop");
    assert_eq!(conf["identifier"], IDENTIFIER);
    assert_eq!(IDENTIFIER, "org.opentag.desktop");
    let bundle = &conf["bundle"];
    assert_eq!(bundle["windows"]["wix"]["upgradeCode"], "3842fbdd-e84f-5f05-94fa-39d36a45db95");
    // with both dpkg removes the old package; with `conflicts` alone it refuses the new one, with `replaces` alone it keeps both
    for relation in ["conflicts", "replaces"] {
        assert_eq!(bundle["linux"]["deb"][relation], serde_json::json!(["opencap-desktop"]), "{relation}");
    }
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
