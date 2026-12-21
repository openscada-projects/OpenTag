//! Typed view of `Device.params` for bacnet_ip (docs/driver_params.md). Unknown keys are ignored; `null`
//! means the default.

use serde_json::{Map, Value as Json};

use opentag_bacnet::value::MAX_INSTANCE;
use opentag_core::config::Device;
use opentag_core::pyfmt::py_repr_json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadMethod {
    /// ReadPropertyMultiple, and ReadProperty for a device that does not have it.
    Auto,
    Multiple,
    Single,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BacnetParams {
    /// The device object instance; `None` = ask the device at `host`.
    pub device_instance: Option<u32>,
    /// The largest APDU opentag accepts and plans for, bytes.
    pub max_apdu: u16,
    /// Accept segmented replies.
    pub segmentation: bool,
    /// The most properties in one ReadPropertyMultiple.
    pub max_per_request: usize,
    pub read_method: ReadMethod,
    /// Read Reliability with every present value, not only when the FAULT flag is set.
    pub read_reliability: bool,
    /// The network number of a device behind a router (`host` is the router).
    pub network: Option<u16>,
    /// Its MAC address on that network; `None` = learned with Who-Is.
    pub mac: Option<Vec<u8>>,
    /// Find the device's address with Who-Is: `host` is then a broadcast address (or unused with `bbmd`).
    pub discover: bool,
    /// A BBMD to register with as a foreign device: (host, port).
    pub bbmd: Option<(String, u16)>,
    /// Foreign device time-to-live, seconds.
    pub bbmd_ttl: u16,
    /// Local UDP port; 0 = any. Devices that name the same port share one socket.
    pub local_port: u16,
    /// SubscribeCOV lifetime, seconds (renewed at half of it).
    pub cov_lifetime: u32,
    /// Read a COV object anyway after this long without hearing of it, seconds; 0 = never.
    pub cov_poll: u32,
}

fn get<'a>(p: &'a Map<String, Json>, key: &str) -> Option<&'a Json> {
    p.get(key).filter(|v| !v.is_null())
}

fn bad(key: &str, v: &Json, what: &str) -> String {
    format!("bacnet_ip param {key}={}: {what}", py_repr_json(v))
}

fn int(p: &Map<String, Json>, key: &str, lo: i64, hi: i64) -> Result<Option<i64>, String> {
    match get(p, key) {
        None => Ok(None),
        Some(v) => match v.as_i64() {
            Some(n) if (lo..=hi).contains(&n) => Ok(Some(n)),
            Some(_) => Err(bad(key, v, &format!("must be {lo}..{hi}"))),
            None => Err(bad(key, v, "expected an integer")),
        },
    }
}

fn boolean(p: &Map<String, Json>, key: &str, default: bool) -> Result<bool, String> {
    match get(p, key) {
        None => Ok(default),
        Some(Json::Bool(b)) => Ok(*b),
        Some(Json::Number(n)) if n.as_i64() == Some(0) || n.as_i64() == Some(1) => Ok(n.as_i64() == Some(1)),
        Some(v) => Err(bad(key, v, "expected true or false")),
    }
}

/// Text; an empty string means the default.
fn text<'a>(p: &'a Map<String, Json>, key: &str) -> Result<Option<&'a str>, String> {
    match get(p, key) {
        None => Ok(None),
        Some(Json::String(s)) => Ok(Some(s.trim()).filter(|s| !s.is_empty())),
        Some(v) => Err(bad(key, v, "expected text")),
    }
}

/// `0A`, `0x0a`, `c0:a8:01:07:ba:c0`: 1 to 7 octets.
pub fn parse_mac(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    if s.is_empty() || !s.is_ascii() {
        return None;
    }
    let parts: Vec<&str> = s.split([':', '-']).collect();
    let octets: Vec<String> = if parts.len() > 1 {
        parts.iter().map(|p| format!("{p:0>2}")).collect()
    } else if s.len() % 2 == 0 {
        s.as_bytes().chunks(2).map(|c| String::from_utf8_lossy(c).into_owned()).collect()
    } else {
        vec![format!("{s:0>2}")]
    };
    if octets.len() > 7 {
        return None;
    }
    octets
        .iter()
        .map(|o| (o.len() == 2 && o.bytes().all(|b| b.is_ascii_hexdigit())).then(|| u8::from_str_radix(o, 16).ok()))
        .map(Option::flatten)
        .collect()
}

/// `host`, `host:port`.
fn host_port(s: &str) -> Option<(String, u16)> {
    match s.rsplit_once(':') {
        Some((h, p)) => p.parse::<u16>().ok().filter(|p| *p != 0 && !h.is_empty()).map(|p| (h.to_string(), p)),
        None => Some((s.to_string(), opentag_bacnet::DEFAULT_PORT)),
    }
}

impl BacnetParams {
    pub fn from_device(device: &Device) -> Result<Self, String> {
        let p = &device.params;
        let bbmd =
            match text(p, "bbmd")? {
                None => None,
                Some(s) => Some(host_port(s).ok_or_else(|| {
                    bad("bbmd", &Json::from(s), "expected a host, or host:port with a port of 1..65535")
                })?),
            };
        let mac = match text(p, "mac")? {
            None => None,
            Some(s) => Some(parse_mac(s).ok_or_else(|| {
                bad("mac", &Json::from(s), "expected 1 to 7 octets in hex, e.g. 0A or c0:a8:01:07:ba:c0")
            })?),
        };
        let read_method = match text(p, "read_method")? {
            None => ReadMethod::Auto,
            Some(s) if s.eq_ignore_ascii_case("auto") => ReadMethod::Auto,
            Some(s) if s.eq_ignore_ascii_case("multiple") => ReadMethod::Multiple,
            Some(s) if s.eq_ignore_ascii_case("single") => ReadMethod::Single,
            Some(s) => return Err(bad("read_method", &Json::from(s), "must be auto, multiple or single")),
        };
        // 4194303 is the wildcard instance: it cannot name one device
        let max_instance = i64::from(MAX_INSTANCE) - 1;
        let out = Self {
            device_instance: int(p, "device_instance", 0, max_instance)?.map(|v| v as u32),
            max_apdu: int(p, "max_apdu", 50, 1476)?.unwrap_or(1476) as u16,
            segmentation: boolean(p, "segmentation", true)?,
            max_per_request: int(p, "max_per_request", 1, 200)?.unwrap_or(20) as usize,
            read_method,
            read_reliability: boolean(p, "read_reliability", false)?,
            network: int(p, "network", 1, 65_534)?.map(|v| v as u16),
            mac,
            discover: boolean(p, "discover", false)?,
            bbmd,
            bbmd_ttl: int(p, "bbmd_ttl", 10, 65_535)?.unwrap_or(600) as u16,
            local_port: int(p, "local_port", 0, 65_535)?.unwrap_or(0) as u16,
            cov_lifetime: int(p, "cov_lifetime", 10, 86_400)?.unwrap_or(300) as u32,
            cov_poll: int(p, "cov_poll", 0, 86_400)?.unwrap_or(60) as u32,
        };
        if out.discover && out.device_instance.is_none() {
            return Err("bacnet_ip: discover needs params.device_instance (the device Who-Is asks for)".into());
        }
        if out.mac.is_some() && out.network.is_none() {
            return Err("bacnet_ip: params.mac is the address on a remote network: set params.network too".into());
        }
        if out.network.is_some() && out.mac.is_none() && out.device_instance.is_none() {
            return Err("bacnet_ip: a device behind a router needs params.mac or params.device_instance".into());
        }
        Ok(out)
    }

    /// The local port to bind: `local_port`; a broadcast discovery without a BBMD must listen on the device's
    /// port, because I-Am comes back as a broadcast.
    pub fn bind_port(&self, device_port: u16) -> u16 {
        if self.local_port == 0 && self.discover && self.bbmd.is_none() {
            device_port
        } else {
            self.local_port
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn params(v: Json) -> Result<BacnetParams, String> {
        let mut d = Device::new("S/D", "S", "D", "bacnet_ip", "192.0.2.10", 47808, vec![]);
        d.params = v.as_object().unwrap().clone();
        BacnetParams::from_device(&d)
    }

    #[test]
    fn defaults_and_ranges() {
        let p = params(json!({})).unwrap();
        assert_eq!((p.max_apdu, p.max_per_request, p.read_method, p.segmentation), (1476, 20, ReadMethod::Auto, true));
        assert_eq!((p.bbmd_ttl, p.cov_lifetime, p.cov_poll, p.local_port), (600, 300, 60, 0));
        let p = params(json!({"mac": "", "bbmd": "", "max_apdu": null})).unwrap();
        assert_eq!((p.mac, p.bbmd), (None, None));
        for bad in [
            json!({"device_instance": 4194303}),
            json!({"max_apdu": 49}),
            json!({"max_per_request": 0}),
            json!({"read_method": "both"}),
            json!({"segmentation": "yes"}),
            json!({"bbmd": "host:0"}),
            json!({"mac": "zz", "network": 1}),
            json!({"mac": "0102030405060708", "network": 1}),
            json!({"mac": "0a"}),
            json!({"network": 5}),
            json!({"discover": true}),
        ] {
            let e = params(bad.clone()).unwrap_err();
            assert!(e.starts_with("bacnet_ip"), "{bad}: {e}");
        }
    }

    #[test]
    fn macs_and_bbmd_addresses() {
        for (s, want) in [
            ("0A", vec![10]),
            ("0x0a", vec![10]),
            ("7", vec![7]),
            ("c0:a8:1:7:ba:c0", vec![192, 168, 1, 7, 186, 192]),
            ("c0a80107bac0", vec![192, 168, 1, 7, 186, 192]),
        ] {
            assert_eq!(parse_mac(s), Some(want), "{s}");
        }
        for s in ["", "+1", "g1", "1:2:3:4:5:6:7:8", "é"] {
            assert_eq!(parse_mac(s), None, "{s}");
        }
        assert_eq!(params(json!({"bbmd": "192.0.2.1"})).unwrap().bbmd, Some(("192.0.2.1".into(), 47808)));
        assert_eq!(params(json!({"bbmd": "gw:47809"})).unwrap().bbmd, Some(("gw".into(), 47809)));
        let p = params(json!({"discover": true, "device_instance": 5})).unwrap();
        assert_eq!(p.bind_port(47808), 47808);
        let p = params(json!({"discover": true, "device_instance": 5, "bbmd": "192.0.2.1"})).unwrap();
        assert_eq!(p.bind_port(47808), 0);
    }
}
