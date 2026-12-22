//! Typed view of `Device.params` for enip (docs/driver_params.md). Unknown keys are ignored; `null` means the default.
//! EtherNet/IP explicit messaging has no password and the project holds nothing secret.

use opentag_core::config::Device;
use opentag_core::params::Params;

pub const DEFAULT_PORT: u16 = 44818;
pub const DEFAULT_MAX_REPLY: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnipParams {
    /// The most data bytes one reply may hold: a tag that reaches past it is refused when it is planned, and a frame
    /// longer than it (plus the headers) is not read.
    pub max_reply_bytes: usize,
}

impl EnipParams {
    pub fn from_device(device: &Device) -> Result<Self, String> {
        let p = Params::new("enip", &device.params);
        Ok(Self { max_reply_bytes: p.int("max_reply_bytes", 16..=65_000)?.unwrap_or(DEFAULT_MAX_REPLY) })
    }
}
