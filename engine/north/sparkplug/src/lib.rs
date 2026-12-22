//! The Sparkplug B 3.0 edge node (#51), as specified in `docs/spec/payload-sparkplug.md`.
//!
//! [`node`] is the north plugin: the MQTT session, the births and the data, with the outbox. The
//! codec below it needs neither a broker nor the tag store:
//!
//! - [`topic`]: the `spBv1.0/...` namespace, built and parsed, ids validated;
//! - [`datatype`]: opentag dtype -> Sparkplug datatype, value encoding (scalars and packed arrays);
//! - [`quality`]: the ADR-0006 Sparkplug column (`Quality` property, null values);
//! - [`message`]: NBIRTH / NDEATH / DBIRTH / DDATA / DDEATH payloads, metric names and
//!   aliases, `seq` and `bdSeq`;
//! - [`command`]: NCMD / DCMD classification: only `Node Control/Rebirth` is honoured, every
//!   other command is rejected (read-only, ADR-0008);
//! - [`state`]: the primary host's `spBv1.0/STATE/<host_id>` payload.
//!
//! `tests/vectors.rs` checks the codec against `tests/conformance/sparkplug/`, vectors that an
//! independent encoder on Google's protobuf runtime made.

pub mod command;
pub mod datatype;
pub mod message;
pub mod node;
pub mod proto;
pub mod quality;
pub mod state;
pub mod topic;

pub use proto::payload::Metric;
pub use proto::{DataType, Payload};

/// A payload or topic opentag cannot build or does not accept.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct CodecError(pub String);

impl CodecError {
    pub(crate) fn new(msg: impl Into<String>) -> Self {
        CodecError(msg.into())
    }
}
