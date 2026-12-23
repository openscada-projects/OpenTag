//! Typed view of `Device.params` for s7 (docs/driver_params.md).

use serde_json::{Map, Value as Json};

use opentag_core::device_time::DeviceZone;
use opentag_core::dtypes::NonNormal;
use opentag_core::params::Params;

/// S7 response overhead: 12 header + 2 parameter + 4 data item header.
pub const READ_OVERHEAD: usize = 18;
/// Kepware's range; classic S7comm PDUs are 240..960 bytes.
pub const MIN_PDU: usize = 240;
pub const MAX_PDU: usize = 960;
pub const DEFAULT_CONNECTION_TYPE: u8 = 3; // Kepware default "PC"

#[derive(Debug, Clone, PartialEq)]
pub struct S7Params {
    pub rack: u8,
    pub slot: u8,
    pub max_pdu: usize,
    /// Remote TSAP connection type: 1 PG, 2 OP, 3 PC / S7 basic.
    pub connection_type: u8,
    pub byte_order_big: bool,
    pub max_gap: usize,
    pub nonnormal_float: NonNormal,
    /// Whose clock the PLC's date values are in (`device_timezone`, DEV-13): a `date` tag is that local time as UTC.
    pub zone: DeviceZone,
}

impl Default for S7Params {
    fn default() -> Self {
        Self {
            rack: 0,
            slot: 1,
            max_pdu: 480,
            connection_type: DEFAULT_CONNECTION_TYPE,
            byte_order_big: true,
            max_gap: 16,
            nonnormal_float: NonNormal::Zero,
            zone: DeviceZone::Utc,
        }
    }
}

pub fn connection_type_name(t: u8) -> &'static str {
    match t {
        1 => "PG",
        2 => "OP",
        _ => "PC (S7 basic)",
    }
}

impl S7Params {
    /// Largest block in bytes for the planned PDU.
    pub fn max_span(&self) -> usize {
        self.max_pdu - READ_OVERHEAD
    }

    pub fn from_map(params: &Map<String, Json>) -> Result<Self, String> {
        let p = Params::new("s7", params);
        let d = Self::default();
        Ok(Self {
            rack: p.int("rack", 0..=7)?.unwrap_or(d.rack),
            slot: p.int("slot", 0..=31)?.unwrap_or(d.slot),
            max_pdu: p.int("max_pdu", MIN_PDU..=MAX_PDU)?.unwrap_or(d.max_pdu),
            connection_type: connection_type(&p)?,
            byte_order_big: p.flag("byte_order_big", d.byte_order_big)?,
            max_gap: p.at_least("max_gap", 0)?.unwrap_or(d.max_gap),
            nonnormal_float: p.nonnormal_float()?,
            zone: p.device_zone()?,
        })
    }
}

/// Kepware Link Type -> S7 connection type (first byte of the remote TSAP), D-050.
fn connection_type(p: &Params) -> Result<u8, String> {
    let found = match p.get("link_type") {
        None => Some(DEFAULT_CONNECTION_TYPE),
        Some(Json::String(s)) => match s.trim().to_uppercase().replace(['-', ' '], "").as_str() {
            "PG" => Some(1),
            "OP" => Some(2),
            "PC" | "BASIC" | "S7BASIC" => Some(3),
            _ => None,
        },
        Some(v) => v.as_u64().and_then(|n| u8::try_from(n).ok()).filter(|n| (1..=3).contains(n)),
    };
    found.ok_or_else(|| p.bad("link_type", "expected 1 (PG), 2 (OP), 3 (PC), a name, or null"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(v: Json) -> Result<S7Params, String> {
        S7Params::from_map(v.as_object().unwrap())
    }

    #[test]
    fn defaults_and_forms() {
        assert_eq!(p(json!({})).unwrap(), S7Params::default());
        assert!(!p(json!({"byte_order_big": 0})).unwrap().byte_order_big);
        assert_eq!(p(json!({"link_type": "pg"})).unwrap().connection_type, 1);
        assert_eq!(p(json!({"link_type": "S7-Basic"})).unwrap().connection_type, 3);
        assert_eq!(p(json!({"link_type": 2, "slot": null})).unwrap().connection_type, 2);
    }

    #[test]
    fn refused_with_the_python_text() {
        assert_eq!(p(json!({"rack": 8})).unwrap_err(), "s7 param rack=8: must be 0..7");
        assert_eq!(p(json!({"slot": true})).unwrap_err(), "s7 param slot=True: expected an integer");
        assert_eq!(p(json!({"max_pdu": 100})).unwrap_err(), "s7 param max_pdu=100: must be 240..960");
        assert_eq!(
            p(json!({"link_type": 4})).unwrap_err(),
            "s7 param link_type=4: expected 1 (PG), 2 (OP), 3 (PC), a name, or null"
        );
        assert_eq!(
            p(json!({"nonnormal_float": "nan"})).unwrap_err(),
            "s7 param nonnormal_float='nan': expected one of ('zero', 'unmodified')"
        );
    }
}
