//! The way of the output streams' messages out of the node (RFC 0006 §6, §7 and §10).
//!
//! `opentag-streams` makes the messages. [`route`] puts each one into the outbox of its stream's connection, [`out`] drains
//! that outbox in order, a sender of [`sinks`] hands a message to its service, and [`dead`] keeps what a service will never
//! take. A connection to another MQTT broker has no sender: its link (`opentag_north::mqtt`) drains the outbox itself.
//!
//! The agent that starts, reloads and stops all this is `runtime::streams`.

pub mod dead;
pub mod out;
pub mod route;
#[cfg(test)]
mod samples;
pub mod sinks;
