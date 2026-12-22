//! Typed view of `Device.params` for ads (docs/driver_params.md). Unknown keys are ignored; `null` means the default.
//!
//! ADS has no password: the PLC lets a client in when its route table has an entry for the client's AMS NetId. The
//! parameters only say which AMS addresses to use. The project holds nothing secret.

use serde_json::{Map, Value as Json};

use opentag_core::config::Device;
use opentag_core::pyfmt::py_repr_json;

use crate::codec::NetId;

/// TwinCAT 3: the first PLC runtime is port 851, the next 852 ... TwinCAT 2 uses 801.
pub const DEFAULT_AMS_PORT: u16 = 851;
/// The source port of a client (the one Beckhoff's tools show for an ADS client of a PC).
pub const DEFAULT_SOURCE_PORT: u16 = 32905;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdsParams {
    /// The PLC's AMS NetId; `None` = the host's IPv4 address and `.1.1`.
    pub ams_net_id: Option<NetId>,
    pub ams_port: u16,
    /// The NetId of this client, as the PLC's route table knows it; `None` = the local IPv4 address and `.1.1`.
    pub source_net_id: Option<NetId>,
    pub source_port: u16,
    /// The most bytes one Read asks for.
    pub max_read_bytes: usize,
    /// Two variables of one index group whose gap is at most this many bytes share a Read.
    pub max_gap: usize,
    /// Seconds between two checks of the symbol table version; 0 = never.
    pub symbol_check_s: u64,
    /// The most bytes of symbol or data type table the driver reads.
    pub max_upload_bytes: usize,
    /// Elements of an array that a browse lists.
    pub max_array: usize,
    /// Whose clock the PLC's DT and DATE values are in (`device_timezone`, DEV-13); UTC when it is not set.
    pub zone: opentag_core::device_time::DeviceZone,
    /// `update_mode: subscribe` (D-497): the PLC reports changes by device notifications between scans.
    pub subscribe: bool,
    /// A notification's cycle time: how often the PLC looks at the variable, in milliseconds.
    pub notify_cycle_ms: u32,
    /// A notification's maximum delay: how long the router may hold a change to send several together, in milliseconds.
    pub notify_max_delay_ms: u32,
    /// The most bytes of one variable that is notified; a larger one stays polled.
    pub notify_max_bytes: usize,
    /// Seconds without any sign of life from the PLC after which the subscription asks the PLC for its state; 0 = never.
    pub keepalive_s: u64,
    /// Seconds between two reads of the notified variables that compare them with what was notified; 0 = never.
    pub notify_check_s: u64,
}

fn get<'a>(p: &'a Map<String, Json>, key: &str) -> Option<&'a Json> {
    p.get(key).filter(|v| !v.is_null())
}

fn bad(key: &str, v: &Json, what: &str) -> String {
    format!("ads param {key}={}: {what}", py_repr_json(v))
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

fn net_id(p: &Map<String, Json>, key: &str) -> Result<Option<NetId>, String> {
    match get(p, key) {
        None => Ok(None),
        Some(Json::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Json::String(s)) => s.parse().map(Some).map_err(|e: String| bad(key, &Json::from(s.as_str()), &e)),
        Some(v) => Err(bad(key, v, "expected an AMS NetId such as 192.168.1.10.1.1")),
    }
}

impl AdsParams {
    pub fn from_device(device: &Device) -> Result<Self, String> {
        let p = &device.params;
        Ok(Self {
            ams_net_id: net_id(p, "ams_net_id")?,
            ams_port: int(p, "ams_port", 1, 65_535)?.unwrap_or(i64::from(DEFAULT_AMS_PORT)) as u16,
            source_net_id: net_id(p, "source_net_id")?,
            source_port: int(p, "source_port", 1, 65_535)?.unwrap_or(i64::from(DEFAULT_SOURCE_PORT)) as u16,
            max_read_bytes: int(p, "max_read_bytes", 16, 65_536)?.unwrap_or(4096) as usize,
            max_gap: int(p, "max_gap", 0, 1024)?.unwrap_or(16) as usize,
            symbol_check_s: int(p, "symbol_check_s", 0, 86_400)?.unwrap_or(30) as u64,
            max_upload_bytes: int(p, "max_upload_bytes", 65_536, 268_435_456)?.unwrap_or(16 * 1024 * 1024) as usize,
            max_array: int(p, "max_array", 1, 100_000)?.unwrap_or(1000) as usize,
            zone: opentag_core::device_time::check_param(p.get("device_timezone"))
                .map_err(|e| format!("ads param device_timezone {e}"))?
                .unwrap_or(opentag_core::device_time::DeviceZone::Utc),
            subscribe: match get(p, "update_mode") {
                None => false,
                Some(Json::String(s)) if s.eq_ignore_ascii_case("poll") => false,
                Some(Json::String(s)) if s.eq_ignore_ascii_case("subscribe") => true,
                Some(v) => return Err(bad("update_mode", v, "must be poll or subscribe")),
            },
            notify_cycle_ms: int(p, "notify_cycle_ms", 1, 3_600_000)?.unwrap_or(100) as u32,
            notify_max_delay_ms: int(p, "notify_max_delay_ms", 0, 3_600_000)?.unwrap_or(0) as u32,
            notify_max_bytes: int(p, "notify_max_bytes", 1, 65_536)?.unwrap_or(4096) as usize,
            keepalive_s: int(p, "keepalive_s", 0, 86_400)?.unwrap_or(10) as u64,
            notify_check_s: int(p, "notify_check_s", 0, 86_400)?.unwrap_or(60) as u64,
        })
    }

    /// The NetId of the PLC: the parameter, else the IPv4 address of `host` and `.1.1`.
    pub fn target_net_id(&self, host: &str) -> Result<NetId, String> {
        if let Some(n) = self.ams_net_id {
            return Ok(n);
        }
        match host.trim().parse::<std::net::Ipv4Addr>() {
            Ok(ip) => Ok(NetId::from_ipv4(ip.octets())),
            Err(_) => Err(format!(
                "the host {host:?} is not an IPv4 address, so the PLC's AMS NetId cannot be derived from it: set params.ams_net_id (for example 192.168.1.10.1.1)"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn params(v: Json) -> Result<AdsParams, String> {
        let mut d = Device::new("S/D", "S", "D", "ads", "192.0.2.10", 48898, vec![]);
        d.params = v.as_object().unwrap().clone();
        AdsParams::from_device(&d)
    }

    #[test]
    fn defaults() {
        let p = params(json!({})).unwrap();
        assert_eq!((p.ams_port, p.source_port, p.max_read_bytes, p.max_gap), (851, 32905, 4096, 16));
        assert_eq!((p.ams_net_id, p.source_net_id, p.symbol_check_s, p.max_array), (None, None, 30, 1000));
        let p = params(json!({"ams_net_id": null, "ams_port": null, "source_net_id": ""})).unwrap();
        assert_eq!((p.ams_net_id, p.ams_port, p.source_net_id), (None, 851, None));
    }

    #[test]
    fn update_mode_and_notification_parameters() {
        let p = params(json!({})).unwrap();
        assert_eq!(
            (
                p.subscribe,
                p.notify_cycle_ms,
                p.notify_max_delay_ms,
                p.notify_max_bytes,
                p.keepalive_s,
                p.notify_check_s
            ),
            (false, 100, 0, 4096, 10, 60)
        );
        let p = params(json!({"update_mode": "subscribe", "notify_cycle_ms": 20, "notify_max_delay_ms": 50,
                              "notify_max_bytes": 256, "keepalive_s": 0, "notify_check_s": 0}))
        .unwrap();
        assert_eq!(
            (
                p.subscribe,
                p.notify_cycle_ms,
                p.notify_max_delay_ms,
                p.notify_max_bytes,
                p.keepalive_s,
                p.notify_check_s
            ),
            (true, 20, 50, 256, 0, 0)
        );
        assert!(!params(json!({"update_mode": "poll"})).unwrap().subscribe);
        assert!(!params(json!({"update_mode": null})).unwrap().subscribe);
    }

    #[test]
    fn net_ids_and_ports() {
        let p = params(json!({"ams_net_id": "5.1.2.3.1.1", "ams_port": 852, "source_net_id": "10.0.0.9.1.1", "source_port": 40000})).unwrap();
        assert_eq!(p.ams_net_id.unwrap().to_string(), "5.1.2.3.1.1");
        assert_eq!((p.ams_port, p.source_port), (852, 40000));
        assert_eq!(p.target_net_id("192.0.2.10").unwrap().to_string(), "5.1.2.3.1.1", "the parameter wins");
        let derived = params(json!({})).unwrap();
        assert_eq!(derived.target_net_id("192.0.2.10").unwrap().to_string(), "192.0.2.10.1.1");
        assert!(derived.target_net_id("plc.example.invalid").unwrap_err().contains("params.ams_net_id"));
    }

    #[test]
    fn bad_values_are_refused() {
        for bad in [
            json!({"ams_net_id": "1.2.3.4"}),
            json!({"ams_net_id": 5}),
            json!({"source_net_id": "x"}),
            json!({"ams_port": 0}),
            json!({"ams_port": 70000}),
            json!({"max_read_bytes": 8}),
            json!({"max_gap": -1}),
            json!({"symbol_check_s": "x"}),
            json!({"max_upload_bytes": 100}),
            json!({"max_array": 0}),
            json!({"update_mode": "push"}),
            json!({"update_mode": 1}),
            json!({"notify_cycle_ms": 0}),
            json!({"notify_max_delay_ms": -1}),
            json!({"notify_max_bytes": 0}),
            json!({"keepalive_s": "x"}),
            json!({"notify_check_s": 100000}),
        ] {
            let e = params(bad.clone()).unwrap_err();
            assert!(e.starts_with("ads param"), "{bad}: {e}");
        }
    }
}
