//! KEPServerEX array tags in the importers (D-508): the array data types by name and code, the dimensions in each
//! driver family's address syntax, the refusals with their reasons, the CSV both ways and a merge of a second
//! import. The exports are invented (documentation addresses, made-up names).

use std::path::PathBuf;

use opentag_core::config::import_merge::merge_import;
use opentag_core::config::kep_arrays::{ARRAY_CODE_OFFSET, ARRAY_TYPES};
use opentag_core::config::kep_csv::{parse_kep_csv, render_kep_csv};
use opentag_core::config::kep_import::{import_kep, ImportResult};
use opentag_core::config::{DType, DeviceDefaults, PollerConfig, Tag};
use serde_json::{json, Value};

fn defaults() -> DeviceDefaults {
    PollerConfig::default().defaults
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("opentag-kep-arrays-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn import(name: &str, project: &Value) -> ImportResult {
    let d = tmp(name);
    let f = d.join("project.json");
    std::fs::write(&f, project.to_string()).unwrap();
    let r = import_kep(&f, &defaults()).expect("import");
    let _ = std::fs::remove_dir_all(&d);
    r
}

fn tag(name: &str, address: &str, code: i64) -> Value {
    json!({"common.ALLTYPES_NAME": name, "servermain.TAG_ADDRESS": address, "servermain.TAG_DATA_TYPE": code})
}

/// A project of one channel and one device of the given KEPServerEX driver.
fn project(driver: &str, channel: Value, device: Value, tags: Vec<Value>) -> Value {
    let mut dev = json!({"common.ALLTYPES_NAME": "D", "tags": tags});
    dev.as_object_mut().unwrap().extend(device.as_object().unwrap().clone());
    let mut ch =
        json!({"common.ALLTYPES_NAME": "CH", "servermain.MULTIPLE_TYPES_DEVICE_DRIVER": driver, "devices": [dev]});
    ch.as_object_mut().unwrap().extend(channel.as_object().unwrap().clone());
    json!({"project": {"channels": [ch]}})
}

fn id(host: &str) -> Value {
    json!({"servermain.DEVICE_ID_STRING": host})
}

/// `(name, address, dtype, array, enabled)` of the tags that were imported.
type Row = (String, String, String, Option<Vec<u32>>, bool);

fn tags_of(r: &ImportResult) -> Vec<Row> {
    r.devices_file
        .channels
        .iter()
        .flat_map(|c| c.devices.iter())
        .flat_map(|d| d.tags.iter())
        .map(|t| (t.name.clone(), t.address.clone(), t.dtype.as_str().to_string(), t.array.clone(), t.enabled))
        .collect()
}

fn said(r: &ImportResult, needles: &[&str]) {
    let text = r.problems.join("\n");
    for n in needles {
        assert!(text.contains(n), "{n:?} is not in the report:\n{text}");
    }
}

#[test]
fn every_array_type_code_is_its_scalar_type_as_an_array() {
    // the scalar codes the importer already had, each with its array code; Modbus reads them all but Date
    let element = |code: i64| match code {
        0 => "string",
        1 => "bool",
        2 => "int16", // Char widens on Modbus, as a single Char does
        3 => "uint16",
        4 => "int16",
        5 => "uint16",
        6 => "int32",
        7 => "uint32",
        8 => "float32",
        9 => "float64",
        10 => "bcd16",
        11 => "bcd32",
        12 => "date",
        13 => "int64",
        _ => "uint64",
    };
    let tags: Vec<Value> = ARRAY_TYPES
        .iter()
        .map(|(name, base)| {
            tag(&name.replace(' ', "_"), &format!("40{:04} [4]", base * 8 + 1), base + ARRAY_CODE_OFFSET)
        })
        .collect();
    let r = import("codes", &project("Modbus TCP/IP Ethernet", json!({}), id("192.0.2.5"), tags));
    let got = tags_of(&r);
    assert_eq!(got.len(), 15, "{:?}", r.problems);
    for ((name, base), (n, address, dtype, array, enabled)) in ARRAY_TYPES.iter().zip(&got) {
        assert_eq!(n, &name.replace(' ', "_"));
        assert_eq!(address, &format!("40{:04}", base * 8 + 1), "the dimensions are cut off the address");
        assert_eq!((dtype.as_str(), array), (element(*base), &Some(vec![4])), "{name}");
        // a Date has no Modbus form: imported, but disabled, as a single Date is
        assert_eq!(*enabled, *base != 12, "{name}");
    }
    said(&r, &["15 array tags imported", "Date Array (date) is not read by the modbus_tcp driver; imported disabled"]);
    // codes outside 20 to 34 are still not types
    let r = import(
        "other",
        &project(
            "Modbus TCP/IP Ethernet",
            json!({}),
            id("192.0.2.5"),
            vec![tag("A", "400001 [4]", 35), tag("B", "400001", 15)],
        ),
    );
    assert!(tags_of(&r).is_empty());
    said(&r, &["unsupported KEPServer data type 35", "unsupported KEPServer data type 15"]);
}

#[test]
fn each_driver_family_gets_its_dimensions_from_its_own_address_syntax() {
    let case = |name: &str,
                driver: &str,
                channel: Value,
                device: Value,
                tags: Vec<Value>,
                expect: &[(&str, &str, &str, Option<&[u32]>)]| {
        let r = import(name, &project(driver, channel, device, tags));
        let got: Vec<_> = tags_of(&r).into_iter().map(|(n, a, d, arr, _)| (n, a, d, arr)).collect();
        let want: Vec<_> = expect
            .iter()
            .map(|(n, a, d, arr)| (n.to_string(), a.to_string(), d.to_string(), arr.map(<[u32]>::to_vec)))
            .collect();
        assert_eq!(got, want, "{name}: {:?}", r.problems);
        r
    };
    case(
        "modbus",
        "Modbus TCP/IP Ethernet",
        json!({}),
        id("192.0.2.5"),
        vec![
            tag("A", "400001 [10]", 25),
            tag("B", "400101 [2][5]", 28),
            tag("C", "400201 [2,3]", 24),
            tag("S", "400301", 4),
        ],
        &[
            ("A", "400001", "uint16", Some(&[10])),
            ("B", "400101", "float32", Some(&[2, 5])),
            ("C", "400201", "int16", Some(&[2, 3])),
            ("S", "400301", "int16", None),
        ],
    );
    case(
        "s7",
        "Siemens TCP/IP Ethernet",
        json!({}),
        id("192.0.2.6"),
        vec![tag("A", "DB1.DBW0 [5]", 25), tag("B", "DB1.DBD20 [2][3]", 28)],
        &[("A", "DB1.DBW0", "uint16", Some(&[5])), ("B", "DB1.DBD20", "float32", Some(&[2, 3]))],
    );
    case(
        "melsec",
        "Mitsubishi Ethernet",
        json!({}),
        id("192.0.2.7"),
        vec![tag("A", "D100 [4]", 25)],
        &[("A", "D100", "uint16", Some(&[4]))],
    );
    case(
        "fins",
        "Omron FINS Ethernet",
        json!({}),
        id("192.0.2.8"),
        vec![tag("A", "D0 [8]", 26)],
        &[("A", "D0", "int32", Some(&[8]))],
    );
    // ControlLogix: a symbolic tag, where a bracket in the address is an element and the size follows a space
    case(
        "logix",
        "Allen-Bradley ControlLogix Ethernet",
        json!({}),
        json!({"servermain.DEVICE_ID_STRING": "192.0.2.9", "servermain.DEVICE_MODEL": 0}),
        vec![
            tag("A", "Recipe [8]", 28),
            tag("B", "Grid[0] [2,3]", 26),
            tag("C", "Slots[4] [3]", 26),
            tag("E", "Recipe[4]", 28),
            tag("F", "Recipe", 28),
        ],
        &[
            ("A", "Recipe", "float32", Some(&[8])),
            ("B", "Grid[0]", "int32", Some(&[2, 3])),
            ("C", "Slots[4]", "int32", Some(&[3])),
        ],
    );
    // the same driver in data-table mode is PCCC
    let r = case(
        "pccc",
        "Allen-Bradley ControlLogix Ethernet",
        json!({}),
        json!({"servermain.DEVICE_ID_STRING": "192.0.2.10", "servermain.DEVICE_MODEL": 23}),
        vec![tag("A", "N7:0 [10]", 24), tag("B", "F8:0 [2][5]", 28), tag("C", "L9:0[4]", 26), tag("D", "N7:0 [0]", 24)],
        &[
            ("A", "N7:0", "int16", Some(&[10])),
            ("B", "F8:0", "float32", Some(&[2, 5])),
            ("C", "L9:0", "int32", Some(&[4])),
        ],
    );
    said(&r, &["tag 'D'", "a dimension is at least 1"]);
    case(
        "df1",
        "Allen-Bradley DF1",
        json!({"servermain.CHANNEL_SERIAL_COMMUNICATIONS_COM_ID": 3}),
        id("2"),
        vec![tag("A", "N7:0 [10]", 24), tag("B", "ST9:0 [3]", 20)],
        &[("A", "N7:0", "int16", Some(&[10])), ("B", "ST9:0", "string", Some(&[3]))],
    );
    case(
        "ads",
        "Beckhoff TwinCAT",
        json!({}),
        id("<192.0.2.30.1.1>"),
        vec![tag("A", "MAIN.aValues [10]", 28), tag("B", "MAIN.aGrid [2,3]", 28), tag("C", "MAIN.aValues[3]", 28)],
        &[("A", "MAIN.aValues", "float32", Some(&[10])), ("B", "MAIN.aGrid", "float32", Some(&[2, 3]))],
    );
    case(
        "opcua",
        "OPC UA Client",
        json!({"opcuaclient.CHANNEL_UA_SERVER_ENDPOINT_URL": "opc.tcp://host.example:4840/ua"}),
        json!({}),
        vec![tag("A", "ns=2;s=Line1.Values [10]", 28), tag("B", "ns=2;s=Line1.Values[3]", 28)],
        &[("A", "ns=2;s=Line1.Values", "float32", Some(&[10]))],
    );
}

#[test]
fn what_cannot_be_an_array_is_reported_per_tag_and_never_imported_as_a_scalar() {
    let r = import(
        "refusals",
        &project(
            "Modbus TCP/IP Ethernet",
            json!({}),
            id("192.0.2.5"),
            vec![
                tag("NoSize", "400001", 25),
                tag("Zero", "400010 [0]", 25),
                tag("Three", "400020 [2][2][2]", 25),
                tag("Huge", "400030 [200][200]", 25),
                tag("Word", "400040", 5),
                tag("Fine", "400050 [3]", 25),
            ],
        ),
    );
    let names: Vec<String> = tags_of(&r).into_iter().map(|t| t.0).collect();
    assert_eq!(names, ["Word", "Fine"], "the refused tags are not in the project at all");
    said(
        &r,
        &[
            "tag 'NoSize': KEPServer Word Array (code 25) not imported as an array: the address has no dimension",
            "as in 400001 [10]",
            "tag 'Zero'",
            "a dimension is at least 1",
            "3 dimensions",
            "40000 elements, at most 10000",
            "tag skipped",
        ],
    );
    // drivers that read single values only: the tag is refused with what to do instead
    let snmp = project(
        "SNMP",
        json!({}),
        json!({"servermain.DEVICE_ID_STRING": "<192.0.2.20>", "snmp.DEVICE_SNMP_VERSION": "SNMPv2c"}),
        vec![tag("Counters", "1.3.6.1.2.1.2.2.1.10 [4]", 27), tag("Up", "1.3.6.1.2.1.1.3.0", 5)],
    );
    let r = import("snmp", &snmp);
    assert_eq!(tags_of(&r).len(), 1);
    said(&r, &["tag 'Counters'", "the snmp driver reads single values only", "one tag per OID"]);
    let dnp3 = project(
        "DNP Client Ethernet",
        json!({"dnp.CHANNEL_DESTINATION_HOST": "192.0.2.40"}),
        json!({"servermain.DEVICE_ID_STRING": "1"}),
        vec![tag("Levels", "30.0 [8]", 28)],
    );
    let r = import("dnp3", &dnp3);
    assert!(tags_of(&r).is_empty());
    said(&r, &["the dnp3 driver reads single values only", "one tag per point"]);
    let iec = project(
        "IEC 60870-5-104 Client",
        json!({}),
        json!({"servermain.DEVICE_ID_STRING": "192.0.2.50"}),
        vec![tag("Meas", "47.1001 [4]", 28)],
    );
    let r = import("iec104", &iec);
    assert!(tags_of(&r).is_empty());
    said(&r, &["the iec104 driver reads single values only", "one tag per information object"]);
    // BACnet reads arrays, but a KEPServerEX address does not say how long one is
    let bacnet = project(
        "BACnet/IP",
        json!({}),
        id("1201"),
        vec![tag("Slots", "AnalogOutput.1.PriorityArray [16]", 28), tag("Zone", "AnalogInput.1.PresentValue", 8)],
    );
    let r = import("bacnet", &bacnet);
    assert_eq!(tags_of(&r).len(), 1);
    said(&r, &["tag 'Slots'", "element index", "array [n]"]);
}

#[test]
fn an_imported_array_project_loads_and_serves_the_arrays() {
    let mut r = import(
        "loads",
        &project(
            "Modbus TCP/IP Ethernet",
            json!({}),
            id("192.0.2.5"),
            vec![tag("Profile", "400001 [2][3]", 25), tag("Setpoints", "400101 [4]", 28)],
        ),
    );
    let d = tmp("loads_out");
    opentag_core::config::kep_import::write_outputs_v2(&mut r, &d.join("config"), &d.join("reports")).unwrap();
    let loaded = opentag_core::config::load_config(&d.join("config")).expect("the import loads as a project");
    let tags = &loaded.channels[0].devices[0].tags;
    assert_eq!(tags[0].array, Some(vec![2, 3]));
    assert_eq!(tags[1].array, Some(vec![4]));
    // the tag's shape is the one the driver planner and the OPC UA server use
    let dims = opentag_core::config::arrays::tag_dims("modbus_tcp", &tags[0]);
    assert_eq!(dims, Ok(Some(vec![2, 3])));
    let _ = std::fs::remove_dir_all(&d);
}

// ---------------------------------------------------------------- the CSV

fn csv(rows: &[&str]) -> String {
    let head = "Tag Name,Address,Data Type,Respect Data Type,Client Access,Scan Rate,Scaling,Raw Low,Raw High,Scaled Low,Scaled High,Scaled Data Type,Clamp Low,Clamp High,Eng Units,Description,Negate Value";
    format!("{head}\r\n{}\r\n", rows.join("\r\n"))
}

fn no_check(_: &str, _: &Tag) -> Option<String> {
    None
}

#[test]
fn the_csv_reads_array_types_and_writes_them_back() {
    let text = csv(&[
        "A,400001 [10],Word Array,1,Read Only",
        "B,400101 [2][5],float array,1,Read Only",
        "C,400201,Word Array,1,Read Only",
        "D,400301 [3],Short,1,Read Only",
        "\"E\",\"400401 [0]\",DWord Array,1,Read Only",
    ]);
    let r = parse_kep_csv(&text, "modbus_tcp", None, &no_check);
    let tags: Vec<_> = r.tags.iter().map(|t| (t.name.as_str(), t.address.as_str(), t.dtype, t.array.clone())).collect();
    assert_eq!(
        tags,
        [
            ("A", "400001", DType::Uint16, Some(vec![10])),
            ("B", "400101", DType::Float32, Some(vec![2, 5])),
            // a scalar type with a bracket keeps the address as it was: the Modbus driver reads the suffix as before
            ("D", "400301 [3]", DType::Int16, None),
        ]
    );
    let errors: Vec<String> = r.errors.iter().map(ToString::to_string).collect();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors[0].starts_with("line 4:") && errors[0].contains("no dimension"), "{errors:?}");
    assert!(errors[1].starts_with("line 6:") && errors[1].contains("at least 1"), "{errors:?}");
    // a driver that reads single values only
    let r = parse_kep_csv(&csv(&["A,1.3.6.1.2.1.2.2.1.10 [4],Long Array"]), "snmp", None, &no_check);
    assert!(r.tags.is_empty() && r.errors[0].message.contains("one tag per OID"), "{:?}", r.errors);
    // out again: the same tags, the array type and the dimensions in the address
    let out = render_kep_csv(&r_tags());
    assert!(out.contains("A,400001 [10],Word Array,"), "{out}");
    assert!(out.contains("B,400101 [2][5],Float Array,"), "{out}");
    let back = parse_kep_csv(&out, "modbus_tcp", None, &no_check);
    assert!(back.errors.is_empty(), "{:?}", back.errors);
    assert_eq!(back.tags, r_tags());
    // the spreadsheet's `Word[4]` is still not a type
    let r = parse_kep_csv(&csv(&["A,400001,Word[4]"]), "modbus_tcp", None, &no_check);
    assert!(r.errors[0].message.contains("unknown Data Type"), "{:?}", r.errors);
}

fn r_tags() -> Vec<Tag> {
    vec![
        Tag { array: Some(vec![10]), ..Tag::new("A", "400001", DType::Uint16) },
        Tag { array: Some(vec![2, 5]), ..Tag::new("B", "400101", DType::Float32) },
    ]
}

// ---------------------------------------------------------------- the merge

#[test]
fn a_second_import_merges_array_tags_like_any_other_field() {
    let first = import(
        "merge1",
        &project(
            "Modbus TCP/IP Ethernet",
            json!({}),
            id("192.0.2.5"),
            vec![tag("P", "400001 [10]", 25), tag("Q", "400101 [4]", 28)],
        ),
    );
    // the export now has P with 12 elements and Q unchanged; the project (ours) changed Q's shape by hand
    let second = import(
        "merge2",
        &project(
            "Modbus TCP/IP Ethernet",
            json!({}),
            id("192.0.2.5"),
            vec![tag("P", "400001 [12]", 25), tag("Q", "400101 [4]", 28)],
        ),
    );
    let mut ours = first.devices_file.channels.clone();
    ours[0].devices[0].tags[1].array = Some(vec![2, 2]);
    let m = merge_import(Some(&first.devices_file.channels), &ours, &second.devices_file.channels, &[]);
    assert!(m.conflicts.is_empty(), "{:?}", m.conflicts);
    let tags = &m.channels[0].devices[0].tags;
    assert_eq!(tags[0].array, Some(vec![12]), "the export changed the size and you did not: theirs");
    assert_eq!(tags[1].array, Some(vec![2, 2]), "you changed it and the export did not: yours");
    assert_eq!(m.summary.tags_changed, 1);
    // both changed it differently: a conflict, and yours stays
    let mut theirs = second.devices_file.channels.clone();
    theirs[0].devices[0].tags[1].array = Some(vec![8]);
    let m = merge_import(Some(&first.devices_file.channels), &ours, &theirs, &[]);
    assert_eq!(m.conflicts.len(), 1, "{:?}", m.conflicts);
    assert_eq!(m.channels[0].devices[0].tags[1].array, Some(vec![2, 2]));
}
