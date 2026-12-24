//! Looking for devices (D-755): who is asked, when, and how a driver says what to ask and what an answer means. Everything in here
//! is pure, without a socket and without a clock of its own, so that each rule can be tested to its last case.
//!
//! - A driver whose devices can be found has a [`Search`]: one datagram that asks an address who is there, and how to read what
//!   comes back. It has no say in who is asked, and how fast.
//! - [`Range`] reads the addresses a person typed in and leaves out those that must not be asked.
//! - [`Sweep`] says whom to ask next and when, and who has answered.
//!
//! The limits below hold for every driver, and there is no setting for them.

mod range;
mod sweep;

use std::ops::RangeInclusive;
use std::time::Duration;

use serde_json::{Map, Value as Json};

pub use range::Range;
pub use sweep::{Step, Sweep};

/// The most addresses one run asks. Of a longer range the first ones are asked.
pub const MAX_ADDRESSES: usize = 256;

/// The time from one question to the next, whatever the address, and from one run to the next as well.
///
/// It protects the network, not the devices. For each address of the own network that nobody has, the operating system asks for
/// the hardware address with ARP, which is a broadcast: three times, one second apart (Linux: `mcast_solicit` and
/// `retrans_time_ms`). A question each 300 ms makes 10 of them a second. A switch that inspects ARP (Dynamic ARP Inspection)
/// shuts a port that sends too many; the default of Cisco is 15 a second, and the port stays shut until somebody opens it.
/// OpenTag would then have lost every PLC behind it. What is left up to 15 is for the ARP of the devices that are polled. So
/// nobody can choose a shorter time.
pub const PACE: Duration = Duration::from_millis(300);

/// How often an address is asked that does not answer. Some routers drop the first packet to a device they have not talked to.
pub const ROUNDS: u32 = 2;

/// What can be chosen for the time in ms that a run waits for answers after each round.
pub const TIMEOUT_MS: RangeInclusive<u64> = 500..=5000;
pub const DEFAULT_TIMEOUT_MS: u64 = 2500;

/// The time a run waits for answers after each round, from the milliseconds a person chose, or [`DEFAULT_TIMEOUT_MS`]. The error
/// is for that person.
pub fn timeout(ms: Option<u64>) -> Result<Duration, String> {
    let ms = ms.unwrap_or(DEFAULT_TIMEOUT_MS);
    if !TIMEOUT_MS.contains(&ms) {
        return Err(format!("the timeout has to be {} to {} ms, not {ms}", TIMEOUT_MS.start(), TIMEOUT_MS.end()));
    }
    Ok(Duration::from_millis(ms))
}

/// How a driver finds its devices: one datagram that asks an address who is there, and how to read the answer.
#[derive(Debug)]
pub struct Search {
    /// The UDP port of the devices.
    pub port: u16,
    /// What is sent, the same to every address.
    pub question: &'static [u8],
    /// Reads a datagram that came back, from any device of the network: it may hold anything. `None`: this is no answer to the
    /// question.
    pub read: fn(&[u8]) -> Option<Found>,
}

/// What the answer of one device says.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// `vendor`, `product_name`, `product_code`, `device_type`, `revision` and `serial`. The texts are fit to be shown: short and
    /// without control characters.
    pub identity: Map<String, Json>,
    /// The driver to add the device with. It can be another one than the driver that was asked for.
    pub driver: &'static str,
    /// The `params` to add it with, beside the defaults.
    pub params: Map<String, Json>,
    /// The parameter that a person has to look at, because no answer can tell it (`slot`).
    pub hint: Option<&'static str>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_stays_below_what_a_switch_allows() {
        assert_eq!(PACE, Duration::from_millis(300), "read the comment of PACE before you change it");
        // three ARP requests for each question to an address that nobody has, and 15 a second shut a port
        let arp_a_second = 3.0 / PACE.as_secs_f64();
        assert!(arp_a_second < 10.1, "{arp_a_second}");
        assert_eq!((MAX_ADDRESSES, ROUNDS), (256, 2));
    }

    #[test]
    fn a_run_waits_for_answers_between_half_a_second_and_five() {
        assert_eq!(timeout(None), Ok(Duration::from_millis(2500)));
        for ms in [500, 501, 5000] {
            assert_eq!(timeout(Some(ms)), Ok(Duration::from_millis(ms)));
        }
        for ms in [0, 499, 5001, u64::MAX] {
            assert_eq!(timeout(Some(ms)), Err(format!("the timeout has to be 500 to 5000 ms, not {ms}")));
        }
    }
}
