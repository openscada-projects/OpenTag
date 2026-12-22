//! Data logger (`docs/spec/data-logger.md`), the KEPServerEX DataLogger equivalent.
//!
//! - [`group`]: one log group: its tags, its trigger and its rows. Pure.
//! - [`history`]: read what a SQLite destination holds back (`GET /api/v1/history`).
//! - [`record`]: one firing as it waits in the outbox.
//! - [`destination`]: the store-and-forward outbox of a destination and the loop that drains it in order.
//! - [`sink`]: CSV files, SQLite, PostgreSQL and, with the feature `odbc`, any database with an ODBC driver.
//! - [`engine`]: the north plugin that fires the groups.
//!
//! Read-only toward PLCs (ADR-0008): the crate sees tag values only.

pub mod destination;
pub mod engine;
pub mod group;
pub mod history;
pub mod record;
pub mod sink;

pub use destination::{Backoff, Destination};
pub use engine::{LoggerPlugin, LoggerStatus};
pub use record::{Cell, ColType, Column, Record};
