//! Typed view of `Device.params` for dnp3 (docs/driver_params.md). Unknown keys are ignored; `null` means the
//! default. Defaults follow KEPServerEX's DNP3 Client where it has the setting.

use serde_json::{Map, Value as Json};

use opentag_core::config::Device;
use opentag_core::pyfmt::py_repr_json;
use opentag_dnp3::app::Classes;

/// Highest data link address a station may use (65520..65535 are reserved).
pub const MAX_ADDRESS: i64 = 65_519;
pub const ANALOG_VARIATIONS: std::ops::RangeInclusive<i64> = 0..=6;

/// Which time an event's value is stamped with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceTime {
    /// The outstation's, unless it says its clock is not set (IIN1.4 NEED_TIME, or an unsynchronised time base).
    Auto,
    Always,
    /// The time the reply arrived.
    Never,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DnpParams {
    pub master_address: u16,
    pub outstation_address: u16,
    /// Seconds between integrity polls; 0 = only at connect and when the outstation calls for one.
    pub integrity_interval_s: u32,
    /// The classes an event poll asks for. None selected: every scan reads class 0 (static data) instead.
    pub event_classes: Classes,
    /// Send ENABLE_UNSOLICITED for the selected classes after connecting.
    pub unsolicited: bool,
    /// 0: the outstation's default static analog variation; 1..6: also ask for g30 in this variation.
    pub analog_variation: u8,
    pub device_time: DeviceTime,
    /// `update_mode: subscribe` (D-495): events are delivered between scans (event polls of their own, and the
    /// outstation's unsolicited responses when `unsolicited` is on), every one of them with its own time.
    pub subscribe: bool,
    /// Milliseconds between event polls (a class 1/2/3 read) of a subscribed device; 0 = none (unsolicited only).
    pub event_poll_ms: u32,
}

/// Default of `event_poll_ms`, and its limits.
pub const EVENT_POLL_DEFAULT_MS: i64 = 1000;
pub const EVENT_POLL_MIN_MS: i64 = 50;
pub const EVENT_POLL_MAX_MS: i64 = 3_600_000;

fn get<'a>(p: &'a Map<String, Json>, key: &str) -> Option<&'a Json> {
    p.get(key).filter(|v| !v.is_null())
}

fn int(p: &Map<String, Json>, key: &str, lo: i64, hi: i64, default: i64) -> Result<i64, String> {
    match get(p, key) {
        None => Ok(default),
        Some(v) => match v.as_i64() {
            Some(n) if (lo..=hi).contains(&n) => Ok(n),
            Some(n) => Err(format!("dnp3 param {key}={n}: must be {lo}..{hi}")),
            None => Err(format!("dnp3 param {key}={}: expected an integer", py_repr_json(v))),
        },
    }
}

fn boolean(p: &Map<String, Json>, key: &str, default: bool) -> Result<bool, String> {
    match get(p, key) {
        None => Ok(default),
        Some(Json::Bool(b)) => Ok(*b),
        Some(v) => Err(format!("dnp3 param {key}={}: expected true or false", py_repr_json(v))),
    }
}

impl DnpParams {
    pub fn from_device(device: &Device) -> Result<Self, String> {
        let p = &device.params;
        let master_address = int(p, "master_address", 0, MAX_ADDRESS, 3)? as u16;
        let outstation_address = int(p, "outstation_address", 0, MAX_ADDRESS, 4)? as u16;
        if master_address == outstation_address {
            return Err(format!(
                "dnp3: master_address and outstation_address are both {master_address}; they must differ"
            ));
        }
        let device_time = match get(p, "device_time") {
            None => DeviceTime::Auto,
            Some(v) => match v.as_str() {
                Some("auto") => DeviceTime::Auto,
                Some("always") => DeviceTime::Always,
                Some("never") => DeviceTime::Never,
                _ => return Err(format!("dnp3 param device_time={}: must be auto, always or never", py_repr_json(v))),
            },
        };
        let subscribe = match get(p, "update_mode") {
            None => false,
            Some(v) => match v.as_str().map(str::to_lowercase).as_deref() {
                Some("poll") => false,
                Some("subscribe") => true,
                _ => return Err(format!("dnp3 param update_mode={}: must be poll or subscribe", py_repr_json(v))),
            },
        };
        let unsolicited = boolean(p, "unsolicited", false)?;
        let event_poll_ms = match get(p, "event_poll_ms").and_then(Json::as_i64) {
            Some(0) => 0,
            _ => int(p, "event_poll_ms", EVENT_POLL_MIN_MS, EVENT_POLL_MAX_MS, EVENT_POLL_DEFAULT_MS)? as u32,
        };
        let event_classes = Classes {
            c1: boolean(p, "class1_events", true)?,
            c2: boolean(p, "class2_events", true)?,
            c3: boolean(p, "class3_events", true)?,
        };
        if subscribe && event_poll_ms == 0 && !(unsolicited && event_classes.any()) {
            return Err(
                "dnp3: update_mode subscribe with event_poll_ms 0 needs unsolicited: true and at least one of \
                 class1_events, class2_events, class3_events: nothing else would ever report an event"
                    .into(),
            );
        }
        Ok(Self {
            master_address,
            outstation_address,
            integrity_interval_s: int(p, "integrity_interval_s", 0, 2_592_000, 3600)? as u32,
            event_classes,
            unsolicited,
            analog_variation: int(p, "analog_variation", *ANALOG_VARIATIONS.start(), *ANALOG_VARIATIONS.end(), 0)?
                as u8,
            device_time,
            subscribe,
            event_poll_ms,
        })
    }
}
