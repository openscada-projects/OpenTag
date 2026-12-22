//! `Device.params` of an `ab_df1` device. Its numbers and flags may also be text, as they are in many exported projects.

use std::fmt::Display;
use std::ops::RangeInclusive;

use serde_json::{Map, Value as Json};

use opentag_core::params::Params;
use opentag_core::pyfmt::py_repr_json;

use crate::frame::Check;
use crate::request::{FNC_TYPED_READ_2, FNC_TYPED_READ_3};

pub const MAX_STATION: u8 = 254;
pub const DEFAULT_ACK_TIMEOUT_MS: i64 = 1000;

/// A whole number, also one written as text.
fn int<T>(p: &Params, key: &str, range: RangeInclusive<T>) -> Result<Option<T>, String>
where
    T: TryFrom<i64> + PartialOrd + Display,
{
    let n = match p.get(key) {
        Some(Json::String(s)) => s.trim().parse::<i64>().map_err(|_| p.bad(key, "expected an integer"))?,
        _ => return p.int(key, range),
    };
    let found = T::try_from(n).ok().filter(|n| range.contains(n));
    found.map(Some).ok_or_else(|| format!("ab_df1 param {key}={n}: must be {}..{}", range.start(), range.end()))
}

/// `true` or `false`, 1 or 0, or one of the words for them.
fn boolean(p: &Params, key: &str, default: bool) -> Result<bool, String> {
    match p.get(key).and_then(Json::as_str) {
        None => p.flag(key, default),
        Some(s) => match s.trim().to_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Ok(true),
            "false" | "no" | "off" | "0" => Ok(false),
            _ => Err(p.bad(key, "expected true or false")),
        },
    }
}

/// The value as lower case text: `162` and `"A2"` are both names of a function.
fn lower(v: &Json) -> String {
    v.as_str().map(|s| s.trim().to_lowercase()).unwrap_or_else(|| py_repr_json(v).to_lowercase())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Df1Params {
    /// destination station (KEPServer device id)
    pub station: u8,
    /// our station number on the link
    pub src_station: u8,
    pub error_check: Check,
    /// `None` = auto: room for every ENQ retry
    pub ack_timeout_ms: Option<i64>,
    pub nak_retries: u32,
    pub enq_retries: u32,
    pub read_fnc: u8,
    pub duplicate_detect: bool,
    pub close_on_timeout: bool,
}

impl Df1Params {
    pub fn from_map(params: &Map<String, Json>) -> Result<Self, String> {
        let p = Params::new("ab_df1", params);
        let error_check = match p.get("error_check").map(lower).as_deref() {
            None | Some("") => Check::Crc,
            Some(name) => Check::parse(name).map_err(|_| p.bad("error_check", "must be crc or bcc"))?,
        };
        let read_fnc = match p.get("read_fnc").map(lower).as_deref() {
            None | Some("a2" | "0xa2" | "162") => FNC_TYPED_READ_3,
            Some("a1" | "0xa1" | "161") => FNC_TYPED_READ_2,
            _ => return Err(p.bad("read_fnc", "must be a2 or a1")),
        };
        Ok(Self {
            station: int(&p, "station", 0..=MAX_STATION)?.unwrap_or(1),
            src_station: int(&p, "src_station", 0..=MAX_STATION)?.unwrap_or(0),
            error_check,
            ack_timeout_ms: int(&p, "ack_timeout_ms", 1..=60_000)?,
            nak_retries: int(&p, "nak_retries", 0..=20)?.unwrap_or(3),
            enq_retries: int(&p, "enq_retries", 0..=20)?.unwrap_or(3),
            read_fnc,
            duplicate_detect: boolean(&p, "duplicate_detect", true)?,
            close_on_timeout: boolean(&p, "close_on_timeout", false)?,
        })
    }

    /// `ack_timeout_ms` if set, else `timeout_ms / (enq_retries + 1)` capped at 1000 ms: one wait
    /// for the ACK plus one per ENQ must fit in the attempt, or the ENQ retries never happen.
    pub fn effective_ack_timeout_ms(&self, timeout_ms: i64) -> i64 {
        if let Some(ms) = self.ack_timeout_ms {
            return ms;
        }
        (timeout_ms.max(1) / (i64::from(self.enq_retries) + 1)).clamp(1, DEFAULT_ACK_TIMEOUT_MS)
    }
}

/// Load-time check: an explicit `ack_timeout_ms` that leaves no room for the ENQ retries.
pub fn timing_warning(device: &opentag_core::config::Device) -> Option<String> {
    let p = Df1Params::from_map(&device.params).ok()?;
    let ack = p.ack_timeout_ms?;
    if p.enq_retries == 0 {
        return None;
    }
    let timeout = device.timeout_ms.max(1);
    let retries = i64::from(p.enq_retries);
    if ack * (retries + 1) <= timeout {
        return None;
    }
    let fit = (timeout / ack - 1).clamp(0, retries);
    Some(format!(
        "{}: ack_timeout_ms={ack} with timeout_ms={}: only {fit} of enq_retries={retries} ENQ(s) fit in one attempt, so a lost frame fails early; use ack_timeout_ms <= {} or leave it unset (auto)",
        device.id,
        device.timeout_ms,
        timeout / (retries + 1)
    ))
}
