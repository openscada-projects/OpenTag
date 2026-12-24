//! The Modbus TCP writer (RFC 0002 phase 1): the request planned for each tag type, and what goes on the wire,
//! measured by a counting proxy in front of a Modbus slave. Built and run only with `--features writes`.
#![cfg(feature = "writes")]

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::Driver;
use opentag_core::value::Value;
use opentag_core::writes::{WriteFrame, WriteOutcome};
use opentag_driver_modbus_tcp::write::{address_refusal, plan_write, WriteOptions, WritePlan};
use opentag_driver_modbus_tcp::{ModbusParams, ModbusTcpDriver};
use opentag_testkit::{CountingProxy, ModbusSlave, SlaveBehaviour};
use serde_json::json;

fn params(v: serde_json::Value) -> ModbusParams {
    ModbusParams::from_map(v.as_object().unwrap()).unwrap()
}

fn plan(addr: &str, dtype: DType, v: Value, p: &ModbusParams, o: &WriteOptions) -> Result<WritePlan, String> {
    plan_write(addr, dtype, &v, p, o)
}

#[test]
fn the_function_code_follows_the_tag_type() {
    let p = ModbusParams::default();
    let o = WriteOptions::default();
    // zero_based defaults to true: reference 400001 is wire address 0 in this driver? the parser decides, so read it back
    let coil = plan("000005", DType::Bool, Value::Bool(true), &p, &o).unwrap();
    assert!(matches!(coil, WritePlan::SingleCoil { on: true, .. }) && coil.fc() == 5, "{coil:?}");
    let off = plan("000005", DType::Bool, Value::Bool(false), &p, &o).unwrap();
    assert!(matches!(off, WritePlan::SingleCoil { on: false, .. }));
    let reg = plan("400007", DType::Int16, Value::Int(-2), &p, &o).unwrap();
    assert_eq!(reg.fc(), 6);
    assert!(matches!(reg, WritePlan::SingleRegister { value: 0xFFFE, .. }), "int16 -2 is 0xFFFE: {reg:?}");
    let u = plan("400007", DType::Uint16, Value::Int(65535), &p, &o).unwrap();
    assert!(matches!(u, WritePlan::SingleRegister { value: 0xFFFF, .. }));
    let two = plan("400010", DType::Float32, Value::Float(1.5), &p, &o).unwrap();
    assert_eq!(two.fc(), 16);
    let u32w = plan("400010", DType::Uint32, Value::Int(0x0001_0002), &p, &o).unwrap();
    // first_word_low is the default: the low word first
    assert_eq!(u32w, WritePlan::MultipleRegisters { address: 9, values: vec![0x0002, 0x0001] });
}

#[test]
fn word_and_byte_order_are_the_inverse_of_the_reader() {
    let o = WriteOptions::default();
    let be_hi_first = params(json!({"first_word_low": false}));
    let p = plan("400010", DType::Uint32, Value::Int(0x0001_0002), &be_hi_first, &o).unwrap();
    assert_eq!(p, WritePlan::MultipleRegisters { address: 9, values: vec![0x0001, 0x0002] });
    let little = params(json!({"byte_order_big": false, "first_word_low": false}));
    let p = plan("400010", DType::Uint32, Value::Int(0x0102_0304), &little, &o).unwrap();
    assert_eq!(p, WritePlan::MultipleRegisters { address: 9, values: vec![0x0201, 0x0403] });
    let f = plan("400010", DType::Float32, Value::Float(1.5), &be_hi_first, &o).unwrap();
    assert_eq!(f, WritePlan::MultipleRegisters { address: 9, values: vec![0x3FC0, 0x0000] }, "1.5f32 is 0x3FC00000");
    let r = plan("400007", DType::Uint16, Value::Int(0x1234), &little, &o).unwrap();
    assert_eq!(r, WritePlan::SingleRegister { address: 6, value: 0x3412 });
}

#[test]
fn the_other_function_codes_are_for_devices_that_need_them() {
    let p = ModbusParams::default();
    let fc15 = WriteOptions { use_fc15: true, ..Default::default() };
    assert_eq!(plan("000005", DType::Bool, Value::Bool(true), &p, &fc15).unwrap().fc(), 15);
    let fc16 = WriteOptions { use_fc16: true, ..Default::default() };
    assert_eq!(plan("400007", DType::Int16, Value::Int(3), &p, &fc16).unwrap().fc(), 16);
    // a bit in a register: refused unless the device supports FC22
    assert!(address_refusal("400030.3", DType::Bool, &p, &WriteOptions::default()).unwrap().contains("FC22"));
    let mask = WriteOptions { mask_register: true, ..Default::default() };
    assert_eq!(
        plan("400030.3", DType::Bool, Value::Bool(true), &p, &mask).unwrap(),
        WritePlan::MaskRegister { address: 29, and_mask: !(1 << 3), or_mask: 1 << 3 }
    );
    assert_eq!(
        plan("400030.3", DType::Bool, Value::Bool(false), &p, &mask).unwrap(),
        WritePlan::MaskRegister { address: 29, and_mask: !(1 << 3), or_mask: 0 }
    );
}

#[test]
fn what_cannot_be_written_is_refused_before_the_socket() {
    let p = ModbusParams::default();
    let o = WriteOptions { mask_register: true, use_fc15: true, use_fc16: true };
    for (addr, dtype, why) in [
        ("100001", DType::Bool, "discrete input"),
        ("300001", DType::Uint16, "input register"),
        ("400001", DType::Int64, "int64"),
        ("400001", DType::Float64, "float64"),
        ("400001.10H", DType::String, "string"),
        ("400001[4]", DType::Uint16, "array"),
        ("nonsense", DType::Uint16, ""),
    ] {
        let r = address_refusal(addr, dtype, &p, &o);
        assert!(r.as_deref().is_some_and(|m| m.contains(why)), "{addr}: {r:?}");
        assert!(plan(addr, dtype, Value::Int(1), &p, &o).is_err(), "{addr}");
    }
    // a value that does not fit is refused too (the pipeline checks first; this is the second line)
    let o = WriteOptions::default();
    assert!(plan("400007", DType::Int16, Value::Int(40000), &p, &o).is_err());
    assert!(plan("400007", DType::Uint16, Value::Float(1.5), &p, &o).is_err());
    assert!(plan("400010", DType::Float32, Value::Float(1e300), &p, &o).is_err());
    assert!(plan("000005", DType::Bool, Value::Int(1), &p, &o).is_err());
}

fn device(port: u16, extra: serde_json::Value) -> Device {
    let mut d = Device::new("S/PLC", "S", "PLC", "modbus_tcp", "127.0.0.1", i64::from(port), vec![]);
    d.timeout_ms = 400;
    d.params = extra.as_object().unwrap().clone();
    d
}

fn frame(d: &Device, addr: &str, dtype: DType, raw: Value) -> WriteFrame {
    WriteFrame::unchecked_for_tests(d, &Tag::new("T", addr, dtype), raw)
}

struct Rig {
    slave: ModbusSlave,
    proxy: CountingProxy,
    driver: ModbusTcpDriver,
    device: Device,
}

async fn rig(extra: serde_json::Value) -> Rig {
    let slave = ModbusSlave::start().await.unwrap();
    let proxy = CountingProxy::start(slave.addr()).await.unwrap();
    let device = device(proxy.addr().port(), extra);
    let mut driver = ModbusTcpDriver::new(&device).unwrap();
    driver.connect().await.unwrap();
    Rig { slave, proxy, driver, device }
}

async fn send(r: &mut Rig, addr: &str, dtype: DType, raw: Value) -> WriteOutcome {
    let f = frame(&r.device, addr, dtype, raw);
    r.driver.as_writer().expect("the driver can write").write(&f).await
}

#[tokio::test]
async fn each_tag_type_lands_in_the_slave_with_exactly_one_write_frame() {
    let mut r = rig(json!({})).await;
    assert!(matches!(send(&mut r, "000005", DType::Bool, Value::Bool(true)).await, WriteOutcome::Written { .. }));
    assert!(r.slave.coil(4), "FC05 set coil 4 (wire address 4)");
    assert_eq!(r.proxy.frames(), [5]);
    let out = send(&mut r, "400007", DType::Int16, Value::Int(-2)).await;
    assert_eq!(out, WriteOutcome::Written { wire: "FC06 ok".into() });
    assert_eq!(r.slave.holding(6), 0xFFFE);
    send(&mut r, "400010", DType::Float32, Value::Float(1.5)).await;
    // first_word_low: low word first
    assert_eq!((r.slave.holding(9), r.slave.holding(10)), (0x0000, 0x3FC0));
    send(&mut r, "400020", DType::Uint32, Value::Int(0x0001_0002)).await;
    assert_eq!((r.slave.holding(19), r.slave.holding(20)), (0x0002, 0x0001));
    assert_eq!(r.proxy.frames(), [5, 6, 16, 16], "one frame per write, nothing else");
}

#[tokio::test]
async fn fc15_fc16_and_fc22_when_the_device_asks_for_them() {
    let mut r = rig(json!({"write_use_fc15": true, "write_use_fc16": true, "write_mask_register": true})).await;
    send(&mut r, "000005", DType::Bool, Value::Bool(true)).await;
    send(&mut r, "400007", DType::Uint16, Value::Int(7)).await;
    r.slave.set_holding(29, 0b1111_0000);
    send(&mut r, "400030.3", DType::Bool, Value::Bool(true)).await;
    assert_eq!(r.proxy.frames(), [15, 16, 22]);
    assert!(r.slave.coil(4));
    assert_eq!(r.slave.holding(6), 7);
    assert_eq!(r.slave.holding(29), 0b1111_1000, "FC22 changed bit 3 and nothing else");
    send(&mut r, "400030.7", DType::Bool, Value::Bool(false)).await;
    assert_eq!(r.slave.holding(29), 0b0111_1000);
}

#[tokio::test]
async fn a_refused_tag_puts_nothing_on_the_wire() {
    let mut r = rig(json!({})).await;
    for (addr, dtype, v) in [
        ("100001", DType::Bool, Value::Bool(true)),
        ("300001", DType::Uint16, Value::Int(1)),
        ("400030.3", DType::Bool, Value::Bool(true)), // FC22 is off by default
        ("400001", DType::Int64, Value::Int(1)),
        ("400001", DType::Int16, Value::Int(40000)),
    ] {
        assert!(matches!(send(&mut r, addr, dtype, v).await, WriteOutcome::NotSent { .. }), "{addr}");
    }
    assert!(r.proxy.frames().is_empty(), "{:?}", r.proxy.frames());
    // not connected: nothing sent either
    r.driver.close().await;
    assert!(matches!(send(&mut r, "400007", DType::Int16, Value::Int(1)).await, WriteOutcome::NotSent { .. }));
    assert!(r.proxy.frames().is_empty());
}

#[tokio::test]
async fn an_exception_is_a_rejection_and_the_slave_keeps_its_value() {
    let mut r = rig(json!({})).await;
    r.slave.set_holding(6, 11);
    r.slave.set_behaviour(SlaveBehaviour::RejectWrites(2));
    let out = send(&mut r, "400007", DType::Int16, Value::Int(5)).await;
    assert!(matches!(&out, WriteOutcome::Rejected { wire } if wire.contains("exception 02")), "{out:?}");
    assert_eq!(r.slave.holding(6), 11);
    assert_eq!(r.proxy.frames(), [6], "one attempt, never retried");
}

/// 05: the device has the request and is still at it. 0B: a gateway heard nothing of the device behind it.
#[tokio::test]
async fn an_exception_that_does_not_say_that_nothing_was_written_is_unknown() {
    for code in [0x05, 0x0B] {
        let mut r = rig(json!({})).await;
        r.slave.set_behaviour(SlaveBehaviour::StoreAndAnswerWith(code));
        let out = send(&mut r, "400007", DType::Int16, Value::Int(5)).await;
        let text = format!("exception {code:02}");
        assert!(matches!(&out, WriteOutcome::Unknown { reason } if reason.contains(&text)), "{out:?}");
        assert_eq!(r.slave.holding(6), 5, "the slave did take it: the read-back is what tells");
        assert_eq!(r.proxy.frames(), [6], "one attempt, never retried");
        assert!(r.driver.connected(), "an exception is an answer: the connection is fine");
    }
    for code in [0x01, 0x02, 0x03, 0x04, 0x06, 0x08, 0x0A] {
        let mut r = rig(json!({})).await;
        r.slave.set_behaviour(SlaveBehaviour::RejectWrites(code));
        let out = send(&mut r, "400007", DType::Int16, Value::Int(5)).await;
        assert!(matches!(&out, WriteOutcome::Rejected { .. }), "{code:02x}: {out:?}");
    }
}

#[tokio::test]
async fn no_answer_or_a_lost_connection_after_sending_is_unknown_and_not_retried() {
    let mut r = rig(json!({})).await;
    r.slave.set_behaviour(SlaveBehaviour::SwallowWriteReplies);
    let out = send(&mut r, "400007", DType::Int16, Value::Int(5)).await;
    assert!(matches!(&out, WriteOutcome::Unknown { reason } if reason.contains("no reply")), "{out:?}");
    assert_eq!(r.slave.holding(6), 5, "the slave did take it: the read-back is what tells");
    assert_eq!(r.proxy.frames(), [6], "exactly one frame");
    assert!(!r.driver.connected(), "the connection is dropped so the next request starts clean");

    let mut r = rig(json!({})).await;
    r.slave.set_behaviour(SlaveBehaviour::DropOnWrite);
    let out = send(&mut r, "000005", DType::Bool, Value::Bool(true)).await;
    assert!(matches!(out, WriteOutcome::Unknown { .. }), "{out:?}");
    assert_eq!(r.proxy.frames(), [5]);
}

#[test]
fn the_refusal_the_pipeline_asks_for_comes_from_the_driver() {
    let d = device(1, json!({}));
    let mut drv = ModbusTcpDriver::new(&d).unwrap();
    let w = drv.as_writer().unwrap();
    assert!(w.refusal(&Tag::new("A", "400001", DType::Uint16)).is_none());
    assert!(w.refusal(&Tag::new("B", "100001", DType::Bool)).is_some());
    assert!(w.refusal(&Tag::new("C", "400001.2", DType::Bool)).is_some());
    let d2 = device(1, json!({"write_mask_register": true}));
    let mut drv2 = ModbusTcpDriver::new(&d2).unwrap();
    assert!(drv2.as_writer().unwrap().refusal(&Tag::new("C", "400001.2", DType::Bool)).is_none());
    assert!(ModbusTcpDriver::new(&device(1, json!({"write_use_fc15": "yes"})))
        .unwrap()
        .as_writer()
        .unwrap()
        .refusal(&Tag::new("A", "400001", DType::Uint16))
        .is_some());
}
