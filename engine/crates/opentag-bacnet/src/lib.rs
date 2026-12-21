//! BACnet/IP (ASHRAE 135 Annex J) codec for the read subset of ADR-0016. No I/O: the driver owns the socket.
//!
//! Read-only by construction (ADR-0008): the only confirmed requests that can be built are
//! [`service::Request`]'s three variants (ReadProperty, ReadPropertyMultiple, SubscribeCOV), and
//! [`guard::check_read_only`] checks every datagram again before it is sent.

pub mod apdu;
pub mod bvlc;
pub mod guard;
pub mod names;
pub mod npdu;
pub mod segment;
pub mod service;
pub mod tag;
pub mod units;
pub mod value;

pub use value::{BacValue, BitString, ObjectId};

/// The B/IP port (0xBAC0).
pub const DEFAULT_PORT: u16 = 47808;

/// A datagram or a part of one that is not what ASHRAE 135 says it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError(pub String);

impl DecodeError {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DecodeError {}

pub type Result<T> = std::result::Result<T, DecodeError>;
