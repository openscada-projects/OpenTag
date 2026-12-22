//! Typed view of `Device.params` for modbus_tcp and modbus_rtu, with the documented defaults (docs/driver_params.md).

use serde_json::{Map, Value as Json};

use opentag_core::dtypes::NonNormal;
use opentag_core::params::Params;

/// Protocol limits per request (Modbus spec).
pub fn protocol_max(fc: u8) -> u32 {
    match fc {
        1 | 2 => 2000,
        _ => 125,
    }
}

pub const BITS_PER_REGISTER: u32 = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModbusParams {
    pub unit_id: i64,
    pub zero_based: bool,
    pub zero_based_bit: bool,
    pub modicon_bit_order: bool,
    pub byte_order_big: bool,
    pub first_word_low: bool,
    pub first_dword_low: bool,
    pub max_coils: i64,
    pub max_discrete: i64,
    pub max_input: i64,
    pub max_holding: i64,
    /// registers
    pub max_gap: i64,
    /// coils/discrete; None = max_gap * 16
    pub max_gap_bits: Option<i64>,
    pub close_on_timeout: bool,
    pub nonnormal_float: NonNormal,
}

impl Default for ModbusParams {
    fn default() -> Self {
        Self {
            unit_id: 0,
            zero_based: true,
            zero_based_bit: true,
            modicon_bit_order: false,
            byte_order_big: true,
            first_word_low: true,
            first_dword_low: true,
            max_coils: 64,
            max_discrete: 64,
            max_input: 64,
            max_holding: 64,
            max_gap: 4,
            max_gap_bits: None,
            close_on_timeout: true,
            nonnormal_float: NonNormal::Zero,
        }
    }
}

impl ModbusParams {
    pub fn from_map(params: &Map<String, Json>) -> Result<Self, String> {
        let p = Params::new("modbus_tcp", params);
        let d = Self::default();
        Ok(Self {
            unit_id: p.int("unit_id", 0..=255)?.unwrap_or(d.unit_id),
            zero_based: p.flag("zero_based", d.zero_based)?,
            zero_based_bit: p.flag("zero_based_bit", d.zero_based_bit)?,
            modicon_bit_order: p.flag("modicon_bit_order", d.modicon_bit_order)?,
            byte_order_big: p.flag("byte_order_big", d.byte_order_big)?,
            first_word_low: p.flag("first_word_low", d.first_word_low)?,
            first_dword_low: p.flag("first_dword_low", d.first_dword_low)?,
            max_coils: p.at_least("max_coils", 1)?.unwrap_or(d.max_coils),
            max_discrete: p.at_least("max_discrete", 1)?.unwrap_or(d.max_discrete),
            max_input: p.at_least("max_input", 1)?.unwrap_or(d.max_input),
            max_holding: p.at_least("max_holding", 1)?.unwrap_or(d.max_holding),
            max_gap: p.at_least("max_gap", 0)?.unwrap_or(d.max_gap),
            max_gap_bits: p.at_least("max_gap_bits", 0)?,
            close_on_timeout: p.flag("close_on_timeout", d.close_on_timeout)?,
            nonnormal_float: p.nonnormal_float()?,
        })
    }

    pub fn limit_param(fc: u8) -> &'static str {
        match fc {
            1 => "max_coils",
            2 => "max_discrete",
            3 => "max_holding",
            _ => "max_input",
        }
    }

    pub fn limit_value(&self, fc: u8) -> i64 {
        match fc {
            1 => self.max_coils,
            2 => self.max_discrete,
            3 => self.max_holding,
            _ => self.max_input,
        }
    }

    /// Largest request for this function code: device setting, capped at the protocol limit.
    pub fn max_span(&self, fc: u8) -> u32 {
        self.limit_value(fc).min(protocol_max(fc) as i64) as u32
    }

    /// Unused registers (FC03/04) or bits (FC01/02) allowed between merged tags.
    pub fn max_gap_for(&self, fc: u8) -> i64 {
        if fc == 1 || fc == 2 {
            self.max_gap_bits.unwrap_or(self.max_gap * BITS_PER_REGISTER as i64)
        } else {
            self.max_gap
        }
    }
}
