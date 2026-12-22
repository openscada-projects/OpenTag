//! Kepware Modbus Ethernet addresses.

use opentag_core::config::DType;
use opentag_driver_modbus_tcp::{parse_address, ModbusParams};
use serde_json::json;

fn default() -> ModbusParams {
    ModbusParams::default()
}

fn params(v: serde_json::Value) -> ModbusParams {
    ModbusParams::from_map(v.as_object().unwrap()).unwrap()
}

#[test]
fn area_function_code_and_zero_based_address() {
    let cases = [
        ("400045", DType::Float32, "holding", 3, 45, 44),
        ("40002", DType::Float32, "holding", 3, 2, 1),
        ("400001", DType::Uint16, "holding", 3, 1, 0),
        ("465536", DType::Uint16, "holding", 3, 65536, 65535),
        ("300001", DType::Int16, "input", 4, 1, 0),
        ("30010", DType::Uint16, "input", 4, 10, 9),
        ("000139", DType::Bool, "coil", 1, 139, 138),
        ("00205", DType::Bool, "coil", 1, 205, 204),
        ("000001", DType::Bool, "coil", 1, 1, 0),
        ("10001", DType::Bool, "discrete", 2, 1, 0),
        ("100017", DType::Bool, "discrete", 2, 17, 16),
    ];
    for (address, dtype, area, fc, reference, proto) in cases {
        let a = parse_address(address, dtype, &default()).unwrap();
        assert_eq!((a.area, a.fc, a.reference, a.address), (area, fc, reference, proto), "{address}");
        assert_eq!(a.dtype, dtype);
        assert_eq!(a.bit, None);
        assert!(a.dims.is_empty());
    }
}

#[test]
fn zero_based_off_uses_reference_as_protocol_address() {
    let p = ModbusParams { zero_based: false, ..default() };
    assert_eq!(parse_address("400045", DType::Float32, &p).unwrap().address, 45);
    assert_eq!(parse_address("00001", DType::Bool, &p).unwrap().address, 1);
    assert_eq!(parse_address("400000", DType::Uint16, &p).unwrap().address, 0);
}

#[test]
fn params_accepts_a_plain_map_and_ignores_unknown_keys() {
    let p = params(json!({"zero_based": false, "unit_id": 3, "something_else": 1}));
    assert_eq!(parse_address("400045", DType::Float32, &p).unwrap().address, 45);
    assert_eq!(parse_address("400045", DType::Float32, &params(json!({}))).unwrap().address, 44);
    // a project file edited by hand may say 0/1 for booleans; null means "default"
    let p = params(json!({"zero_based": 0, "max_holding": null}));
    assert!(!p.zero_based);
    assert_eq!(p.max_holding, 64);
}

#[test]
fn whitespace_is_stripped() {
    assert_eq!(parse_address("  400045 ", DType::Float32, &default()).unwrap().address, 44);
}

#[test]
fn register_count_from_dtype() {
    for (dtype, count) in [
        (DType::Int16, 1),
        (DType::Uint16, 1),
        (DType::Int32, 2),
        (DType::Uint32, 2),
        (DType::Float32, 2),
        (DType::Int64, 4),
        (DType::Uint64, 4),
        (DType::Float64, 4),
    ] {
        assert_eq!(parse_address("400010", dtype, &default()).unwrap().count, count);
        assert_eq!(parse_address("300010", dtype, &default()).unwrap().count, count);
    }
}

#[test]
fn bool_on_coil_or_discrete_is_one_bit() {
    assert_eq!(parse_address("000010", DType::Bool, &default()).unwrap().count, 1);
    assert_eq!(parse_address("100010", DType::Bool, &default()).unwrap().count, 1);
}

#[test]
fn bit_in_register_zero_based_bit() {
    for (address, proto, bit) in
        [("40001.3", 0, 3), ("40001.11", 0, 11), ("400005.0", 4, 0), ("400005.15", 4, 15), ("300002.7", 1, 7)]
    {
        let a = parse_address(address, DType::Bool, &default()).unwrap();
        assert_eq!((a.address, a.count, a.bit), (proto, 1, Some(bit)), "{address}");
    }
}

#[test]
fn bit_one_based_when_zero_based_bit_off() {
    let p = ModbusParams { zero_based_bit: false, ..default() };
    assert_eq!(parse_address("400001.1", DType::Bool, &p).unwrap().bit, Some(0));
    assert_eq!(parse_address("400001.16", DType::Bool, &p).unwrap().bit, Some(15));
    assert!(parse_address("400001.0", DType::Bool, &p).unwrap_err().contains("bit"));
}

#[test]
fn modicon_bit_order_reverses_bits() {
    let p = ModbusParams { modicon_bit_order: true, ..default() };
    assert_eq!(parse_address("400001.0", DType::Bool, &p).unwrap().bit, Some(15));
    assert_eq!(parse_address("400001.15", DType::Bool, &p).unwrap().bit, Some(0));
    let p1 = ModbusParams { modicon_bit_order: true, zero_based_bit: false, ..default() };
    assert_eq!(parse_address("400001.1", DType::Bool, &p1).unwrap().bit, Some(15));
    assert_eq!(parse_address("400001.16", DType::Bool, &p1).unwrap().bit, Some(0));
}

#[test]
fn bit_out_of_range() {
    assert!(parse_address("400001.16", DType::Bool, &default()).unwrap_err().contains("bit"));
}

#[test]
fn arrays() {
    let a = parse_address("400001[4]", DType::Uint16, &default()).unwrap();
    assert_eq!((a.address, a.count, a.dims.clone()), (0, 4, vec![4]));
    let a = parse_address("400011[3]", DType::Float32, &default()).unwrap();
    assert_eq!((a.address, a.count, a.dims.clone()), (10, 6, vec![3]));
    let a = parse_address("400001 [2][3]", DType::Float32, &default()).unwrap();
    assert_eq!((a.count, a.dims.clone()), (12, vec![2, 3]));
    let a = parse_address("000001[16]", DType::Bool, &default()).unwrap();
    assert_eq!((a.fc, a.address, a.count, a.dims.clone()), (1, 0, 16, vec![16]));
}

#[test]
fn strings_hilo_and_lohi() {
    let a = parse_address("400001.020H", DType::String, &default()).unwrap();
    assert_eq!((a.fc, a.address, a.count, a.str_len, a.str_order), (3, 0, 10, Some(20), Some("H")));
    let a = parse_address("300101.005l", DType::String, &default()).unwrap();
    assert_eq!((a.fc, a.address, a.count, a.str_len, a.str_order), (4, 100, 3, Some(5), Some("L")));
}

#[test]
fn invalid_addresses_raise_clear_errors() {
    let cases = [
        ("", DType::Uint16, "empty"),
        ("abc", DType::Uint16, "not a Modbus address"),
        ("4001", DType::Uint16, "5 or 6 digits"),
        ("4000011", DType::Uint16, "5 or 6 digits"),
        ("500001", DType::Uint16, "prefix"),
        ("200001", DType::Uint16, "prefix"),
        ("400000", DType::Uint16, "reference 0"),
        ("465537", DType::Uint16, "65536"),
        ("465536", DType::Float32, "65535"),
        ("400001", DType::Bool, "bit"),
        ("000001", DType::Uint16, "bool"),
        ("100001", DType::Float32, "bool"),
        ("000001.1", DType::Bool, "register"),
        ("400001.3", DType::Uint16, "bool"),
        ("400001.3[2]", DType::Bool, "array"),
        ("400001[0]", DType::Uint16, "array"),
        ("400001[2]", DType::Bool, "bit"),
        ("400001", DType::String, "length"),
        ("400001.20", DType::String, "H or L"),
        ("400001.000H", DType::String, "length"),
        ("400001.251H", DType::String, "length"),
        ("400001.020H", DType::Uint16, "string"),
        ("000001.020H", DType::String, "register"),
        ("400001.020H[2]", DType::String, "array"),
    ];
    for (address, dtype, needle) in cases {
        let err = parse_address(address, dtype, &default()).unwrap_err();
        assert!(err.contains(needle), "{address:?} {dtype}: {err}");
        if !address.is_empty() {
            assert!(err.contains(address), "message names the address: {err}");
        }
    }
}

#[test]
fn a_message_names_the_address_the_dtype_and_the_reason() {
    assert_eq!(
        parse_address("500001", DType::Uint16, &default()).unwrap_err(),
        "modbus address '500001' (uint16): unknown area prefix '5' \
         (0 = coil, 1 = discrete input, 3 = input register, 4 = holding register)"
    );
    assert_eq!(
        parse_address("465536", DType::Float32, &default()).unwrap_err(),
        "modbus address '465536' (float32): needs 2 registers from protocol address 65535, past the last address 65535"
    );
}

#[test]
fn bad_params_raise() {
    let err = ModbusParams::from_map(json!({"zero_based": "maybe"}).as_object().unwrap()).unwrap_err();
    assert_eq!(err, "modbus_tcp param zero_based='maybe': expected true or false");
    let err = ModbusParams::from_map(json!({"max_holding": 0}).as_object().unwrap()).unwrap_err();
    assert_eq!(err, "modbus_tcp param max_holding=0: must be >= 1");
    let err = ModbusParams::from_map(json!({"max_gap": -1}).as_object().unwrap()).unwrap_err();
    assert!(err.contains("max_gap"));
    let err = ModbusParams::from_map(json!({"max_input": 5.0}).as_object().unwrap()).unwrap_err();
    assert_eq!(err, "modbus_tcp param max_input=5.0: expected an integer");
    let err = ModbusParams::from_map(json!({"nonnormal_float": "nan"}).as_object().unwrap()).unwrap_err();
    assert_eq!(err, "modbus_tcp param nonnormal_float='nan': expected one of ('zero', 'unmodified')");
    let err = ModbusParams::from_map(json!({"unit_id": 256}).as_object().unwrap()).unwrap_err();
    assert_eq!(err, "modbus_tcp param unit_id=256: must be 0..255");
}
