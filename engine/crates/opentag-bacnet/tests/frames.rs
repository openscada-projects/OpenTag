//! The `bacnet_ip/frames` conformance vectors: datagrams captured from another implementation (bacpypes3), so
//! these tests do not check the codec against itself.

use std::path::Path;

use opentag_bacnet::apdu::{self, Apdu};
use opentag_bacnet::names::object_type_of;
use opentag_bacnet::segment::{Reassembly, Step};
use opentag_bacnet::service::{self, CovNotification, IAm, PropertyRef, PropertyValue, ReadResult, ReadSpec, Request};
use opentag_bacnet::{bvlc, guard, npdu, BacValue, ObjectId};
use serde_json::{json, Value as Json};

fn vectors(file: &str) -> Vec<Json> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/conformance/bacnet_ip/frames").join(file);
    let doc: Json = serde_json::from_str(&std::fs::read_to_string(&path).expect("vector file")).expect("json");
    assert_eq!(doc["format"], 1, "{file}: unknown format");
    assert_eq!(doc["area"], "bacnet_ip/frames");
    doc["vectors"].as_array().expect("vectors").clone()
}

fn hex(v: &Json) -> Vec<u8> {
    let s = v.as_str().expect("hex");
    assert_eq!(s.len() % 2, 0, "{s}");
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex")).collect()
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn object(v: &Json) -> ObjectId {
    let (t, i) = v.as_str().expect("object").split_once(':').expect("TYPE:instance");
    ObjectId::new(object_type_of(t).expect("type"), i.parse().expect("instance"))
}

fn number(v: &Json) -> u32 {
    u32::try_from(v.as_u64().expect("number")).expect("u32")
}

/// The APDU of a datagram.
fn payload(datagram: &[u8]) -> &[u8] {
    let link = bvlc::parse(datagram).expect("BVLC");
    npdu::parse(link.npdu().expect("NPDU")).expect("NPDU").apdu
}

fn request_of(v: &Json) -> Option<Request> {
    Some(match v["type"].as_str().expect("type") {
        "read_property" => Request::ReadProperty {
            object: object(&v["object"]),
            property: PropertyRef { property: number(&v["property"]), index: v["index"].as_u64().map(|i| i as u32) },
        },
        "read_property_multiple" => Request::ReadPropertyMultiple(
            v["specs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| ReadSpec {
                    object: object(&s["object"]),
                    properties: s["properties"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|p| PropertyRef::new(number(p)))
                        .collect(),
                })
                .collect(),
        ),
        "subscribe_cov" => Request::SubscribeCov {
            process: number(&v["process"]),
            object: object(&v["object"]),
            lifetime: v["lifetime"].as_u64().map(|l| l as u32),
        },
        "who_is" => return None,
        other => panic!("{other}"),
    })
}

#[test]
fn requests_are_encoded_as_another_client_encodes_them() {
    for v in vectors("requests.json") {
        let id = v["id"].as_str().unwrap();
        let request = &v["input"]["request"];
        let theirs = hex(&v["input"]["datagram"]);
        let (service, data) = match request_of(request) {
            Some(r) => {
                // their datagram decodes to the same request
                let parsed = apdu::parse(payload(&theirs)).unwrap();
                assert_eq!(Request::decode(&parsed).unwrap(), r, "{id}: decode");
                // and ours is theirs but for the max-segments code and the invoke id
                let ours = bvlc::frame(0x0A, &npdu::encode(None, None, true, &r.apdu(1, 1476, true)));
                assert_eq!(ours.len(), theirs.len(), "{id}");
                assert_eq!(ours[..7], theirs[..7], "{id}: BVLC, NPDU and PDU type");
                assert_eq!(ours[9..], theirs[9..], "{id}: service and data");
                guard::check_read_only(&ours).unwrap();
                (r.service(), r.encode())
            }
            None => {
                let range = request["low"].as_u64().map(|l| (l as u32, number(&request["high"])));
                let data = service::who_is(range);
                let ours = bvlc::frame(
                    0x0A,
                    &npdu::encode(None, None, false, &apdu::unconfirmed(service::unconfirmed::WHO_IS, &data)),
                );
                assert_eq!(to_hex(&ours), v["input"]["datagram"].as_str().unwrap(), "{id}");
                assert_eq!(service::parse_who_is(&data).unwrap(), range, "{id}");
                guard::check_read_only(&ours).unwrap();
                (service::unconfirmed::WHO_IS, data)
            }
        };
        assert_eq!(json!({"service": service, "data": to_hex(&data)}), v["expected"], "{id}");
    }
}

fn value(v: &BacValue) -> Json {
    match v {
        BacValue::Real(f) => json!({"real": f}),
        BacValue::Unsigned(u) => json!({"uint": u}),
        BacValue::Enumerated(e) => json!({"enum": e}),
        BacValue::Bits(b) => json!({"bits": b.text()}),
        BacValue::ObjectId(o) => json!({"object": o.label()}),
        BacValue::Text(s) => json!({"text": s}),
        other => panic!("{other:?}"),
    }
}

fn result(r: &ReadResult) -> Json {
    let mut out = json!({"object": r.object.label(), "property": r.property.property, "index": r.property.index});
    match &r.value {
        PropertyValue::Values(v) => out["values"] = v.iter().map(value).collect(),
        PropertyValue::Error { class, code } => out["error"] = json!([class, code]),
    }
    out
}

fn results(service: u8, data: &[u8]) -> Vec<Json> {
    match service {
        12 => vec![result(&service::parse_read_property_ack(data).unwrap())],
        14 => service::parse_read_property_multiple_ack(data).unwrap().iter().map(result).collect(),
        other => panic!("service {other}"),
    }
}

fn describe(datagram: &[u8]) -> Json {
    match apdu::parse(payload(datagram)).expect("APDU") {
        Apdu::ComplexAck { invoke, segment: None, service, data } => {
            json!({"pdu": "complex_ack", "invoke": invoke, "service": service, "results": results(service, data)})
        }
        Apdu::Error { invoke, service, class, code } => {
            json!({"pdu": "error", "invoke": invoke, "service": service, "error": [class, code]})
        }
        Apdu::SimpleAck { invoke, service } => json!({"pdu": "simple_ack", "invoke": invoke, "service": service}),
        Apdu::Unconfirmed { service: 0, data } => {
            let a = IAm::parse(data).unwrap();
            assert_eq!(a.encode(), data);
            json!({"pdu": "i_am", "device": a.device.label(), "max_apdu": a.max_apdu, "segmentation": a.segmentation,
                   "vendor": a.vendor})
        }
        Apdu::Unconfirmed { service: 2, data } => {
            let n = CovNotification::parse(data).unwrap();
            assert_eq!(n.encode(), data);
            let values: Vec<Json> = n
                .values
                .iter()
                .map(|(p, v)| json!({"property": p.property, "values": v.iter().map(value).collect::<Vec<_>>()}))
                .collect();
            json!({"pdu": "cov", "process": n.process, "device": n.device.label(), "object": n.object.label(),
                   "remaining": n.remaining, "values": values})
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn replies_decode_to_what_the_device_was_given() {
    let all = vectors("replies.json");
    assert!(all.len() >= 12);
    for v in all {
        assert_eq!(describe(&hex(&v["input"]["datagram"])), v["expected"], "{}", v["id"]);
    }
}

#[test]
fn a_segmented_reply_is_reassembled() {
    for v in vectors("segmented.json") {
        let datagrams: Vec<Vec<u8>> = v["input"]["datagrams"].as_array().unwrap().iter().map(hex).collect();
        let mut state: Option<Reassembly> = None;
        let mut done = None;
        let mut acks = Vec::new();
        for d in &datagrams {
            let Apdu::ComplexAck { segment: Some(segment), service, data, .. } = apdu::parse(payload(d)).unwrap()
            else {
                panic!("not a segment")
            };
            let step = match &mut state {
                None => {
                    let (r, step) = Reassembly::start(segment, data).unwrap();
                    state = Some(r);
                    step
                }
                Some(r) => r.push(segment, data).unwrap(),
            };
            match step {
                Step::Wait => {}
                Step::Send(a) => acks.push(a.sequence),
                Step::Done(a, all) => {
                    acks.push(a.sequence);
                    done = Some((service, all));
                }
            }
        }
        let (service, data) = done.expect("the last segment completes the reply");
        assert_eq!(acks, [0, 2, 4, 6, 7], "one ack for the first segment, then one per window of 2");
        let got = json!({"segments": state.unwrap().segments, "window": 2, "results": results(service, &data)});
        assert_eq!(got, v["expected"], "{}", v["id"]);
    }
}

/// Every vector datagram, truncated anywhere and with bytes changed, is refused or decoded: never a panic.
#[test]
fn damaged_datagrams_never_panic() {
    let mut frames: Vec<Vec<u8>> = vectors("replies.json").iter().map(|v| hex(&v["input"]["datagram"])).collect();
    frames.extend(vectors("requests.json").iter().map(|v| hex(&v["input"]["datagram"])));
    frames.extend(vectors("segmented.json")[0]["input"]["datagrams"].as_array().unwrap().iter().map(hex));
    let decode = |d: &[u8]| {
        let Ok(link) = bvlc::parse(d) else { return };
        let Some(Ok(n)) = link.npdu().map(npdu::parse) else { return };
        let Ok(a) = apdu::parse(n.apdu) else { return };
        match a {
            Apdu::ComplexAck { data, .. } => {
                let _ = service::parse_read_property_ack(data);
                let _ = service::parse_read_property_multiple_ack(data);
            }
            Apdu::Unconfirmed { data, .. } => {
                let _ = IAm::parse(data);
                let _ = CovNotification::parse(data);
                let _ = service::parse_who_is(data);
            }
            ref r @ Apdu::ConfirmedRequest { .. } => {
                let _ = Request::decode(r);
            }
            _ => {}
        }
        let _ = guard::check_read_only(d);
    };
    for frame in &frames {
        for cut in 0..frame.len() {
            decode(&frame[..cut]);
        }
        for at in 0..frame.len() {
            for flip in [0x01, 0x08, 0x40, 0x80, 0xFF] {
                let mut d = frame.clone();
                d[at] ^= flip;
                decode(&d);
            }
        }
    }
}
