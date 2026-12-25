//! The driver registry lists exactly the driver crates compiled into this build (#67), and a driver is added everywhere it
//! has to be: these tests name the place that was forgotten. Run once with the default features and once with
//! `--no-default-features`.

use std::collections::BTreeSet;
use std::path::Path;

use opentag_core::config::{Device, KNOWN_DRIVERS};
use opentag_drivers::{catalogue, compiled_in, create_driver, discovery, DRIVERS};

/// `driver-*` features Cargo enabled for this build (see build.rs).
fn enabled_features() -> BTreeSet<&'static str> {
    env!("OPENTAG_DRIVER_FEATURES").split(',').filter(|f| !f.is_empty()).collect()
}

/// A text of the repository, with the line ends it has there: Git may write others on Windows.
fn repo(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).replace("\r\n", "\n")
}

/// The `driver-*` features a manifest declares and the ones in its `default` list.
fn manifest_features(manifest: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let text = repo(manifest);
    let section = text.split("[features]").nth(1).expect("[features] section");
    let section = section.split("\n[").next().unwrap();
    let declared = section
        .lines()
        .filter_map(|l| l.trim().strip_prefix("driver-").and_then(|r| r.split_once('=')))
        .map(|(name, _)| format!("driver-{}", name.trim()))
        .collect();
    let default = section.split("default").nth(1).expect("default feature").split(']').next().unwrap();
    let default = default.split('"').filter(|f| f.starts_with("driver-")).map(str::to_owned).collect();
    (declared, default)
}

fn device(driver: &str) -> Device {
    Device::new("SITE/PLC", "SITE", "PLC", driver, "192.0.2.10", 502, vec![])
}

#[test]
fn the_registry_lists_exactly_the_compiled_in_features() {
    let compiled: BTreeSet<&str> = DRIVERS.iter().filter(|e| e.create.is_some()).map(|e| e.feature).collect();
    assert_eq!(compiled, enabled_features());
    let names: Vec<&str> = DRIVERS.iter().filter(|e| enabled_features().contains(e.feature)).map(|e| e.name).collect();
    assert_eq!(compiled_in(), names);
}

#[test]
fn the_registry_and_the_driver_table_name_the_same_drivers() {
    let mut crates: Vec<&str> = DRIVERS.iter().map(|e| e.name).collect();
    let mut rows = KNOWN_DRIVERS.to_vec();
    crates.sort_unstable();
    rows.sort_unstable();
    assert_eq!(crates, rows, "opentag-drivers/src/lib.rs against opentag-core/src/config/drivers.rs");
}

#[test]
fn every_driver_is_a_default_feature_of_the_registry_and_of_the_engine() {
    let table: BTreeSet<String> = DRIVERS.iter().map(|e| e.feature.to_owned()).collect();
    assert_eq!(table.len(), DRIVERS.len(), "one entry per feature");
    for manifest in ["engine/crates/opentag-drivers/Cargo.toml", "engine/crates/opentag-engine/Cargo.toml"] {
        let (declared, default) = manifest_features(manifest);
        assert_eq!(declared, table, "[features] of {manifest} against the registry");
        assert_eq!(default, table, "`default` of {manifest}: every driver that exists");
    }
    for e in DRIVERS {
        assert_eq!(e.feature, format!("driver-{}", e.name.replace('_', "-")), "feature naming");
    }
}

/// A driver's page, and the three lists a user finds it in.
#[test]
fn every_driver_is_in_the_docs() {
    let (readme, index, nav) = (repo("README.md"), repo("docs/drivers/index.md"), repo("mkdocs.yml"));
    for name in KNOWN_DRIVERS {
        let page = format!("{}/index.md", name.replace('_', "-"));
        assert!(!repo(&format!("docs/drivers/{page}")).is_empty());
        assert!(nav.contains(&format!(" drivers/{page}\n")), "mkdocs.yml: no entry for drivers/{page}");
        assert!(index.contains(&format!("]({page})")), "docs/drivers/index.md: no link to {page}");
        assert!(readme.contains(&format!("\n| `{name}` |")), "README.md: no row for {name}");
    }
}

#[test]
fn a_driver_whose_feature_is_off_is_reported_not_compiled_in() {
    for e in DRIVERS {
        let res = create_driver(&device(e.name));
        let err = res.as_ref().err().cloned().unwrap_or_default();
        if e.create.is_some() {
            assert!(!err.contains("not compiled in"), "{}: {err}", e.name);
        } else {
            assert_eq!(err, format!("driver '{}' is not compiled in (build with Cargo feature {})", e.name, e.feature));
        }
    }
    assert_eq!(create_driver(&device("nope")).err().unwrap(), "unknown driver 'nope'");
}

#[test]
fn only_ab_logix_and_enip_can_look_for_devices() {
    let searching: Vec<&str> = DRIVERS.iter().map(|e| e.name).filter(|name| discovery(name).is_some()).collect();
    let expected: &[&str] = if enabled_features().contains("driver-ab-logix") { &["ab_logix", "enip"] } else { &[] };
    assert_eq!(searching, expected);
    assert!(discovery("nope").is_none());
    let promised = catalogue().iter().filter(|entry| entry["supports_discovery"] == true).map(|entry| &entry["name"]);
    assert!(promised.eq(expected), "the catalogue says the same");
    if let (Some(logix), Some(enip)) = (discovery("ab_logix"), discovery("enip")) {
        assert!(std::ptr::eq(logix, enip), "both ask the same question");
    }
}
