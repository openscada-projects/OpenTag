//! Tag addresses of the `snmp` driver: an object identifier, as numbers (`1.3.6.1.2.1.1.3.0`, a leading dot is
//! allowed) or as a name from [`names`](crate::names) followed by the index (`sysUpTime.0`, `ifInOctets.2`).
//! A leading `next:` reads with GETNEXT: the value of the first object after the OID (`next:ifDescr` is the first
//! row of the column), where a plain address reads exactly that object with GET.
//!
//! Vectors: tests/conformance/snmp/addresses.

use crate::names;

/// The longest OID SNMP allows (RFC 3416 section 4.2.1).
pub const MAX_ARCS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SnmpAddress {
    pub oid: Vec<u32>,
    /// GETNEXT instead of GET.
    pub next: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Empty,
    BadOid,
    UnknownName,
    TooShort,
    TooLong,
    BadFirstArc,
    BadSecondArc,
    Write,
}

impl Reason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Reason::Empty => "empty",
            Reason::BadOid => "bad_oid",
            Reason::UnknownName => "unknown_name",
            Reason::TooShort => "too_short",
            Reason::TooLong => "too_long",
            Reason::BadFirstArc => "bad_first_arc",
            Reason::BadSecondArc => "bad_second_arc",
            Reason::Write => "write",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressError {
    pub reason: Reason,
    pub message: String,
}

fn err(reason: Reason, message: impl Into<String>) -> AddressError {
    AddressError { reason, message: message.into() }
}

impl SnmpAddress {
    /// The form opentag writes: numbers, `next:` in front for GETNEXT. It parses back to the same address.
    pub fn text(&self) -> String {
        format!("{}{}", if self.next { "next:" } else { "" }, names::dotted(&self.oid))
    }
}

pub fn parse_snmp_address(text: &str) -> Result<SnmpAddress, AddressError> {
    let t = text.trim();
    if t.is_empty() {
        return Err(err(Reason::Empty, "the address is empty: give an OID such as 1.3.6.1.2.1.1.3.0 or sysUpTime.0"));
    }
    let lower = t.to_ascii_lowercase();
    for word in ["set:", "write:", "trap:", "inform:"] {
        if lower.starts_with(word) {
            return Err(err(
                Reason::Write,
                format!("{word} is not a read: this driver only reads (GET, GETNEXT, GETBULK)"),
            ));
        }
    }
    let (next, body) = match lower.strip_prefix("next:").or_else(|| lower.strip_prefix("getnext:")) {
        Some(_) => (true, t[t.find(':').expect("the prefix has a colon") + 1..].trim()),
        None => (false, t),
    };
    let body = body.strip_prefix('.').unwrap_or(body);
    if body.is_empty() {
        return Err(err(Reason::Empty, "the OID after next: is missing"));
    }
    let oid = if body.starts_with(|c: char| c.is_ascii_digit()) {
        names::arcs_of(body).ok_or_else(|| {
            err(
                Reason::BadOid,
                format!("{body:?} is not an OID: expected numbers separated by dots, e.g. 1.3.6.1.2.1.1.3.0"),
            )
        })?
    } else {
        let (name, index) = match body.find('.') {
            Some(at) => (&body[..at], Some(&body[at + 1..])),
            None => (body, None),
        };
        let mut oid = names::oid_of(name).ok_or_else(|| {
            err(
                Reason::UnknownName,
                format!("{name:?} is not a known object name: write its OID as numbers (1.3.6.1.2.1.1.3.0)"),
            )
        })?;
        if let Some(index) = index {
            oid.extend(names::arcs_of(index).ok_or_else(|| {
                err(
                    Reason::BadOid,
                    format!("the index {index:?} after {name} must be numbers separated by dots, e.g. {name}.0"),
                )
            })?);
        }
        oid
    };
    if oid.len() < 2 {
        return Err(err(Reason::TooShort, "an OID has at least two numbers"));
    }
    if oid.len() > MAX_ARCS {
        return Err(err(Reason::TooLong, format!("an OID has at most {MAX_ARCS} numbers")));
    }
    if oid[0] > 2 {
        return Err(err(Reason::BadFirstArc, format!("the first number of an OID is 0, 1 or 2, not {}", oid[0])));
    }
    if oid[0] < 2 && oid[1] > 39 {
        return Err(err(
            Reason::BadSecondArc,
            format!("the second number is at most 39 under {}, not {}", oid[0], oid[1]),
        ));
    }
    Ok(SnmpAddress { oid, next })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms() {
        let a = parse_snmp_address(".1.3.6.1.2.1.1.3.0").unwrap();
        assert_eq!((a.text().as_str(), a.next), ("1.3.6.1.2.1.1.3.0", false));
        assert_eq!(parse_snmp_address("sysUpTime.0").unwrap(), a);
        let n = parse_snmp_address("NEXT: ifDescr").unwrap();
        assert_eq!((n.text().as_str(), n.next), ("next:1.3.6.1.2.1.2.2.1.2", true));
        assert_eq!(parse_snmp_address(&n.text()).unwrap(), n);
    }

    #[test]
    fn refusals() {
        for (text, reason) in [
            ("", Reason::Empty),
            ("next:", Reason::Empty),
            ("1.3.6.x", Reason::BadOid),
            ("1..3", Reason::BadOid),
            ("nope.0", Reason::UnknownName),
            ("sysDescr.a", Reason::BadOid),
            ("1", Reason::TooShort),
            ("3.1.2", Reason::BadFirstArc),
            ("1.40.1", Reason::BadSecondArc),
            ("set:1.3.6.1.2.1.1.5.0", Reason::Write),
            ("1.3.6.1.4294967296", Reason::BadOid),
        ] {
            assert_eq!(parse_snmp_address(text).unwrap_err().reason, reason, "{text}");
        }
        let long = format!("1.3.{}", vec!["1"; 127].join("."));
        assert_eq!(parse_snmp_address(&long).unwrap_err().reason, Reason::TooLong);
    }
}
