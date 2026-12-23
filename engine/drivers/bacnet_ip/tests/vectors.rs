//! The `bacnet_ip/addresses` and `bacnet_ip/quality` conformance vectors (tests/conformance/bacnet_ip/).

use std::path::Path;

use opentag_bacnet::{BacValue, BitString};
use opentag_core::config::DType;
use opentag_driver_bacnet_ip::decode::{error_quality, quality, Flags};
use opentag_driver_bacnet_ip::parse_bacnet_address;
use serde_json::{json, Value as Json};

fn check(area: &str, file: &str, least: usize, run: impl Fn(&Json) -> Json) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/conformance/bacnet_ip").join(area).join(file);
    let doc: Json = serde_json::from_str(&std::fs::read_to_string(&path).expect("vector file")).expect("json");
    assert_eq!(doc["format"], 1, "{file}: unknown format");
    assert_eq!(doc["area"], format!("bacnet_ip/{area}"));
    let vectors = doc["vectors"].as_array().expect("vectors");
    assert!(vectors.len() >= least, "{file}: only {} vectors", vectors.len());
    let failures: Vec<String> = vectors
        .iter()
        .filter_map(|v| {
            let got = run(&v["input"]);
            (got != v["expected"]).then(|| {
                format!("{file}/{}: {}\n  expected {}\n  got      {got}", v["id"], v["description"], v["expected"])
            })
        })
        .collect();
    assert!(failures.is_empty(), "{} vectors fail:\n{}", failures.len(), failures.join("\n"));
}

fn address(input: &Json) -> Json {
    let dtype = input["dtype"].as_str().map(|d| DType::parse(d).expect("a dtype"));
    match parse_bacnet_address(input["address"].as_str().expect("address"), dtype) {
        Err(e) => json!({"error": e.reason.as_str()}),
        Ok(a) => {
            // the text opentag writes reads back as the same address
            assert_eq!(parse_bacnet_address(&a.text(), dtype).expect("round trip"), a);
            json!({
                "object_type": a.object.object_type,
                "instance": a.object.instance,
                "property": a.property,
                "index": a.index,
                "cov": a.cov,
                "text": a.text(),
            })
        }
    }
}

#[test]
fn every_address_vector_matches() {
    check("addresses", "valid.json", 25, address);
    check("addresses", "invalid.json", 20, address);
}

#[test]
fn every_quality_vector_matches() {
    check("quality", "present_value.json", 15, |input| {
        let flags = input["status_flags"].as_str().and_then(|s| {
            let bits: Vec<bool> = s.chars().map(|c| c == '1').collect();
            Flags::of(&[BacValue::Bits(BitString::from_bools(&bits))])
        });
        let reliability = input["reliability"].as_u64().map(|r| r as u32);
        json!({"quality": quality(flags, reliability).as_str()})
    });
    check("quality", "errors.json", 8, |input| {
        let number = |k: &str| input[k].as_u64().expect("number") as u32;
        json!({"quality": error_quality(number("error_class"), number("error_code")).as_str()})
    });
}
