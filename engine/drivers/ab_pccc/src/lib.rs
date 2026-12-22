//! Allen-Bradley PCCC data tables (SLC 500, MicroLogix, PLC-5): address parser, block
//! planner and value decoder, checked by the shared vectors in `tests/conformance/ab_pccc`.
//! The transports are separate crates (`opentag-driver-ab-pccc-eip` for EtherNet/IP,
//! `opentag-driver-ab-df1` for serial DF1). Read-only (ADR-0008): nothing here builds a write.

pub mod address;
pub mod decode;
pub mod plan;
pub mod status;
pub mod values;

pub use address::{check_dtype, parse_pccc_address, PcccAddress};
pub use decode::decode_block;
pub use plan::{plan_pccc, PcccBlock, PcccItem, PcccParams};
