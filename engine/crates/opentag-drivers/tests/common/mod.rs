//! A device and an address for every driver, for the tests that go through all of them. A new driver needs a line in
//! [`address`] and, when no device of it can be built without parameters, one in [`params`].
#![allow(dead_code)] // each test file uses a part

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::Driver;
use opentag_drivers::{compiled_in, create_driver, DRIVERS};
use serde_json::{json, Value as Json};

/// The parameters a device of `driver` needs to be built at all.
fn params(driver: &str) -> Json {
    match driver {
        "modbus_rtu" | "ab_df1" => json!({"serial_port": "/dev/ttyS0"}),
        "simulator" => json!({"memory": {"K1": "2026-11-16T10:15:00Z"}}),
        _ => json!({}),
    }
}

/// An address at which `driver` reads `dtype` if it reads the type anywhere.
pub fn address(driver: &str, dtype: DType) -> &'static str {
    use DType::*;
    match (driver, dtype) {
        ("modbus_tcp" | "modbus_rtu", _) => "400001",
        ("s7", Int8 | Uint8) => "DB1,B0",
        ("s7", Int16) => "DB1,INT0",
        ("s7", Bcd16) => "DB1,W0",
        ("s7", Bcd32) => "DB1,DWORD0",
        ("s7", _) => "DB1,DT0",
        ("ab_logix", _) => "Line1_Value",
        ("ab_pccc" | "ab_df1", Bcd32) => "L9:0",
        ("ab_pccc" | "ab_df1", _) => "N7:0",
        ("melsec_mc" | "omron_fins", _) => "D100",
        ("opcua_client", _) => "ns=2;s=Line1.Value",
        ("simulator", Date) => "K1",
        ("simulator", _) => "CONST(1)",
        ("dnp3", Date) => "AI:1.TIME",
        ("dnp3", _) => "AI:1",
        ("bacnet_ip", _) => "AI:1",
        ("snmp", _) => "1.3.6.1.2.1.1.3.0",
        ("ads", _) => "MAIN.nValue",
        ("enip", _) => "asm:100",
        ("iec104", Date) => "1.1001.TIME",
        ("iec104", _) => "1.1001",
        (other, _) => panic!("the test has no address for the driver {other}"),
    }
}

/// An address at which `driver` reads an array of `int16`, if it reads arrays.
pub fn array_address(driver: &str) -> &'static str {
    match driver {
        "bacnet_ip" => "AO:1.PriorityArray", // a present value is one value
        _ => address(driver, DType::Int16),
    }
}

/// A device of `driver` with what it needs to be built.
pub fn device(driver: &str, tags: Vec<Tag>) -> Device {
    let mut d = Device::new("SITE/PLC", "SITE", "PLC", driver, "192.0.2.10", 502, tags);
    d.params = params(driver).as_object().unwrap().clone();
    d
}

pub fn build(driver: &str) -> Box<dyn Driver> {
    create_driver(&device(driver, vec![])).unwrap_or_else(|e| panic!("{driver}: {e}"))
}

/// A build with some features off still runs these tests, for the drivers it has.
pub fn every_driver_is_compiled_in() -> bool {
    compiled_in().len() == DRIVERS.len()
}
