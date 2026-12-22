//! The `ads/addresses`, `ads/values` and `ads/frames` conformance vectors (tests/conformance/ads/).
//! `frames/requests.json` holds the bytes Beckhoff's own AdsLib sends; the driver's encoder must reproduce them exactly.
//! `frames/replies.json` holds what the pyads test server answers; the driver must read them.

use std::path::Path;

use opentag_core::config::DType;
use opentag_core::value::Value;
use opentag_driver_ads::address::{parse_ads_address, Target};
use opentag_driver_ads::codec::{self, AmsAddr, Answer, Request};
use opentag_driver_ads::value::{decode, raw_of_base, raw_of_dtype};
use serde_json::{json, Value as Json};

fn check(area: &str, file: &str, least: usize, run: impl Fn(&Json) -> Json) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/conformance/ads").join(area).join(file);
    let doc: Json = serde_json::from_str(&std::fs::read_to_string(&path).expect("vector file")).expect("json");
    assert_eq!(doc["format"], 1, "{file}: unknown format");
    assert!(doc["area"].as_str().unwrap().starts_with("ads/"));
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

fn hex(s: &str) -> Vec<u8> {
    assert!(s.len() % 2 == 0, "{s}");
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex")).collect()
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn address(input: &Json) -> Json {
    match parse_ads_address(input["address"].as_str().expect("address")) {
        Err(e) => json!({"error": e.reason.as_str()}),
        Ok(a) => {
            // the text opentag writes reads back as the same address
            // (the width of %MW10 is a hint for the data type and is not part of the text)
            let again = parse_ads_address(&a.text()).expect("round trip");
            assert_eq!(again.text(), a.text());
            assert_eq!(again.bit, a.bit);
            match &a.target {
                Target::Symbol { .. } => json!({"kind": "symbol", "text": a.text(), "bit": a.bit}),
                Target::Location { group, offset, width, length } => json!({
                    "kind": "location", "text": a.text(), "group": group, "offset": offset,
                    "width": width, "length": length, "bit": a.bit
                }),
            }
        }
    }
}

fn value_json(v: &Value) -> Json {
    match v {
        Value::Bool(b) => json!(b),
        Value::Int(i) => json!(i),
        Value::UInt(u) => json!(u),
        Value::Float(f) => json!(f),
        Value::Str(s) => json!(s),
        Value::List(_) => panic!("no lists"),
    }
}

#[test]
fn every_address_vector_matches() {
    check("addresses", "valid.json", 20, address);
    check("addresses", "invalid.json", 20, address);
}

#[test]
fn every_value_vector_matches() {
    check("values", "decode.json", 40, |input| {
        let bytes = hex(input["hex"].as_str().expect("hex"));
        let dtype = DType::parse(input["dtype"].as_str().expect("dtype")).expect("a dtype");
        let bit = input.get("bit").and_then(Json::as_u64).map(|b| b as u8);
        let source = input["source"].as_str().expect("source");
        let raw = match source.strip_prefix("type:") {
            Some(t) => raw_of_base(t.parse().expect("an ADS data type"), &bytes),
            // a bit of a byte at an index group address: the byte is a number
            None if dtype == DType::Bool && bit.is_some() => raw_of_dtype(DType::Uint8, &bytes),
            None => raw_of_dtype(dtype, &bytes),
        };
        match raw.and_then(|r| decode(&r, dtype, bit)) {
            Ok(v) => json!({"value": value_json(&v)}),
            Err(r) => json!({"quality": r.quality.as_str()}),
        }
    });
}

fn net(s: &str) -> codec::NetId {
    s.parse().expect("a NetId")
}

fn request_of(r: &Json) -> Request {
    match r["command"].as_u64().expect("command") {
        1 => Request::ReadDeviceInfo,
        4 => Request::ReadState,
        2 => Request::Read {
            group: r["group"].as_u64().unwrap() as u32,
            offset: r["offset"].as_u64().unwrap() as u32,
            length: r["length"].as_u64().unwrap() as u32,
        },
        6 => Request::AddDeviceNotification {
            group: r["group"].as_u64().unwrap() as u32,
            offset: r["offset"].as_u64().unwrap() as u32,
            length: r["length"].as_u64().unwrap() as u32,
            max_delay_ms: r["max_delay_ms"].as_u64().unwrap() as u32,
            cycle_ms: r["cycle_ms"].as_u64().unwrap() as u32,
        },
        7 => Request::DeleteDeviceNotification { handle: r["handle"].as_u64().unwrap() as u32 },
        other => panic!("command {other} is not one this driver sends"),
    }
}

/// Beckhoff's AdsLib sends these bytes: the encoder makes the same ones.
#[test]
fn the_encoder_reproduces_the_bytes_of_beckhoffs_client() {
    check("frames", "requests.json", 5, |input| {
        let target = AmsAddr {
            net_id: net(input["target_net_id"].as_str().unwrap()),
            port: input["target_port"].as_u64().unwrap() as u16,
        };
        let source = AmsAddr {
            net_id: net(input["source_net_id"].as_str().unwrap()),
            port: input["source_port"].as_u64().unwrap() as u16,
        };
        let frame = codec::encode_request(
            target,
            source,
            input["invoke_id"].as_u64().unwrap() as u32,
            &request_of(&input["request"]),
        );
        json!({"hex": to_hex(&frame)})
    });
}

/// What a second server answers is read as the server meant it.
#[test]
fn the_decoder_reads_the_replies_of_the_pyads_server() {
    check("frames", "replies.json", 5, |input| {
        let frame = hex(input["frame"].as_str().expect("frame"));
        let (reserved, length) = codec::tcp_header(frame[..6].try_into().unwrap(), 1 << 20).expect("a header");
        assert_eq!((reserved, length), (0, frame.len() - 6));
        let f = codec::decode_frame(&frame[6..]).expect("a frame");
        assert!(f.is_response());
        let request = request_of(&input["request"]);
        match codec::parse_answer(&request, &f).expect("an answer") {
            Answer::DeviceInfo(i) => {
                json!({"device_info": {"major": i.major, "minor": i.minor, "build": i.build, "name": i.name}})
            }
            Answer::State { ads, device } => json!({"state": {"ads": ads, "device": device}}),
            Answer::Read(d) => json!({"data": to_hex(&d)}),
            Answer::Handle(h) => json!({"handle": h}),
            Answer::Deleted => json!({"deleted": true}),
        }
    });
}
