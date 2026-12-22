//! Reading `Device.params` in a driver: what "not set" means, and one wording for every mistake.
//!
//! A driver turns the parameters of its device into a typed struct once, when it is built. [`Params`] does what is the same in
//! every driver: a missing key and `null` both mean the default, unknown keys are ignored, and an error names the driver, the
//! key and the value as it was written (`snmp param max_walk=5: must be 100..1000000`), because a person reads it next to the
//! device in the web UI and in the output of `opentag-engine check`.
//!
//! ```
//! use opentag_core::config::Device;
//! use opentag_core::params::Params;
//!
//! struct MyParams {
//!     unit: u8,
//!     big_endian: bool,
//! }
//!
//! impl MyParams {
//!     fn from_device(device: &Device) -> Result<Self, String> {
//!         let p = Params::new("my_proto", &device.params);
//!         Ok(Self { unit: p.int("unit", 1..=247)?.unwrap_or(1), big_endian: p.flag("big_endian", true)? })
//!     }
//! }
//! ```

use std::fmt::Display;
use std::ops::RangeInclusive;

use serde_json::{Map, Value as Json};

use crate::device_time::{check_param, DeviceZone};
use crate::dtypes::NonNormal;
use crate::pyfmt::py_repr_json;

/// The parameters of one device, read for one driver.
#[derive(Debug, Clone, Copy)]
pub struct Params<'a> {
    driver: &'a str,
    map: &'a Map<String, Json>,
}

impl<'a> Params<'a> {
    /// `driver` is the name the error texts start with.
    pub fn new(driver: &'a str, map: &'a Map<String, Json>) -> Self {
        Self { driver, map }
    }

    /// The value of `key`; `None` when it is missing or `null`: use the default.
    pub fn get(&self, key: &str) -> Option<&'a Json> {
        self.map.get(key).filter(|v| !v.is_null())
    }

    /// The error about the value of `key`. `what` says what it must be.
    pub fn bad(&self, key: &str, what: impl Display) -> String {
        format!("{} param {key}={}: {what}", self.driver, py_repr_json(self.map.get(key).unwrap_or(&Json::Null)))
    }

    /// A whole number in `range`, in the type the driver keeps it in.
    pub fn int<T>(&self, key: &str, range: RangeInclusive<T>) -> Result<Option<T>, String>
    where
        T: TryFrom<i64> + PartialOrd + Display,
    {
        self.whole(key, |n| range.contains(n), || format!("must be {}..{}", range.start(), range.end()))
    }

    /// A whole number of at least `min`.
    pub fn at_least<T>(&self, key: &str, min: T) -> Result<Option<T>, String>
    where
        T: TryFrom<i64> + PartialOrd + Display,
    {
        self.whole(key, |n| *n >= min, || format!("must be >= {min}"))
    }

    fn whole<T: TryFrom<i64>>(
        &self,
        key: &str,
        fits: impl Fn(&T) -> bool,
        what: impl Fn() -> String,
    ) -> Result<Option<T>, String> {
        let Some(v) = self.get(key) else { return Ok(None) };
        let n = v.as_i64().ok_or_else(|| self.bad(key, "expected an integer"))?;
        T::try_from(n).ok().filter(fits).map(Some).ok_or_else(|| self.bad(key, what()))
    }

    /// `true` or `false`; a file written by hand may say 1 or 0.
    pub fn flag(&self, key: &str, default: bool) -> Result<bool, String> {
        match self.get(key) {
            None => Ok(default),
            Some(Json::Bool(b)) => Ok(*b),
            Some(v) => match v.as_i64() {
                Some(0) => Ok(false),
                Some(1) => Ok(true),
                _ => Err(self.bad(key, "expected true or false")),
            },
        }
    }

    /// Text without the blanks around it; an empty text means the default.
    pub fn text(&self, key: &str) -> Result<Option<&'a str>, String> {
        match self.get(key) {
            None => Ok(None),
            Some(Json::String(s)) => Ok(Some(s.trim()).filter(|s| !s.is_empty())),
            Some(_) => Err(self.bad(key, "expected text")),
        }
    }

    /// One of a few names, in any case; an empty text means the default. `what` lists the names for the error.
    pub fn choice<T: Copy>(&self, key: &str, names: &[(&str, T)], what: &str) -> Result<Option<T>, String> {
        let text = match self.get(key) {
            None => return Ok(None),
            Some(v) => v.as_str().map(str::trim).ok_or_else(|| self.bad(key, what))?,
        };
        if text.is_empty() {
            return Ok(None);
        }
        let found = names.iter().find(|(name, _)| name.eq_ignore_ascii_case(text));
        found.map(|(_, value)| Some(*value)).ok_or_else(|| self.bad(key, what))
    }

    /// `update_mode`: true for `subscribe`, where the device reports changes between scans; `poll` is the default.
    pub fn subscribes(&self) -> Result<bool, String> {
        let names = [("poll", false), ("subscribe", true)];
        Ok(self.choice("update_mode", &names, "must be poll or subscribe")?.unwrap_or(false))
    }

    /// `device_timezone` (DEV-13): the zone of the device's clock, UTC when it is not set.
    pub fn device_zone(&self) -> Result<DeviceZone, String> {
        let zone = check_param(self.get("device_timezone"));
        Ok(zone.map_err(|e| format!("{} param device_timezone {e}", self.driver))?.unwrap_or(DeviceZone::Utc))
    }

    /// `nonnormal_float`: what a NaN, an infinity or a denormal number reads as, `zero` when it is not set.
    pub fn nonnormal_float(&self) -> Result<NonNormal, String> {
        match self.get("nonnormal_float").map(|v| v.as_str()) {
            None | Some(Some("zero")) => Ok(NonNormal::Zero),
            Some(Some("unmodified")) => Ok(NonNormal::Unmodified),
            _ => Err(self.bad("nonnormal_float", "expected one of ('zero', 'unmodified')")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Reads one value of the parameter `x` for a driver `demo`.
    fn with<T>(value: Json, read: impl Fn(&Params) -> Result<T, String>) -> Result<T, String> {
        let map = Map::from_iter([("x".to_string(), value)]);
        read(&Params::new("demo", &map))
    }

    #[test]
    fn missing_and_null_mean_the_default() {
        let map = json!({"x": null});
        let p = Params::new("demo", map.as_object().unwrap());
        for key in ["x", "not there"] {
            assert_eq!(p.get(key), None);
            assert_eq!(p.int(key, 1..=5u8), Ok(None));
            assert_eq!(p.at_least(key, 1i64), Ok(None));
            assert_eq!(p.flag(key, true), Ok(true));
            assert_eq!(p.text(key), Ok(None));
            assert_eq!(p.choice(key, &[("a", 1)], "must be a"), Ok(None));
        }
        assert_eq!(p.subscribes(), Ok(false));
        assert_eq!(p.device_zone(), Ok(DeviceZone::Utc));
        assert_eq!(p.nonnormal_float(), Ok(NonNormal::Zero));
    }

    #[test]
    fn a_whole_number_is_in_its_range_and_in_its_type() {
        let int = |v: Json| with(v, |p| p.int("x", 1..=200u8));
        assert_eq!(int(json!(1)), Ok(Some(1)));
        assert_eq!(int(json!(200)), Ok(Some(200)));
        assert_eq!(int(json!(0)).unwrap_err(), "demo param x=0: must be 1..200");
        assert_eq!(int(json!(300)).unwrap_err(), "demo param x=300: must be 1..200", "it does not fit the type either");
        assert_eq!(int(json!(-1)).unwrap_err(), "demo param x=-1: must be 1..200");
        for (v, shown) in [(json!(4.0), "4.0"), (json!("4"), "'4'"), (json!(true), "True")] {
            assert_eq!(int(v).unwrap_err(), format!("demo param x={shown}: expected an integer"));
        }
        assert_eq!(with(json!(0), |p| p.at_least("x", 1i64)).unwrap_err(), "demo param x=0: must be >= 1");
        assert_eq!(with(json!(7), |p| p.at_least("x", 1usize)), Ok(Some(7)));
        assert_eq!(with(json!(-7), |p| p.at_least("x", 1usize)).unwrap_err(), "demo param x=-7: must be >= 1");
    }

    #[test]
    fn a_flag_is_true_false_one_or_zero() {
        let flag = |v: Json| with(v, |p| p.flag("x", true));
        assert_eq!((flag(json!(false)), flag(json!(0)), flag(json!(1))), (Ok(false), Ok(false), Ok(true)));
        for (v, shown) in [(json!(2), "2"), (json!("yes"), "'yes'"), (json!(1.0), "1.0")] {
            assert_eq!(flag(v).unwrap_err(), format!("demo param x={shown}: expected true or false"));
        }
    }

    #[test]
    fn text_and_names_lose_the_blanks_around_them_and_empty_is_not_set() {
        assert_eq!(with(json!(" a b "), |p| p.text("x").map(|t| t.map(str::to_string))), Ok(Some("a b".into())));
        assert_eq!(with(json!("  "), |p| p.text("x").map(|t| t.is_none())), Ok(true));
        assert_eq!(with(json!(5), |p| p.text("x").map(|_| ())).unwrap_err(), "demo param x=5: expected text");
        let choice = |v: Json| with(v, |p| p.choice("x", &[("udp", 1), ("tcp", 2)], "must be udp or tcp"));
        assert_eq!((choice(json!(" TCP ")), choice(json!(""))), (Ok(Some(2)), Ok(None)));
        assert_eq!(choice(json!("Serial")).unwrap_err(), "demo param x='Serial': must be udp or tcp");
        assert_eq!(choice(json!(7)).unwrap_err(), "demo param x=7: must be udp or tcp");
    }

    #[test]
    fn the_parameters_several_drivers_have() {
        let map =
            json!({"update_mode": "Subscribe", "device_timezone": "Europe/Berlin", "nonnormal_float": "unmodified"});
        let p = Params::new("demo", map.as_object().unwrap());
        assert_eq!(p.subscribes(), Ok(true));
        assert!(matches!(p.device_zone(), Ok(z) if z != DeviceZone::Utc));
        assert_eq!(p.nonnormal_float(), Ok(NonNormal::Unmodified));
        let map = json!({"update_mode": "push", "device_timezone": "Mars/Olympus", "nonnormal_float": "ZERO"});
        let p = Params::new("demo", map.as_object().unwrap());
        assert_eq!(p.subscribes().unwrap_err(), "demo param update_mode='push': must be poll or subscribe");
        assert!(p.device_zone().unwrap_err().starts_with("demo param device_timezone 'Mars/Olympus' is not an IANA"));
        assert_eq!(
            p.nonnormal_float().unwrap_err(),
            "demo param nonnormal_float='ZERO': expected one of ('zero', 'unmodified')"
        );
    }
}
