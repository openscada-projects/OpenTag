//! `bcd16` and `bcd32` over Modbus (KEPServerEX BCD and LBCD, D-470): the address, the decode with every word and
//! byte order, an invalid digit as `bad_decode`, and a read from a Modbus slave over a real socket. The dtypes that
//! have no Modbus address (`int8`, `uint8`, `date`) are refused by the planner with a reason.

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::Driver;
use opentag_core::value::{Quality, Value};
use opentag_driver_modbus_tcp::{decode_block, parse_address, ModbusBlock, ModbusParams, ModbusTcpDriver, Reply};
use opentag_testkit::ModbusSlave;
use serde_json::{json, Value as Json};

fn decode(address: &str, dtype: DType, data: &[u16], params: Json) -> Result<Value, String> {
    let tags = [Tag::new("X", address, dtype)];
    let mut dev = Device::new("SITE/PLC", "SITE", "PLC", "modbus_tcp", "127.0.0.1", 502, tags.to_vec());
    dev.params = params.as_object().unwrap().clone();
    let d = ModbusTcpDriver::new(&dev).unwrap();
    let p = d.plan_tags(&tags);
    assert!(p.invalid.is_empty(), "{:?}", p.invalid);
    let b = p.blocks[0].as_any().downcast_ref::<ModbusBlock>().unwrap().clone();
    decode_block(&b, Reply::Registers(data), &d.params)["X"].clone().map_err(|e| e.reason)
}

#[test]
fn bcd_addresses_take_one_and_two_registers() {
    let p = ModbusParams::default();
    for area in ["400010", "300010"] {
        assert_eq!(parse_address(area, DType::Bcd16, &p).unwrap().count, 1);
        assert_eq!(parse_address(area, DType::Bcd32, &p).unwrap().count, 2);
    }
    assert_eq!(parse_address("400010[3]", DType::Bcd32, &p).unwrap().count, 6);
    // a BCD value is a register: not a coil, not a bit, not a string
    assert!(parse_address("000010", DType::Bcd16, &p).unwrap_err().contains("bool only"));
    assert!(parse_address("400010.3", DType::Bcd16, &p).unwrap_err().contains("must have dtype bool"));
    assert!(parse_address("400010.020H", DType::Bcd32, &p).unwrap_err().contains("needs dtype string"));
}

#[test]
fn the_dtypes_without_a_modbus_form_are_refused_with_the_reason() {
    let p = ModbusParams::default();
    for d in [DType::Int8, DType::Uint8] {
        let e = parse_address("400001", d, &p).unwrap_err();
        assert!(e.contains("a Modbus register is 16 bits") && e.contains("use int16 or uint16"), "{e}");
        assert!(e.starts_with(&format!("modbus address '400001' ({d}):")), "{e}");
    }
    let e = parse_address("400001", DType::Date, &p).unwrap_err();
    assert!(e.contains("Modbus has no date type"), "{e}");
    // the planner reports them as invalid: nothing goes on the wire
    let tags = [
        Tag::new("A", "400001", DType::Int8),
        Tag::new("B", "400002", DType::Uint8),
        Tag::new("C", "400003", DType::Date),
        Tag::new("OK", "400004", DType::Bcd16),
    ];
    let dev = Device::new("S/P", "S", "P", "modbus_tcp", "127.0.0.1", 502, tags.to_vec());
    let plan = ModbusTcpDriver::new(&dev).unwrap().plan_tags(&tags);
    assert_eq!(plan.invalid.keys().map(String::as_str).collect::<Vec<_>>(), ["A", "B", "C"]);
    assert_eq!(plan.blocks.len(), 1);
}

#[test]
fn bcd16_decodes_four_digits_and_refuses_a_nibble_above_nine() {
    assert_eq!(decode("400001", DType::Bcd16, &[0x0000], json!({})), Ok(Value::Int(0)));
    assert_eq!(decode("400001", DType::Bcd16, &[0x1234], json!({})), Ok(Value::Int(1234)));
    assert_eq!(decode("400001", DType::Bcd16, &[0x9999], json!({})), Ok(Value::Int(9999)));
    // the byte order of the device applies before the digits are read
    assert_eq!(decode("400001", DType::Bcd16, &[0x3412], json!({"byte_order_big": false})), Ok(Value::Int(1234)));
    for bad in [0xA000u16, 0x0B00, 0x00C0, 0x000D, 0xFFFF] {
        let e = decode("400001", DType::Bcd16, &[bad], json!({})).unwrap_err();
        assert!(e.contains("is not BCD") && e.contains(&format!("0x{bad:04X}")), "{e}");
        assert!(e.starts_with("400001 (bcd16):"), "{e}");
    }
}

#[test]
fn bcd32_follows_the_word_order_and_refuses_a_nibble_above_nine() {
    // first_word_low (the default): the low four digits come first
    assert_eq!(decode("400001", DType::Bcd32, &[0x5678, 0x1234], json!({})), Ok(Value::Int(12_345_678)));
    assert_eq!(
        decode("400001", DType::Bcd32, &[0x1234, 0x5678], json!({"first_word_low": false})),
        Ok(Value::Int(12_345_678))
    );
    assert_eq!(decode("400001", DType::Bcd32, &[0x9999, 0x9999], json!({})), Ok(Value::Int(99_999_999)));
    assert_eq!(decode("400001", DType::Bcd32, &[0x0000, 0x0000], json!({})), Ok(Value::Int(0)));
    for (lo, hi) in [(0x000Au16, 0u16), (0, 0xF000), (0x0A00, 0x1234)] {
        let e = decode("400001", DType::Bcd32, &[lo, hi], json!({})).unwrap_err();
        assert!(e.contains("is not BCD"), "{e}");
    }
}

#[test]
fn an_array_of_bcd_is_bad_as_a_whole_when_one_element_is_not_bcd() {
    assert_eq!(
        decode("400001[3]", DType::Bcd16, &[0x0001, 0x0020, 0x0300], json!({})),
        Ok(Value::List(vec![Value::Int(1), Value::Int(20), Value::Int(300)]))
    );
    assert!(decode("400001[3]", DType::Bcd16, &[0x0001, 0x00A0, 0x0300], json!({})).unwrap_err().contains("0x00A0"));
}

#[tokio::test]
async fn bcd_registers_are_read_from_a_slave_and_a_bad_digit_is_bad_decode() {
    let slave = ModbusSlave::start().await.unwrap();
    // 400011 = wire address 10
    slave.set_holding(10, 0x4321);
    slave.set_holding(11, 0x5678);
    slave.set_holding(12, 0x1234);
    slave.set_holding(13, 0x12F4);
    let tags = vec![
        Tag::new("COUNT", "400011", DType::Bcd16),
        Tag::new("TOTAL", "400012", DType::Bcd32),
        Tag::new("BROKEN", "400014", DType::Bcd16),
        Tag::new("PLAIN", "400011", DType::Uint16),
    ];
    let host = slave.addr().ip().to_string();
    let dev = Device::new("S/P", "S", "P", "modbus_tcp", &host, slave.addr().port().into(), tags);
    let mut d = ModbusTcpDriver::new(&dev).unwrap();
    let refs: Vec<&Tag> = dev.tags.iter().collect();
    let plan = d.plan(&refs);
    assert!(plan.invalid.is_empty(), "{:?}", plan.invalid);
    d.connect().await.unwrap();
    let mut got = std::collections::HashMap::new();
    for b in &plan.blocks {
        got.extend(d.read(b.as_ref()).await.unwrap());
    }
    d.close().await;
    assert_eq!(got["COUNT"].value, Some(Value::Int(4321)));
    assert_eq!(got["TOTAL"].value, Some(Value::Int(12_345_678)));
    assert_eq!(got["PLAIN"].value, Some(Value::Int(0x4321)), "the same register as a plain word");
    assert_eq!((got["BROKEN"].quality, got["BROKEN"].value.clone()), (Quality::BadDecode, None));
    assert_eq!(got["COUNT"].quality, Quality::Good);
}
