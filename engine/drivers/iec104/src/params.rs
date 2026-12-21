//! Typed view of `Device.params` for iec104 (docs/driver_params.md). Unknown keys are ignored; `null` means the
//! default. The timers and windows have the standard names and values of IEC 60870-5-104 (k, w, t0 to t3).

use std::str::FromStr;
use std::time::Duration;

use chrono_tz::Tz;
use serde_json::{Map, Value as Json};

use opentag_core::config::Device;
use opentag_core::pyfmt::py_repr_json;

#[derive(Debug, Clone, PartialEq)]
pub struct Iec104Params {
    /// The stations (common addresses) that are interrogated; the common addresses the tags name are added.
    pub common_addresses: Vec<u16>,
    pub originator: u8,
    pub k: u16,
    pub w: u16,
    /// Connection establishment (TCP connect).
    pub t0: Duration,
    /// Acknowledgement of a sent I frame, STARTDT or TESTFR.
    pub t1: Duration,
    /// Acknowledge received I frames with an S frame after this long without one of our own.
    pub t2: Duration,
    /// Idle time before the test frame.
    pub t3: Duration,
    /// Seconds between general interrogations; 0 = only at connect and after an end of initialisation.
    pub gi_interval_s: u32,
    /// Seconds between counter interrogations; 0 = only at connect. They are sent only when a tag reads a counter.
    pub counter_interval_s: u32,
    /// An interrogation must be confirmed and terminated within this time.
    pub gi_timeout: Duration,
    /// The zone the station's CP24/CP56 times are in.
    pub time_zone: Tz,
    /// Use the station's time tags as `source_ts` (false: the arrival time).
    pub use_device_time: bool,
}

fn get<'a>(p: &'a Map<String, Json>, key: &str) -> Option<&'a Json> {
    p.get(key).filter(|v| !v.is_null())
}

fn int(p: &Map<String, Json>, key: &str, lo: i64, hi: i64, default: i64) -> Result<i64, String> {
    match get(p, key) {
        None => Ok(default),
        Some(v) => match v.as_i64() {
            Some(n) if (lo..=hi).contains(&n) => Ok(n),
            Some(n) => Err(format!("iec104 param {key}={n}: must be {lo}..{hi}")),
            None => Err(format!("iec104 param {key}={}: expected an integer", py_repr_json(v))),
        },
    }
}

/// Seconds, whole or fractional. The standard allows 1..=255 (t3 up to 172800); a fraction down to 0.05 is for tests.
fn seconds(p: &Map<String, Json>, key: &str, hi: f64, default: f64) -> Result<Duration, String> {
    let s = match get(p, key) {
        None => default,
        Some(v) => {
            v.as_f64().ok_or_else(|| format!("iec104 param {key}={}: expected a number of seconds", py_repr_json(v)))?
        }
    };
    if !(0.05..=hi).contains(&s) {
        return Err(format!("iec104 param {key}={s}: must be 0.05..{hi} seconds"));
    }
    Ok(Duration::from_secs_f64(s))
}

fn boolean(p: &Map<String, Json>, key: &str, default: bool) -> Result<bool, String> {
    match get(p, key) {
        None => Ok(default),
        Some(Json::Bool(b)) => Ok(*b),
        Some(v) => Err(format!("iec104 param {key}={}: expected true or false", py_repr_json(v))),
    }
}

impl Iec104Params {
    pub fn from_device(device: &Device) -> Result<Self, String> {
        let p = &device.params;
        let common_addresses = match get(p, "common_addresses") {
            None => vec![1],
            Some(Json::Array(a)) => {
                let mut out = Vec::new();
                for v in a {
                    match v.as_i64() {
                        Some(n) if (1..=65534).contains(&n) => out.push(n as u16),
                        _ => {
                            return Err(format!(
                                "iec104 param common_addresses: {} is not a common address (1..65534)",
                                py_repr_json(v)
                            ))
                        }
                    }
                }
                out.sort_unstable();
                out.dedup();
                out
            }
            Some(v) => {
                return Err(format!("iec104 param common_addresses={}: expected a list of numbers", py_repr_json(v)))
            }
        };
        let k = int(p, "k", 1, 32767, 12)? as u16;
        let w = int(p, "w", 1, 32767, 8)? as u16;
        if w > k {
            return Err(format!("iec104: w={w} is larger than k={k}: the station would never be acknowledged in time"));
        }
        let t1 = seconds(p, "t1_s", 255.0, 15.0)?;
        let t2 = seconds(p, "t2_s", 255.0, 10.0)?;
        if t2 >= t1 {
            return Err(format!("iec104: t2_s={} must be smaller than t1_s={}", t2.as_secs_f64(), t1.as_secs_f64()));
        }
        let time_zone = match get(p, "time_zone") {
            None => Tz::UTC,
            Some(v) => v.as_str().and_then(|s| Tz::from_str(s).ok()).ok_or_else(|| {
                format!(
                    "iec104 param time_zone={}: not an IANA zone name such as UTC or Europe/Berlin",
                    py_repr_json(v)
                )
            })?,
        };
        Ok(Self {
            common_addresses,
            originator: int(p, "originator_address", 0, 255, 0)? as u8,
            k,
            w,
            t0: seconds(p, "t0_s", 255.0, 30.0)?,
            t1,
            t2,
            t3: seconds(p, "t3_s", 172_800.0, 20.0)?,
            gi_interval_s: int(p, "gi_interval_s", 0, 2_592_000, 3600)? as u32,
            counter_interval_s: int(p, "counter_interval_s", 0, 2_592_000, 0)? as u32,
            gi_timeout: seconds(p, "gi_timeout_s", 3600.0, 30.0)?,
            time_zone,
            use_device_time: boolean(p, "use_device_time", true)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn device(params: Json) -> Device {
        let mut d = Device::new("A/B", "A", "B", "iec104", "127.0.0.1", 2404, vec![]);
        d.params = params.as_object().cloned().unwrap_or_default();
        d
    }

    #[test]
    fn defaults_are_the_standard_ones() {
        let p = Iec104Params::from_device(&device(json!({}))).unwrap();
        assert_eq!((p.k, p.w), (12, 8));
        assert_eq!((p.t0.as_secs(), p.t1.as_secs(), p.t2.as_secs(), p.t3.as_secs()), (30, 15, 10, 20));
        assert_eq!(p.common_addresses, [1]);
        assert!(p.use_device_time);
    }

    #[test]
    fn bad_values_are_refused_with_their_name() {
        for (params, needle) in [
            (json!({"k": 0}), "k=0"),
            (json!({"k": 4, "w": 5}), "w=5 is larger than k=4"),
            (json!({"t1_s": 5, "t2_s": 5}), "t2_s"),
            (json!({"t3_s": "x"}), "t3_s"),
            (json!({"common_addresses": [0]}), "common_addresses"),
            (json!({"common_addresses": 3}), "list"),
            (json!({"time_zone": "Mars/Base"}), "time_zone"),
            (json!({"use_device_time": 1}), "use_device_time"),
            (json!({"originator_address": 256}), "originator_address"),
        ] {
            let e = Iec104Params::from_device(&device(params.clone())).unwrap_err();
            assert!(e.contains(needle), "{params}: {e}");
        }
    }

    #[test]
    fn zones_lists_and_fractions() {
        let p = Iec104Params::from_device(&device(
            json!({"time_zone": "Europe/Berlin", "common_addresses": [5, 2, 5], "t1_s": 0.5, "t2_s": 0.1}),
        ))
        .unwrap();
        assert_eq!(p.time_zone, Tz::Europe__Berlin);
        assert_eq!(p.common_addresses, [2, 5]);
        assert_eq!(p.t1, Duration::from_millis(500));
    }
}
