//! Serial lines for the serial PLC drivers (Modbus RTU, later Allen-Bradley DF1), the Rust
//! counterpart of Python `src/opentag/drivers/_serial.py` (docs/decisions.md D-033):
//!
//! - [`SerialSettings`]: baud rate, data bits, parity, stop bits from `Device.params`, with the
//!   Python validation messages and character times;
//! - [`Endpoint`] / [`endpoint_for`]: where a line is reached (`params.transport`: `tcp` = raw
//!   TCP to a serial-over-TCP gateway, `serial` = a local port named in `Device.host`, `rfc2217`,
//!   `unmapped`);
//! - [`LinkPool`]: every device on one physical line shares one open connection (a local port
//!   opens once, many gateways accept one TCP client); an error drops it for all of them;
//! - [`open_stream`]: opens a TCP or local serial byte stream for an endpoint.

pub mod echo;
pub mod endpoint;
pub mod flush;
pub mod line_check;
pub mod link;
pub mod settings;
pub mod transport;

pub use echo::LocalEcho;
pub use endpoint::{endpoint_for, serial_device_path, Endpoint, EndpointError, Kind, TRANSPORTS};
pub use flush::FlushBeforeWrite;
pub use link::{new_owner_id, IoGuard, Lease, LinkKey, LinkPool};
pub use settings::{Parity, SerialSettings};
pub use transport::{open_stream, ByteStream};
