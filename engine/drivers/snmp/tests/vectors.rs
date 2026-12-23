//! The `snmp/addresses`, `snmp/values` and `snmp/frames` conformance vectors (tests/conformance/snmp/).

use std::path::Path;

use opentag_core::config::DType;
use opentag_core::value::Value;
use opentag_driver_snmp::conn::parse_reply;
use opentag_driver_snmp::{decode, parse_snmp_address, Raw};
use serde_json::{json, Value as Json};

fn check(area: &str, file: &str, least: usize, run: impl Fn(&Json) -> Json) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/conformance/snmp").join(area).join(file);
    let doc: Json = serde_json::from_str(&std::fs::read_to_string(&path).expect("vector file")).expect("json");
    assert_eq!(doc["format"], 1, "{file}: unknown format");
    assert!(doc["area"].as_str().unwrap().starts_with("snmp/"));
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
    match parse_snmp_address(input["address"].as_str().expect("address")) {
        Err(e) => json!({"error": e.reason.as_str()}),
        Ok(a) => {
            // the text opentag writes reads back as the same address
            assert_eq!(parse_snmp_address(&a.text()).expect("round trip"), a);
            json!({"text": a.text(), "next": a.next})
        }
    }
}

fn hex(s: &str) -> Vec<u8> {
    assert!(s.len() % 2 == 0, "{s}");
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex")).collect()
}

fn dotted(s: &str) -> Vec<u32> {
    s.split('.').map(|p| p.parse().expect("arc")).collect()
}

/// A vector's value, as the driver holds it.
fn raw(v: &Json) -> Raw {
    let n = || v["value"].as_i64().expect("number");
    let u = || v["value"].as_u64().expect("number");
    match v["type"].as_str().expect("type") {
        "Integer" => Raw::Integer(n()),
        "Counter32" => Raw::Counter32(u() as u32),
        "Gauge32" => Raw::Gauge32(u() as u32),
        "TimeTicks" => Raw::TimeTicks(u() as u32),
        "Counter64" => Raw::Counter64(u()),
        "Octets" => Raw::Octets(
            v["text"].as_str().map_or_else(|| hex(v["hex"].as_str().expect("text or hex")), |t| t.as_bytes().to_vec()),
        ),
        "IpAddress" => match &v["value"] {
            Json::String(s) => {
                Raw::IpAddress(s.split('.').map(|p| p.parse().unwrap()).collect::<Vec<u8>>().try_into().unwrap())
            }
            list => Raw::IpAddress(
                list.as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_u64().unwrap() as u8)
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap(),
            ),
        },
        "Oid" => Raw::Oid(match &v["value"] {
            Json::String(s) => dotted(s),
            list => list.as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as u32).collect(),
        }),
        "Opaque" => Raw::Opaque(hex(v["hex"].as_str().expect("hex"))),
        "Null" => Raw::Null,
        "NoSuchObject" => Raw::NoSuchObject,
        "NoSuchInstance" => Raw::NoSuchInstance,
        "EndOfMibView" => Raw::EndOfMibView,
        other => panic!("unknown type {other}"),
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
    check("addresses", "valid.json", 15, address);
    check("addresses", "invalid.json", 15, address);
}

#[test]
fn every_value_vector_matches() {
    check("values", "decode.json", 35, |input| {
        let dtype = DType::parse(input["dtype"].as_str().expect("dtype")).expect("a dtype");
        match decode(&raw(&input["raw"]), dtype) {
            Ok(v) => json!({"value": value_json(&v)}),
            Err(r) => json!({"quality": r.quality.as_str()}),
        }
    });
}

/// What net-snmp's agent sent decodes to what net-snmp's tools printed: the codec of `snmp2` against a second stack.
#[test]
fn every_frame_vector_matches() {
    check("frames", "replies.json", 8, |input| {
        let reply = parse_reply(&hex(input["datagram"].as_str().expect("datagram"))).expect("a reply");
        let varbinds = if reply.error_status == 0 {
            Json::Array(
                reply
                    .varbinds
                    .iter()
                    .map(|(oid, raw)| {
                        let oid = oid.iter().map(u32::to_string).collect::<Vec<_>>().join(".");
                        let (t, extra) = match raw {
                            Raw::Integer(i) => ("Integer", json!({"value": i})),
                            Raw::Counter32(n) => ("Counter32", json!({"value": n})),
                            Raw::Gauge32(n) => ("Gauge32", json!({"value": n})),
                            Raw::TimeTicks(n) => ("TimeTicks", json!({"value": n})),
                            Raw::Counter64(n) => ("Counter64", json!({"value": n})),
                            Raw::Octets(b) => ("Octets", json!({"text": String::from_utf8_lossy(b)})),
                            Raw::IpAddress(a) => {
                                ("IpAddress", json!({"value": format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])}))
                            }
                            Raw::Oid(o) => {
                                ("Oid", json!({"value": o.iter().map(u32::to_string).collect::<Vec<_>>().join(".")}))
                            }
                            Raw::NoSuchObject => ("NoSuchObject", json!({})),
                            Raw::NoSuchInstance => ("NoSuchInstance", json!({})),
                            Raw::EndOfMibView => ("EndOfMibView", json!({})),
                            other => panic!("unexpected {other:?}"),
                        };
                        let mut o = json!({"type": t, "oid": oid});
                        o.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
                        o
                    })
                    .collect(),
            )
        } else {
            Json::Null
        };
        json!({"error_status": reply.error_status, "error_index": reply.error_index, "varbinds": varbinds})
    });
}

/// What net-snmp's `snmptrap` and `snmpinform` sent parses to the bindings they were given, with a v1 trap translated to the
/// v2 form of RFC 3584 (D-500): the receiver against a second stack's sender.
#[test]
fn every_notification_vector_matches() {
    use opentag_driver_snmp::trap::{parse, Kind};
    check("frames", "notifications.json", 4, |input| {
        let n = parse(&hex(input["datagram"].as_str().expect("datagram"))).expect("a notification");
        let varbinds: Vec<Json> = n
            .varbinds
            .iter()
            .map(|(oid, raw)| {
                let oid = oid.iter().map(u32::to_string).collect::<Vec<_>>().join(".");
                let (t, extra) = match raw {
                    Raw::Integer(i) => ("Integer", json!({"value": i})),
                    Raw::Gauge32(n) => ("Gauge32", json!({"value": n})),
                    Raw::TimeTicks(n) => ("TimeTicks", json!({"value": n})),
                    Raw::Octets(b) => ("Octets", json!({"text": String::from_utf8_lossy(b)})),
                    Raw::IpAddress(a) => {
                        ("IpAddress", json!({"value": format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])}))
                    }
                    Raw::Oid(o) => {
                        ("Oid", json!({"value": o.iter().map(u32::to_string).collect::<Vec<_>>().join(".")}))
                    }
                    other => panic!("unexpected {other:?}"),
                };
                let mut o = json!({"type": t, "oid": oid});
                o.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
                o
            })
            .collect();
        json!({
            "kind": if n.kind == Kind::Inform { "inform" } else { "trap" },
            "version": n.version,
            "community": String::from_utf8_lossy(&n.community),
            "request_id": n.request_id,
            "varbinds": varbinds,
        })
    });
}
