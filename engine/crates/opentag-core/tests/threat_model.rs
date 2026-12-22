//! The threat model of the PLC writes (`docs/plan/writes-threat-model.md`) names the tests that hold each of its rows, as
//! `file::test` with the file from `engine/`. A row whose test was renamed or removed would claim a protection that nothing
//! checks any more, so every name is looked up here.

mod common;

use common::repo;

#[test]
fn every_test_the_threat_model_names_exists() {
    let document = std::fs::read_to_string(repo("docs/plan/writes-threat-model.md")).expect("the threat model");
    // the odd parts are what stands between two backticks
    let quoted = document.split('`').skip(1).step_by(2);
    let named: Vec<(&str, &str)> =
        quoted.filter_map(|q| q.split_once(".rs::").map(|(file, test)| (file, test))).collect();
    assert!(named.len() > 150, "only {} tests found: did the form of the document change?", named.len());
    let gone: Vec<String> = named
        .into_iter()
        .filter(|(file, test)| {
            let source = std::fs::read_to_string(repo(&format!("engine/{file}.rs"))).unwrap_or_default();
            !source.contains(&format!("fn {test}("))
        })
        .map(|(file, test)| format!("{file}.rs::{test}"))
        .collect();
    assert!(gone.is_empty(), "docs/plan/writes-threat-model.md names tests that are not there:\n{}", gone.join("\n"));
}
