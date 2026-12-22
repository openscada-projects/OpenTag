//! The `dnp3` conformance vectors (`tests/conformance/dnp3/`, format 1):
//! - `addresses/`: written by hand from the address grammar of `docs/drivers/dnp3/index.md` and the "Address
//!   Descriptions" of PTC's DNP Client driver help;
//! - `decode/`: response fragments an **opendnp3** 3.1.2 outstation sent, with the points expected from the values
//!   it was given (not from this codec's output).

use std::path::PathBuf;

use opentag_core::config::DType;
use opentag_dnp3::response::{parse_response, Measurement, PointValue};
use opentag_driver_dnp3::address::prefix;
use opentag_driver_dnp3::{parse_address, Attribute};
use serde_json::{json, Value as Json};

fn root(area: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/conformance/dnp3").join(area)
}

/// `(file/id, description, input, expected)` of every vector of an area.
fn vectors(area: &str) -> Vec<(String, String, Json, Json)> {
    let mut files: Vec<PathBuf> =
        std::fs::read_dir(root(area)).expect("vector directory").map(|e| e.expect("entry").path()).collect();
    files.sort();
    let mut out = Vec::new();
    for file in files.iter().filter(|f| f.extension().is_some_and(|x| x == "json")) {
        let doc: Json = serde_json::from_str(&std::fs::read_to_string(file).expect("read")).expect("json");
        assert_eq!(doc["format"], 1, "{file:?}");
        assert_eq!(doc["area"], format!("dnp3/{area}"), "{file:?}");
        let name = file.file_stem().expect("name").to_string_lossy().into_owned();
        for v in doc["vectors"].as_array().expect("vectors") {
            let id = format!("{name}/{}", v["id"].as_str().expect("id"));
            out.push((
                id,
                v["description"].as_str().expect("description").into(),
                v["input"].clone(),
                v["expected"].clone(),
            ));
        }
    }
    out
}

fn check(area: &str, at_least: usize, run: impl Fn(&Json) -> Json) {
    let all = vectors(area);
    assert!(all.len() >= at_least, "only {} vectors in {area}", all.len());
    let failures: Vec<String> = all
        .iter()
        .filter_map(|(id, description, input, expected)| {
            let got = run(input);
            (&got != expected).then(|| format!("{id}: {description}\n  expected {expected}\n  got      {got}"))
        })
        .collect();
    assert!(failures.is_empty(), "{} of {} vectors fail:\n{}", failures.len(), all.len(), failures.join("\n"));
}

#[test]
fn every_address_vector_matches() {
    check("addresses", 80, |input| {
        let dtype = DType::parse(input["dtype"].as_str().expect("dtype")).expect("a dtype");
        match parse_address(input["address"].as_str().expect("address"), dtype) {
            Err(e) => json!({"error": e.reason.as_str()}),
            Ok(a) => {
                let (attribute, mask) = match a.attribute {
                    Attribute::Value => ("value", None),
                    Attribute::Flags => ("flags", None),
                    Attribute::Time => ("time", None),
                    Attribute::Flag(m) => ("flag", Some(m)),
                };
                let mut out = json!({"point": prefix(a.kind), "index": a.index, "attribute": attribute});
                if let Some(m) = mask {
                    out["mask"] = json!(m);
                }
                out
            }
        }
    });
}

fn point(m: &Measurement) -> Json {
    let value = match m.value {
        PointValue::Binary(b) => json!(b),
        PointValue::DoubleBit(s) => json!(s),
        PointValue::Count(c) => json!(c),
        PointValue::Int(i) => json!(i),
        PointValue::Float(x) => json!(x),
    };
    let mut out = json!({
        "point": prefix(m.kind), "index": m.index, "value": value, "flags": m.flags,
        "object": format!("g{}v{}", m.group, m.variation),
    });
    if m.event {
        out["event"] = json!(true);
    }
    if let Some(t) = m.time {
        out["time_ms"] = json!(t.ms);
        if !t.synchronized {
            out["synchronized"] = json!(false);
        }
    }
    out
}

#[test]
fn every_decode_vector_matches() {
    check("decode", 8, |input| {
        let hex = input["fragment"].as_str().expect("fragment");
        let bytes: Vec<u8> =
            (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex")).collect();
        match parse_response(&bytes) {
            Err(e) => json!({"error": e.to_string()}),
            Ok(r) => json!({
                "function": r.function, "fir": r.fir, "fin": r.fin, "con": r.con, "uns": r.uns,
                "iin": r.iin.to_string(),
                "points": r.measurements.iter().map(point).collect::<Vec<_>>(),
            }),
        }
    });
}
