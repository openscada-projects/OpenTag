//! The Omron FINS writer (RFC 0002 phase 3, D-827): the request built for each tag type, what goes on the wire, the refusals,
//! and the outcomes (rejected, no answer, a lost connection, an answer that was not true), over TCP and over UDP. The
//! testkit's `FinsSim` is a small CJ2 that parses the frames itself; over TCP a counting proxy in front of it parses them
//! too, so "one write command" and "none" are measured on the wire. Built and run only with `--features writes`. Loopback
//! only: no real PLC is involved.
#![cfg(feature = "writes")]

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::Driver;
use opentag_core::value::Value;
use opentag_core::writes::{WriteFrame, WriteOutcome};
use opentag_driver_omron_fins::wire::{check_read_only, Route};
use opentag_driver_omron_fins::write::{
    address_refusal, build_frame, check_write_frame, end_code_is_refusal, plan_write, FinsWrite,
};
use opentag_driver_omron_fins::{FinsDriver, FinsParams};
use opentag_testkit::proxy::{FINS_OTHER, FINS_WRITE};
use opentag_testkit::{CountingProxy, FinsBehaviour, FinsSim};
use serde_json::{json, Value as Json};

const DM: u8 = 0x82;
const W: u8 = 0xB1;
const H: u8 = 0xB2;
const EM0: u8 = 0xA0;
const ROUTE: Route = Route { gct: 2, dna: 0, da1: 10, da2: 0, sna: 0, sa1: 1, sa2: 0 };

fn device(port: u16, extra: Json) -> Device {
    let mut d = Device::new("S/PLC", "S", "PLC", "omron_fins", "127.0.0.1", i64::from(port), vec![]);
    d.timeout_ms = 400;
    d.params = extra.as_object().unwrap().clone();
    d
}

fn params(extra: Json) -> FinsParams {
    FinsParams::from_device(&device(9600, extra)).unwrap()
}

struct Rig {
    plc: FinsSim,
    proxy: CountingProxy,
    driver: FinsDriver,
    device: Device,
}

async fn rig(mut extra: Json) -> Rig {
    let plc = FinsSim::start().await.unwrap();
    let proxy = CountingProxy::start_fins(plc.addr()).await.unwrap();
    extra["transport"] = json!("tcp");
    let device = device(proxy.addr().port(), extra);
    let mut driver = FinsDriver::new(&device).unwrap();
    driver.connect().await.unwrap();
    Rig { plc, proxy, driver, device }
}

async fn write(driver: &mut FinsDriver, device: &Device, addr: &str, dtype: DType, raw: Value) -> WriteOutcome {
    let f = WriteFrame::unchecked_for_tests(device, &Tag::new("T", addr, dtype), raw);
    driver.as_writer().expect("the driver can write").write(&f).await
}

async fn send(r: &mut Rig, addr: &str, dtype: DType, raw: Value) -> WriteOutcome {
    write(&mut r.driver, &r.device, addr, dtype, raw).await
}

/// A read of one tag through the driver, to see what the PLC holds as the engine would read it back.
async fn read_back(driver: &mut FinsDriver, addr: &str, dtype: DType) -> Option<Value> {
    let tag = Tag::new("T", addr, dtype);
    let block = driver.plan(&[&tag]).blocks[0].clone();
    driver.read(block.as_ref()).await.unwrap().remove("T").and_then(|v| v.value)
}

fn ok() -> WriteOutcome {
    WriteOutcome::Written { wire: "FINS 0102 ok".into() }
}

#[test]
fn the_request_bytes_follow_the_layout_of_the_manual() {
    // W342 5-3-3: header, 01 02, area 82 (DM), address 0064 00 (D100), 0001 items, the data
    let p = params(json!({}));
    let w = plan_write("D100", DType::Uint16, &Value::Int(0x1234), &p).unwrap();
    assert_eq!(w, FinsWrite::Words { code: 0x82, address: 100, words: vec![0x1234] });
    let words = build_frame(&ROUTE, 0x2A, &w);
    assert_eq!(
        words,
        [0x80, 0, 2, 0, 10, 0, 0, 1, 0, 0x2A, 0x01, 0x02, 0x82, 0x00, 0x64, 0x00, 0x00, 0x01, 0x12, 0x34]
    );
    // a bit: the bit code of the area (31, W), the bit number, one item of one byte
    let w = plan_write("W10.05", DType::Bool, &Value::Bool(true), &p).unwrap();
    assert_eq!(w, FinsWrite::Bit { code: 0x31, address: 10, bit: 5, on: true });
    let bit = build_frame(&ROUTE, 1, &w);
    assert_eq!(bit[10..], [0x01, 0x02, 0x31, 0x00, 0x0A, 0x05, 0x00, 0x01, 0x01]);
    for frame in [words, bit] {
        assert_eq!(check_write_frame(&frame), None);
        assert!(check_read_only(&frame).is_some(), "the door of the read path refuses the same frame");
    }
}

#[test]
fn values_are_encoded_in_the_tags_word_order() {
    let low_first = params(json!({}));
    let high_first = params(json!({"first_word_low": false}));
    let words = |d: DType, v: Value, p: &FinsParams| match plan_write("D0", d, &v, p).unwrap() {
        FinsWrite::Words { words, .. } => words,
        other => panic!("{other:?}"),
    };
    assert_eq!(words(DType::Int16, Value::Int(-2), &low_first), [0xFFFE]);
    assert_eq!(words(DType::Uint32, Value::Int(0x0001_0002), &low_first), [0x0002, 0x0001]);
    assert_eq!(words(DType::Uint32, Value::Int(0x0001_0002), &high_first), [0x0001, 0x0002]);
    assert_eq!(words(DType::Int32, Value::Int(-1), &low_first), [0xFFFF, 0xFFFF]);
    // 12.5 is 0x41480000
    assert_eq!(words(DType::Float32, Value::Float(12.5), &low_first), [0x0000, 0x4148]);
    assert_eq!(words(DType::Float32, Value::Float(12.5), &high_first), [0x4148, 0x0000]);
}

#[test]
fn what_cannot_be_written_is_refused_before_the_socket() {
    let p = params(json!({"model": "CJ2"}));
    for (addr, dtype, why) in [
        // inputs and outputs, system words, timers, counters, flags, registers
        ("CIO10", DType::Uint16, "inputs and outputs"),
        ("CIO10.05", DType::Bool, "inputs and outputs"),
        ("A500", DType::Uint16, "read-only"),
        ("A500.01", DType::Bool, "read-only"),
        ("T5", DType::Uint16, "read-only"),
        ("C7", DType::Uint16, "read-only"),
        ("TS5", DType::Bool, "read-only"),
        ("CS7", DType::Bool, "read-only"),
        ("TK1", DType::Bool, "read-only"),
        ("IR2", DType::Uint32, "read-only"),
        ("DR3", DType::Uint16, "read-only"),
        // the bank is the program's choice
        ("E100", DType::Uint16, "name the bank"),
        ("E100.01", DType::Bool, "name the bank"),
        // function blocks and unit settings, also with the second word only
        ("H512", DType::Uint16, "function blocks"),
        ("H511", DType::Uint32, "function blocks"),
        ("H600.01", DType::Bool, "function blocks"),
        ("D20000", DType::Uint16, "settings"),
        ("D19999", DType::Float32, "settings"),
        ("D30100.01", DType::Bool, "settings"),
        ("D32099", DType::Uint16, "settings"),
        // what is not one value of 16 or 32 bits
        ("D100[4]", DType::Uint16, "array"),
        ("D100.10H", DType::String, "string"),
        ("D100D", DType::Uint16, "BCD"),
        ("D100", DType::Bcd16, "BCD"),
        ("D100", DType::Bcd32, "BCD"),
        ("D100", DType::Int64, "not writable"),
        ("D100", DType::Float64, "not writable"),
        ("D100.05", DType::Uint16, "dtype bool"),
        ("D100", DType::Bool, ""),
        ("D100", DType::Int8, ""),
        ("E25:00001", DType::Uint16, ""),
        ("nonsense", DType::Uint16, ""),
    ] {
        let r = address_refusal(addr, dtype, "CJ2");
        assert!(r.as_deref().is_some_and(|m| m.contains(why)), "{addr} {dtype:?}: {r:?}");
        assert!(plan_write(addr, dtype, &Value::Int(1), &p).is_err(), "{addr}");
        assert!(plan_write(addr, dtype, &Value::Bool(true), &p).is_err(), "{addr}");
    }
    // the ones that are written, to the last word of each
    for (addr, dtype) in [
        ("D0", DType::Int16),
        ("D19998", DType::Uint32),
        ("D32100", DType::Uint16),
        ("D32766", DType::Float32),
        ("D100.15", DType::Bool),
        ("W511", DType::Uint16),
        ("W10.05", DType::Bool),
        ("H510", DType::Int32),
        ("H511.00", DType::Bool),
        ("E00:32767", DType::Uint16),
        ("E24:00100", DType::Float32),
        ("E16:00100.03", DType::Bool),
    ] {
        assert_eq!(address_refusal(addr, dtype, "CJ2"), None, "{addr}");
        let v = if dtype == DType::Bool { Value::Bool(true) } else { Value::Int(1) };
        let frame = build_frame(&ROUTE, 1, &plan_write(addr, dtype, &v, &p).unwrap());
        assert_eq!(check_write_frame(&frame), None, "{addr}");
    }
    // a value that does not fit is refused too (the pipeline checks first; this is the second line)
    for (dtype, v) in [
        (DType::Int16, Value::Int(40000)),
        (DType::Uint16, Value::Int(-1)),
        (DType::Uint16, Value::Float(1.5)),
        (DType::Uint16, Value::Float(f64::NAN)),
        (DType::Uint32, Value::Int(-1)),
        (DType::Int32, Value::Int(3_000_000_000)),
        (DType::Float32, Value::Float(1e300)),
        (DType::Float32, Value::Float(f64::NAN)),
        (DType::Uint16, Value::Str("5".into())),
    ] {
        assert!(plan_write("D100", dtype, &v, &p).is_err(), "{dtype:?} {v:?}");
    }
    assert!(plan_write("D100.01", DType::Bool, &Value::Int(1), &p).is_err());
}

#[test]
fn the_write_door_lets_through_one_command_and_nothing_else() {
    let p = params(json!({}));
    let good = build_frame(&ROUTE, 1, &plan_write("D100", DType::Uint16, &Value::Int(1), &p).unwrap());
    let bit = build_frame(&ROUTE, 1, &plan_write("D100.03", DType::Bool, &Value::Bool(true), &p).unwrap());
    assert_eq!((check_write_frame(&good), check_write_frame(&bit)), (None, None));
    let with = |frame: &[u8], at: usize, bytes: &[u8]| {
        let mut f = frame.to_vec();
        f[at..at + bytes.len()].copy_from_slice(bytes);
        f
    };
    // the reads, and every other command of W342 5-1-1 that changes something
    for command in [
        0x0101u16, 0x0103, 0x0104, 0x0105, 0x0202, 0x0203, 0x0307, 0x0308, 0x0401, 0x0402, 0x0501, 0x0702, 0x0C01,
        0x0C02, 0x2101, 0x2103, 0x2141, 0x2203, 0x2204, 0x2205, 0x2207, 0x2208, 0x220A, 0x220B, 0x220C, 0x2215, 0x2220,
        0x2301, 0x2302, 0x2803, 0x2804, 0x2805, 0x0000,
    ] {
        assert!(check_write_frame(&with(&good, 10, &command.to_be_bytes())).is_some(), "{command:04X}");
    }
    // a response, and a command that wants no answer
    for icf in [0xC0, 0x81, 0x00] {
        assert!(check_write_frame(&with(&good, 0, &[icf])).is_some(), "{icf:#04x}");
    }
    // the areas that are not written: CIO, A, timers and counters, tasks, the current bank, registers
    for code in [0xB0, 0xB3, 0x89, 0x98, 0xDC, 0xBC, 0x50, 0x69] {
        assert!(check_write_frame(&with(&good, 12, &[code])).is_some(), "{code:#04x}");
    }
    for code in [0x30, 0x33, 0x09, 0x06, 0x0A, 0x46, 0xE9] {
        assert!(check_write_frame(&with(&bit, 12, &[code])).is_some(), "{code:#04x}");
    }
    // a number of items that is not that of the data, a bit in a word write, a bit above 15, two bits, a value that is no bit
    assert!(check_write_frame(&with(&good, 16, &2u16.to_be_bytes())).is_some());
    assert!(check_write_frame(&with(&good, 16, &0u16.to_be_bytes())).is_some());
    assert!(check_write_frame(&with(&good, 15, &[1])).is_some());
    assert!(check_write_frame(&with(&bit, 15, &[16])).is_some());
    assert!(check_write_frame(&with(&bit, 16, &2u16.to_be_bytes())).is_some());
    assert!(check_write_frame(&with(&bit, 18, &[2])).is_some());
    // three words with their data, too short, nothing
    let mut three = with(&good, 16, &3u16.to_be_bytes());
    three.extend([0; 4]);
    assert!(check_write_frame(&three).is_some());
    assert!(check_write_frame(&good[..17]).is_some());
    assert!(check_write_frame(&[]).is_some());
}

#[tokio::test]
async fn each_tag_type_lands_in_the_plc_with_exactly_one_write_command() {
    let mut r = rig(json!({})).await;
    assert_eq!(send(&mut r, "D100", DType::Int16, Value::Int(-2)).await, ok());
    assert_eq!(r.plc.word(DM, 100), 0xFFFE);
    assert_eq!(send(&mut r, "H110", DType::Uint16, Value::Int(65535)).await, ok());
    assert_eq!(r.plc.word(H, 110), 0xFFFF);
    // first_word_low is the default: the low word at the lower address
    assert_eq!(send(&mut r, "D120", DType::Uint32, Value::Int(0x0001_0002)).await, ok());
    assert_eq!((r.plc.word(DM, 120), r.plc.word(DM, 121)), (0x0002, 0x0001));
    assert_eq!(send(&mut r, "E02:00130", DType::Float32, Value::Float(1.5)).await, ok());
    assert_eq!((r.plc.word(EM0 + 2, 130), r.plc.word(EM0 + 2, 131)), (0x0000, 0x3FC0));
    // one bit and no other
    r.plc.set_word(W, 10, 0b1000_0000_0001_0001);
    assert_eq!(send(&mut r, "W10.05", DType::Bool, Value::Bool(true)).await, ok());
    assert_eq!(r.plc.word(W, 10), 0b1000_0000_0011_0001);
    assert_eq!(send(&mut r, "W10.04", DType::Bool, Value::Bool(false)).await, ok());
    assert_eq!(r.plc.word(W, 10), 0b1000_0000_0010_0001);
    assert_eq!(r.proxy.frames(), [FINS_WRITE; 6], "one command per write, nothing else");
    assert_eq!(
        r.proxy.fins_commands(),
        [(0x0102, 0x82), (0x0102, 0xB2), (0x0102, 0x82), (0x0102, 0xA2), (0x0102, 0x31), (0x0102, 0x31)]
    );
    assert!(r.driver.connected());
}

#[tokio::test]
async fn what_was_written_reads_back_as_the_same_value_over_both_transports() {
    for (transport, first_word_low) in [("tcp", true), ("tcp", false), ("udp", true), ("udp", false)] {
        let plc = FinsSim::start().await.unwrap();
        let device = device(plc.addr().port(), json!({"transport": transport, "first_word_low": first_word_low}));
        let mut driver = FinsDriver::new(&device).unwrap();
        driver.connect().await.unwrap();
        for (addr, dtype, v) in [
            ("D100", DType::Int16, Value::Int(-1234)),
            ("D101", DType::Uint16, Value::Int(54321)),
            ("D102", DType::Int32, Value::Int(-70000)),
            ("D104", DType::Uint32, Value::Int(4_000_000_000)),
            ("H106", DType::Float32, Value::Float(12.5)),
            ("W10.15", DType::Bool, Value::Bool(true)),
        ] {
            let of = format!("{addr} over {transport}, first_word_low {first_word_low}");
            assert_eq!(write(&mut driver, &device, addr, dtype, v.clone()).await, ok(), "{of}");
            assert_eq!(read_back(&mut driver, addr, dtype).await, Some(v), "{of}");
        }
        assert_eq!(plc.commands().iter().filter(|c| **c == 0x0102).count(), 6, "{transport}");
    }
}

#[tokio::test]
async fn a_refused_tag_puts_nothing_on_the_wire() {
    let mut r = rig(json!({})).await;
    for (addr, dtype, v) in [
        ("CIO10.05", DType::Bool, Value::Bool(true)),
        ("E100", DType::Uint16, Value::Int(1)),
        ("D100[4]", DType::Uint16, Value::Int(1)),
        ("D20000", DType::Uint16, Value::Int(1)),
        ("D100", DType::Int64, Value::Int(1)),
        ("D100", DType::Int16, Value::Int(40000)),
    ] {
        assert!(matches!(send(&mut r, addr, dtype, v).await, WriteOutcome::NotSent { .. }), "{addr}");
    }
    assert!(r.proxy.frames().is_empty(), "{:?}", r.proxy.frames());
    // not connected: nothing sent either
    r.driver.close().await;
    assert!(matches!(send(&mut r, "D100", DType::Int16, Value::Int(1)).await, WriteOutcome::NotSent { .. }));
    assert!(r.proxy.frames().is_empty());
}

#[tokio::test]
async fn an_end_code_of_the_cpu_is_a_rejection_and_the_socket_stays() {
    let mut r = rig(json!({})).await;
    r.plc.set_word(DM, 100, 11);
    r.plc.set_behaviour(FinsBehaviour::RejectWrites(0x2102));
    let out = send(&mut r, "D100", DType::Uint16, Value::Int(5)).await;
    assert!(matches!(&out, WriteOutcome::Rejected { wire } if wire.contains("2102")), "{out:?}");
    assert_eq!(r.plc.word(DM, 100), 11);
    assert_eq!(r.proxy.frames(), [FINS_WRITE], "one attempt, never retried");
    assert!(r.driver.connected(), "an end code is an answer: the socket is fine");
    r.plc.set_behaviour(FinsBehaviour::Normal);
    assert_eq!(send(&mut r, "D100", DType::Uint16, Value::Int(5)).await, ok());
    assert_eq!(r.plc.word(DM, 100), 5);
    // a bank this CPU does not have: its own words for it
    let out = send(&mut r, "E05:00100", DType::Uint16, Value::Int(5)).await;
    assert!(matches!(&out, WriteOutcome::Rejected { wire } if wire.contains("1101")), "{out:?}");
}

#[tokio::test]
async fn an_end_code_of_the_network_is_unknown() {
    // 0205: the node did not answer whoever passed the command on, so the CPU may have had it
    let mut r = rig(json!({})).await;
    r.plc.set_behaviour(FinsBehaviour::RejectWrites(0x0205));
    let out = send(&mut r, "D100", DType::Uint16, Value::Int(5)).await;
    assert!(matches!(&out, WriteOutcome::Unknown { reason } if reason.contains("0205")), "{out:?}");
    assert_eq!(r.proxy.frames(), [FINS_WRITE]);
    for refusal in [0x0401, 0x1003, 0x1101, 0x1104, 0x2101, 0x2108, 0x2201, 0x2301, 0x2605, 0x3001] {
        assert!(end_code_is_refusal(refusal), "{refusal:04X}");
    }
    for unknown in [0x0001, 0x0103, 0x0204, 0x0205, 0x0302, 0x0501, 0x2502, 0x4001] {
        assert!(!end_code_is_refusal(unknown), "{unknown:04X}");
    }
}

#[tokio::test]
async fn no_answer_after_sending_is_unknown_not_retried_and_closes_the_socket() {
    for (behaviour, stored) in [(FinsBehaviour::SwallowWriteReplies, 5), (FinsBehaviour::DiscardWrites, 0)] {
        let mut r = rig(json!({})).await;
        r.plc.set_behaviour(behaviour);
        let out = send(&mut r, "D100", DType::Uint16, Value::Int(5)).await;
        assert!(matches!(&out, WriteOutcome::Unknown { reason } if reason.contains("no reply")), "{out:?}");
        assert_eq!(r.plc.word(DM, 100), stored, "the read-back is what tells");
        assert_eq!(r.proxy.frames(), [FINS_WRITE], "exactly one frame");
        assert!(!r.driver.connected());
    }
}

#[tokio::test]
async fn a_late_answer_is_not_taken_for_that_of_the_next_write() {
    // over UDP, with a fixed local port, the answer to the first write finds the driver after it has connected again
    let plc = FinsSim::start().await.unwrap();
    let free = std::net::UdpSocket::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
    let device = device(plc.addr().port(), json!({"local_port": free}));
    let mut driver = FinsDriver::new(&device).unwrap();
    driver.connect().await.unwrap();
    plc.hold_next_reply();
    let out = write(&mut driver, &device, "D100", DType::Uint16, Value::Int(5)).await;
    assert!(matches!(out, WriteOutcome::Unknown { .. }), "{out:?}");
    driver.connect().await.unwrap();
    plc.set_behaviour(FinsBehaviour::RejectWrites(0x2101));
    let out = write(&mut driver, &device, "D101", DType::Uint16, Value::Int(6)).await;
    assert!(matches!(&out, WriteOutcome::Rejected { wire } if wire.contains("2101")), "its own answer: {out:?}");
}

#[tokio::test]
async fn a_connection_lost_after_sending_is_unknown() {
    let mut r = rig(json!({})).await;
    r.plc.set_behaviour(FinsBehaviour::DropOnWrite);
    let out = send(&mut r, "W10.01", DType::Bool, Value::Bool(true)).await;
    assert!(matches!(&out, WriteOutcome::Unknown { reason } if reason.contains("connection lost")), "{out:?}");
    assert_eq!(r.proxy.frames(), [FINS_WRITE]);
    assert!(!r.driver.connected());
}

#[tokio::test]
async fn a_plc_that_acknowledges_and_ignores_the_write_is_seen_only_by_the_read_back() {
    // the driver can only report what the wire said: the pipeline's read-back is what finds the lie
    let mut r = rig(json!({})).await;
    r.plc.set_word(DM, 100, 11);
    r.plc.set_behaviour(FinsBehaviour::AcknowledgeWithoutStoring);
    assert_eq!(send(&mut r, "D100", DType::Uint16, Value::Int(5)).await, ok());
    assert_eq!(r.plc.word(DM, 100), 11);
    assert_eq!(read_back(&mut r.driver, "D100", DType::Uint16).await, Some(Value::Int(11)));
}

#[tokio::test]
async fn polling_and_the_identity_send_no_write() {
    let mut r = rig(json!({})).await;
    read_back(&mut r.driver, "D100", DType::Uint16).await;
    assert_eq!(r.driver.identity().await["model"], "CJ2M-CPU33");
    assert!(r.proxy.frames().iter().all(|c| *c != FINS_WRITE && *c != FINS_OTHER), "{:?}", r.proxy.frames());
    assert_eq!(r.proxy.non_read_frames(), Vec::<u8>::new());
}

#[test]
fn the_refusal_the_pipeline_asks_for_comes_from_the_driver_and_knows_the_model() {
    let mut drv = FinsDriver::new(&device(1, json!({"model": "CJ1"}))).unwrap();
    let w = drv.as_writer().unwrap();
    assert!(w.refusal(&Tag::new("A", "D100", DType::Uint16)).is_none());
    assert!(w.refusal(&Tag::new("B", "CIO1.02", DType::Bool)).is_some());
    assert!(w.refusal(&Tag::new("C", "D100.02", DType::Bool)).is_none());
    assert!(w.refusal(&Tag::new("D", "E13:00100", DType::Uint16)).is_some(), "CJ1 has banks 0 to 12");
}
