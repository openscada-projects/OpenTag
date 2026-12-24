//! The range of addresses that a person typed in: which addresses are asked.
//!
//! ```text
//! 192.168.1.0/24                 a network (192.168.1.77/24 is the same one)
//! 192.168.1.10-192.168.1.40      from, to; 192.168.1.10-40 is the same
//! 192.168.1.12                   one address
//! 127.0.0.0/29:45001             this computer only: another port, for simulators
//! ```
//!
//! - Only addresses that cannot belong to somebody else are asked: private, link-local, loopback, and those reserved for
//!   documentation. 100.64.0.0/10 is not among them: it belongs to providers (RFC 6598), and behind a mobile connection those
//!   addresses are other people's equipment.
//! - The network and the broadcast address of a network as it was typed are never asked, nor is an address that ends in `.0` or
//!   `.255`. That a plant has divided the network further, with broadcast addresses like `.63`, cannot be seen here.
//! - At most [`MAX_ADDRESSES`] are asked, the first ones. Nothing here grows with the size of the range.

use std::fmt;
use std::net::Ipv4Addr;
use std::str::FromStr;

use super::MAX_ADDRESSES;

/// The longest text that is looked at. No range needs as many characters.
const MAX_TEXT: usize = 64;

/// The end of the errors about a text that is no range.
const EXPECTED: &str =
    "write one range of IPv4 addresses, like 192.168.1.0/24, 192.168.1.10-192.168.1.40, 192.168.1.10-40 or \
                        192.168.1.12";

/// The addresses one run asks: at least one, at most [`MAX_ADDRESSES`]. [`Display`](fmt::Display) gives the text it was read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    text: String,
    addresses: Vec<Ipv4Addr>,
    limit_reached: bool,
    port: Option<u16>,
}

impl Range {
    /// The error is for the person who typed the range: it says what is wrong with it and what can be written.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.chars().nth(MAX_TEXT).is_some() {
            return Err(format!("the range has more than {MAX_TEXT} characters: {EXPECTED}"));
        }
        let (span, port) = text.rsplit_once(':').map_or((text, None), |(span, port)| (span, Some(port)));
        let (first, last) = ends(span).ok_or_else(|| format!("{text:?} is not a range of addresses: {EXPECTED}"))?;
        if last < first {
            return Err(format!("{span} ends before it starts: write the lower address first"));
        }

        let mut to_ask = (first..=last).filter(|a| !matches!(a & 0xFF, 0 | 0xFF)).map(Ipv4Addr::from);
        let addresses: Vec<Ipv4Addr> = to_ask.by_ref().take(MAX_ADDRESSES).collect();
        let limit_reached = to_ask.next().is_some();

        let all = |are: fn(&Ipv4Addr) -> bool| are(&Ipv4Addr::from(last)) && addresses.iter().all(are);
        if !all(is_our_own) {
            return Err(format!("{span} is not a private network: OpenTag looks for devices in private networks only"));
        }
        if addresses.is_empty() {
            return Err(format!(
                "{span} has no address to ask: the network and the broadcast address of a range are left out, and every address \
                 that ends in .0 or .255"
            ));
        }
        let port = match port {
            None => None,
            Some(_) if !all(Ipv4Addr::is_loopback) => {
                return Err(format!(
                    "{span}: leave out the port, only addresses of this computer can have one, like 127.0.0.1:45001"
                ));
            }
            Some(port) => {
                let port = number::<u16>(port).filter(|p| *p != 0);
                Some(port.ok_or_else(|| format!("{text:?}: the port has to be a number from 1 to 65535"))?)
            }
        };
        Ok(Self { text: text.to_owned(), addresses, limit_reached, port })
    }

    /// Whom to ask, in ascending order, each once.
    pub fn addresses(&self) -> &[Ipv4Addr] {
        &self.addresses
    }

    /// The range has more addresses than one run asks.
    pub fn limit_reached(&self) -> bool {
        self.limit_reached
    }

    /// The port to ask instead of the one of the [`Search`](super::Search). Only a range of this computer has one.
    pub fn port(&self) -> Option<u16> {
        self.port
    }
}

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// The first and the last address of `span`, for a network without its network and its broadcast address. A network of one or two
/// addresses (`/32`, `/31`) has neither.
fn ends(span: &str) -> Option<(u32, u32)> {
    if let Some((address, bits)) = span.split_once('/') {
        let address = u32::from(address.parse::<Ipv4Addr>().ok()?);
        let bits = number::<u32>(bits).filter(|bits| *bits <= 32)?;
        let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
        let (network, broadcast) = (address & mask, address | !mask);
        return Some(if bits <= 30 { (network + 1, broadcast - 1) } else { (network, broadcast) });
    }
    let (from, to) = span.split_once('-').unwrap_or((span, span));
    let from: Ipv4Addr = from.parse().ok()?;
    let to = to.parse().ok().or_else(|| {
        let [a, b, c, _] = from.octets();
        Some(Ipv4Addr::new(a, b, c, number(to)?))
    })?;
    Some((from.into(), to.into()))
}

/// A number as a person writes it: no sign and no zeros in front.
fn number<T: FromStr + ToString>(text: &str) -> Option<T> {
    text.parse::<T>().ok().filter(|n| n.to_string() == text)
}

/// An address that has no owner on the internet.
fn is_our_own(address: &Ipv4Addr) -> bool {
    address.is_private() || address.is_link_local() || address.is_loopback() || address.is_documentation()
}

#[cfg(test)]
mod tests {
    use rand::{rngs::StdRng, Rng, SeedableRng};

    use super::*;

    fn asked(text: &str) -> Vec<String> {
        Range::parse(text).unwrap_or_else(|e| panic!("{e}")).addresses().iter().map(|a| a.to_string()).collect()
    }

    fn error(text: &str) -> String {
        Range::parse(text).expect_err(text)
    }

    #[test]
    fn a_range_is_a_network_or_from_and_to_or_one_address() {
        let net = asked("192.168.1.0/24");
        assert_eq!((net.len(), net[0].as_str(), net[253].as_str()), (254, "192.168.1.1", "192.168.1.254"));
        assert_eq!(asked("192.168.1.77/24"), net, "host bits may be set");
        let some = asked("192.168.1.10-192.168.1.40");
        assert_eq!((some.len(), some[0].as_str(), some[30].as_str()), (31, "192.168.1.10", "192.168.1.40"));
        assert_eq!(asked("192.168.1.10-40"), some);
        assert_eq!(asked("192.168.1.12"), ["192.168.1.12"]);
        assert_eq!(asked("192.168.1.12-12"), ["192.168.1.12"]);
        assert_eq!(asked("192.0.2.0/28").len(), 14);
    }

    #[test]
    fn a_range_shows_the_text_it_was_read_from() {
        assert_eq!(Range::parse(" 192.168.1.77/24\n").unwrap().to_string(), "192.168.1.77/24");
        assert_eq!(Range::parse("127.0.0.0/29:45001").unwrap().to_string(), "127.0.0.0/29:45001");
    }

    #[test]
    fn only_a_range_of_this_computer_can_have_a_port() {
        let sims = Range::parse("127.0.0.0/29:45001").unwrap();
        assert_eq!((sims.port(), sims.addresses().len()), (Some(45001), 6));
        assert_eq!(Range::parse("127.0.0.1:65535").unwrap().port(), Some(65535));
        assert_eq!(Range::parse("127.0.0.1-6").unwrap().port(), None);
        // the last two end and begin on this computer
        for span in ["192.168.1.0/24", "192.0.2.3", "10.0.0.1-127.0.0.1", "127.0.0.1-192.168.0.1"] {
            assert_eq!(
                error(&format!("{span}:5000")),
                format!(
                    "{span}: leave out the port, only addresses of this computer can have one, like 127.0.0.1:45001"
                )
            );
        }
        for port in ["", "0", "65536", "+80", "080", "x", " 80"] {
            let text = format!("127.0.0.1:{port}");
            assert_eq!(error(&text), format!("\"{text}\": the port has to be a number from 1 to 65535"));
        }
    }

    #[test]
    fn only_private_networks_are_asked() {
        for text in ["10.1.2.3", "172.16.0.1", "172.31.255.254", "192.168.0.1", "169.254.7.7", "127.0.0.1"] {
            assert_eq!(asked(text), [text]);
        }
        for text in ["192.0.2.1", "198.51.100.1", "203.0.113.1"] {
            assert_eq!(asked(text), [text], "documentation");
        }
        for text in [
            "8.8.8.0/24",
            "8.8.8.8",
            "0.0.0.0/0",
            "0.0.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.167.1.1",
            "100.64.0.0/24",
            "224.0.0.1",
            "239.192.1.1",
            "240.0.0.1",
            "255.255.255.255",
            // begins in a private network and leaves it, among the first 256 or behind them
            "10.255.255.250-11.0.0.5",
            "10.255.255.250-192.168.0.1",
            "10.0.0.0/7",
            "192.168.255.1-192.169.0.1",
            "192.168.1.1-255.255.255.255",
        ] {
            assert_eq!(
                error(text),
                format!("{text} is not a private network: OpenTag looks for devices in private networks only")
            );
        }
    }

    #[test]
    fn a_range_without_an_address_to_ask_is_refused() {
        for text in ["192.168.1.0", "192.168.1.255", "192.168.1.0/32", "192.168.1.255-192.168.2.0"] {
            assert_eq!(
                error(text),
                format!(
                    "{text} has no address to ask: the network and the broadcast address of a range are left out, and every \
                     address that ends in .0 or .255"
                )
            );
        }
        assert_eq!(asked("192.168.1.0/31"), ["192.168.1.1"]);
        assert_eq!(asked("192.168.1.8/31"), ["192.168.1.8", "192.168.1.9"]);
        assert_eq!(asked("192.168.1.8/30"), ["192.168.1.9", "192.168.1.10"]);
    }

    #[test]
    fn a_text_that_is_no_range_is_refused_with_what_can_be_written() {
        for text in [
            "",
            "plc-7.example",
            "localhost",
            "::1",
            "[::1]:44818",
            "fe80::1/64",
            "::ffff:192.168.1.1",
            "192.168.1.0/24,192.168.2.0/24",
            "192.168.1.0/24 192.168.2.0/24",
            "192.168.1.1-5-9",
            "192.168.1.0/24-40",
            "192.168.1.1-192.168.1.0/24",
            "192.168.1",
            "192.168.1.*",
            "192.168.1.256",
            "192.168.1.010",
            "192.168.1.0/33",
            "192.168.1.0/",
            "192.168.1.0/+24",
            "192.168.1.0/024",
            "192.168.1.0/-1",
            "192.168.1.0/255.255.255.0",
            "192.168.1.10-",
            "192.168.1.10-256",
            "192.168.1.10-+40",
            "192.168.1.10-1.40",
            "-192.168.1.10",
            "\u{661}\u{669}\u{662}.168.1.1",
        ] {
            assert_eq!(
                error(text),
                format!(
                    "\"{text}\" is not a range of addresses: write one range of IPv4 addresses, like 192.168.1.0/24, \
                     192.168.1.10-192.168.1.40, 192.168.1.10-40 or 192.168.1.12"
                )
            );
        }
        assert_eq!(error("192.168.1.40-10"), "192.168.1.40-10 ends before it starts: write the lower address first");
    }

    #[test]
    fn an_error_quotes_no_long_text_and_no_control_character() {
        for text in ["x".repeat(65), "192.168.1.1".repeat(100_000)] {
            assert!(
                error(&text).starts_with("the range has more than 64 characters: write one range"),
                "{}",
                text.len()
            );
        }
        assert!(error(&"x".repeat(64)).starts_with("\"xxx"));
        for text in ["a\nb", "\u{1b}[2J", "\u{85}x", "\u{202e}1.2.3.4", "127.0.0.1:\u{202e}1", "8.8.8.8:\u{202e}\n1"] {
            let error = error(text);
            assert!(!error.chars().any(|c| c.is_control() || c == '\u{202e}'), "{error:?}");
        }
    }

    #[test]
    fn a_long_range_is_asked_up_to_the_limit() {
        for (text, last, limit_reached) in [
            ("192.168.1.0/24", "192.168.1.254", false),
            ("192.168.0.0/23", "192.168.1.2", true),
            ("10.0.0.0/8", "10.0.1.2", true),
            ("10.0.0.0-127.0.0.1", "10.0.1.2", true),
            // exactly as many as one run asks, and one more
            ("10.0.0.1-10.0.1.2", "10.0.1.2", false),
            ("10.0.0.1-10.0.1.3", "10.0.1.2", true),
        ] {
            let range = Range::parse(text).unwrap();
            assert_eq!(range.limit_reached(), limit_reached, "{text}");
            assert_eq!(range.addresses().last().unwrap().to_string(), last, "{text}");
            assert!(range.addresses().len() <= 256);
        }
    }

    /// Holds what [`Range::parse`] says of the addresses from `first` to `last` against the rules, one address after the other.
    /// `bits` is the network that was typed.
    fn check(text: &str, first: u32, last: u32, bits: Option<u32>) {
        let left_out = |a: u32| {
            let ends_a_network = bits.is_some_and(|bits| bits <= 30) && (a == first || a == last);
            ends_a_network || a % 256 == 0 || a % 256 == 255
        };
        let ours = |a: u32| {
            let [a, b, c, _] = a.to_be_bytes();
            matches!(
                (a, b, c),
                (10 | 127, ..)
                    | (172, 16..=31, _)
                    | (192, 168, _)
                    | (169, 254, _)
                    | (192, 0, 2)
                    | (198, 51, 100)
                    | (203, 0, 113)
            )
        };
        let mut rest = (first..=last).filter(|a| !left_out(*a));
        let expected: Vec<u32> = rest.by_ref().take(256).collect();
        let allowed = ours(last) && expected.iter().all(|a| ours(*a));
        match Range::parse(text) {
            Ok(range) => {
                assert!(allowed && !expected.is_empty(), "{text}");
                assert_eq!(range.addresses().iter().map(|a| u32::from(*a)).collect::<Vec<_>>(), expected, "{text}");
                assert_eq!(range.limit_reached(), rest.next().is_some(), "{text}");
                assert_eq!(range.port(), None);
            }
            Err(e) if !allowed => assert!(e.contains(" is not a private network: "), "{text}: {e}"),
            Err(e) => assert!(expected.is_empty() && e.contains(" has no address to ask: "), "{text}: {e}"),
        }
    }

    #[test]
    fn no_network_and_no_pair_of_addresses_leads_to_an_address_that_must_not_be_asked() {
        let mut rng = StdRng::seed_from_u64(7);
        let ours = ["10.0.0.0", "172.16.0.0", "192.168.0.0", "169.254.0.0", "127.0.0.0", "192.0.2.0", "203.0.113.0"];
        for n in 0..2000usize {
            // near the start of a network of ours, or anywhere
            let address = match ours.get(n % (ours.len() + 1)) {
                Some(network) => u32::from(network.parse::<Ipv4Addr>().unwrap()) + rng.random_range(0..0x4_0000),
                None => rng.random(),
            };
            let shown = Ipv4Addr::from(address);
            for bits in 0..=32 {
                let size = 1u64 << (32 - bits);
                let first = (u64::from(address) / size * size) as u32;
                check(&format!("{shown}/{bits}"), first, (u64::from(first) + size - 1) as u32, Some(bits));
            }
            let to = address.saturating_add(rng.random_range(0..0x400));
            check(&format!("{shown}-{}", Ipv4Addr::from(to)), address, to, None);
            let to = rng.random_range(address..=u32::MAX);
            check(&format!("{shown}-{}", Ipv4Addr::from(to)), address, to, None);
            check(&shown.to_string(), address, address, None);
        }
    }
}
