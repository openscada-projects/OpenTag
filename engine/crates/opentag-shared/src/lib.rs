//! What the engine and the desktop app both use (ADR-0023):
//!
//! - [`files`]: write a file as a whole;
//! - [`owner`]: whose a file is, for what root writes and another user reads;
//! - [`sync`]: locks that outlive a panic;
//! - [`log`]: a log file with a limit, and its end;
//! - [`lock`]: something only one program at a time may use;
//! - [`child`]: an engine that another program starts, watches and stops;
//! - `https`: a client that trusts whom the computer trusts (the feature of that name).
//!
//! The app is a workspace of its own, with a lock file and licences of its own, and it is small. So is this crate: what it
//! depends on comes into the app, which is why neither `opentag-core` nor an async runtime does (a test holds the list).

pub mod child;
pub mod files;
#[cfg(feature = "https")]
pub mod https;
pub mod lock;
pub mod log;
pub mod owner;
pub mod sync;
