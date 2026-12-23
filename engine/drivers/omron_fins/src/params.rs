//! Typed view of `Device.params` for omron_fins (docs/driver_params.md). Unknown keys are
//! ignored; `null` means the default.

use std::net::IpAddr;

use opentag_core::config::Device;
use opentag_core::params::Params;
use opentag_core::pyfmt::py_repr_str;

pub const MODELS: [&str; 3] = ["CS1", "CJ1", "CJ2"];
/// KEPServerEX "Request Size" choices, bytes.
pub const REQUEST_SIZES: [u32; 7] = [32, 64, 128, 256, 512, 1024, 1984];
/// 0101 over Ethernet: (2012 - 14) / 2 words (W342 5-2-2).
pub const MAX_READ_WORDS: u32 = 999;
/// 0104 items over Ethernet (W342 5-3-5).
pub const MAX_MULTI_ITEMS: usize = 167;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Udp,
    Tcp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FinsParams {
    pub model: &'static str,
    pub transport: Transport,
    /// DNA, DA1, DA2: the CPU. DA1 None = the last octet of the device's IPv4 address
    /// (KEPServerEX's default); over TCP the node the unit reports in the handshake is used.
    pub dest_network: u8,
    pub dest_node: Option<u8>,
    pub dest_unit: u8,
    /// SNA, SA1, SA2: this client. SA1 None = UDP: the last octet of the local address;
    /// TCP: let the unit allocate one (handshake with node 0).
    pub src_network: u8,
    pub src_node: Option<u8>,
    pub src_unit: u8,
    /// gateway count (GCT): 2, or 7 for 8-level networks
    pub gateway_count: u8,
    pub request_size: u32,
    pub max_gap: u32,
    pub first_word_low: bool,
    /// Timer and counter present values are BCD (the CS/CJ default; false = binary mode)
    pub tc_bcd: bool,
    pub multi_read: bool,
    /// UDP: local port to bind; 0 = ephemeral, 9600 for units in static or IP-table mode
    pub local_port: u16,
}

impl FinsParams {
    pub fn from_device(device: &Device) -> Result<Self, String> {
        let p = Params::new("omron_fins", &device.params);
        let model = p.choice(
            "model",
            &MODELS.map(|m| (m, m)),
            "must be CS1, CJ1 or CJ2 (C-mode and CV-mode CPUs are not supported)",
        )?;
        let transports = [("udp", Transport::Udp), ("tcp", Transport::Tcp)];
        let request_size = p.get("request_size").map(|v| {
            v.as_u64()
                .and_then(|n| REQUEST_SIZES.into_iter().find(|size| u64::from(*size) == n))
                .ok_or_else(|| p.bad("request_size", "must be one of 32, 64, 128, 256, 512, 1024, 1984 (bytes)"))
        });
        let out = Self {
            model: model.unwrap_or("CJ1"),
            transport: p.choice("transport", &transports, "must be udp or tcp")?.unwrap_or(Transport::Udp),
            dest_network: p.int("dest_network", 0..=127)?.unwrap_or(0),
            dest_node: p.int("dest_node", 1..=254)?,
            dest_unit: p.int("dest_unit", 0..=u8::MAX)?.unwrap_or(0),
            src_network: p.int("src_network", 0..=127)?.unwrap_or(0),
            src_node: p.int("src_node", 1..=254)?,
            src_unit: p.int("src_unit", 0..=u8::MAX)?.unwrap_or(0),
            gateway_count: p.int("gateway_count", 0..=7)?.unwrap_or(2),
            request_size: request_size.transpose()?.unwrap_or(512),
            max_gap: p.int("max_gap", 0..=999)?.unwrap_or(8),
            first_word_low: p.flag("first_word_low", true)?,
            tc_bcd: p.flag("tc_bcd", true)?,
            multi_read: p.flag("multi_read", true)?,
            local_port: p.int("local_port", 0..=u16::MAX)?.unwrap_or(0),
        };
        if out.transport == Transport::Udp && out.dest_node.is_none() && default_node(&device.host).is_none() {
            return Err(format!(
                "omron_fins: host {} is not an IPv4 address, so the CPU's FINS node cannot default to its last octet; set params.dest_node",
                py_repr_str(&device.host)
            ));
        }
        Ok(out)
    }

    /// Largest read in bytes: KEPServerEX's Request Size, at most 999 words.
    pub fn max_bytes(&self) -> u32 {
        self.request_size.min(MAX_READ_WORDS * 2)
    }
}

/// KEPServerEX default node number: the last octet of an IPv4 address (1..254).
pub fn default_node(host: &str) -> Option<u8> {
    match host.trim().parse::<IpAddr>().ok()? {
        IpAddr::V4(v4) => Some(v4.octets()[3]).filter(|n| (1..=254).contains(n)),
        IpAddr::V6(_) => None,
    }
}
