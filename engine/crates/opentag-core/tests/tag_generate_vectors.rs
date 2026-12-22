//! The multiple-tag-generation vectors (TAG-09, `tests/conformance/tag_generate/`): a template in, the tags out.

use opentag_core::config::generate::generate;
use serde_json::Value;

#[test]
fn the_template_vectors_hold() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/conformance/tag_generate/templates.json");
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let vectors = doc["vectors"].as_array().unwrap();
    assert!(vectors.len() >= 10);
    for v in vectors {
        let name = v["name"].as_str().unwrap();
        match (generate(&v["template"]), v.get("error")) {
            (Ok(tags), None) => {
                let got: Vec<(String, String)> = tags
                    .iter()
                    .map(|t| (t["name"].as_str().unwrap().to_string(), t["address"].as_str().unwrap().to_string()))
                    .collect();
                let want: Vec<(String, String)> = v["tags"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| (p[0].as_str().unwrap().to_string(), p[1].as_str().unwrap().to_string()))
                    .collect();
                assert_eq!(got, want, "{name}");
                assert!(tags.iter().all(|t| t["dtype"] == v["template"]["dtype"]), "{name}");
            }
            (Err(e), Some(want)) => assert!(e.contains(want.as_str().unwrap()), "{name}: {e}"),
            (got, want) => panic!("{name}: got {got:?}, wanted {want:?}"),
        }
    }
}
