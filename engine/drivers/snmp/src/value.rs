//! An SNMP value and how it becomes a tag value of a given dtype. Pure: vectors `snmp/values`.
//!
//! The rules (D-362):
//! - a number reads as any integer or float dtype when it fits (`bad_decode` when it does not), a text that is a
//!   decimal number too (some agents report `21.5` as an OCTET STRING);
//! - `bool`: 0 and 2 are false, 1 is true (SNMP's TruthValue is true(1) and false(2), and a status of 1 up, 2 down reads
//!   the same way); anything else is `bad_decode`;
//! - `string`: text as is when it is printable UTF-8, otherwise hexadecimal pairs with colons (`00:1b:21:3c:4d:5e`, a
//!   MAC address); an IpAddress and an OBJECT IDENTIFIER as dotted text; a number as its decimal digits;
//! - `noSuchObject`, `noSuchInstance` and `endOfMibView` are `bad_config` (the agent does not have the object);
//! - an Opaque that holds a float or a double (net-snmp's `9f78` and `9f79` forms) is that number.

use chrono::{DateTime, Utc};
use opentag_core::value::{Quality, TagValue, Value};

use crate::names;

/// What the agent sent for one object, owned.
#[derive(Debug, Clone, PartialEq)]
pub enum Raw {
    Integer(i64),
    Counter32(u32),
    Gauge32(u32),
    TimeTicks(u32),
    Counter64(u64),
    Octets(Vec<u8>),
    IpAddress([u8; 4]),
    Oid(Vec<u32>),
    Opaque(Vec<u8>),
    Boolean(bool),
    Null,
    NoSuchObject,
    NoSuchInstance,
    EndOfMibView,
    /// A type that is not an SNMP data type (a PDU, a sequence).
    Other,
}

impl Raw {
    /// The type as net-snmp names it.
    pub fn type_name(&self) -> &'static str {
        match self {
            Raw::Integer(_) => "INTEGER",
            Raw::Counter32(_) => "Counter32",
            Raw::Gauge32(_) => "Gauge32",
            Raw::TimeTicks(_) => "TimeTicks",
            Raw::Counter64(_) => "Counter64",
            Raw::Octets(_) => "OCTET STRING",
            Raw::IpAddress(_) => "IpAddress",
            Raw::Oid(_) => "OBJECT IDENTIFIER",
            Raw::Opaque(_) => "Opaque",
            Raw::Boolean(_) => "BOOLEAN",
            Raw::Null => "NULL",
            Raw::NoSuchObject => "noSuchObject",
            Raw::NoSuchInstance => "noSuchInstance",
            Raw::EndOfMibView => "endOfMibView",
            Raw::Other => "unsupported type",
        }
    }

    /// The agent has no such object (an exception value, RFC 3416 section 4.2.1).
    pub fn is_missing(&self) -> bool {
        matches!(self, Raw::NoSuchObject | Raw::NoSuchInstance | Raw::EndOfMibView)
    }

    fn number(&self) -> Option<Num> {
        match self {
            Raw::Integer(i) => Some(Num::Int(i128::from(*i))),
            Raw::Counter32(u) | Raw::Gauge32(u) | Raw::TimeTicks(u) => Some(Num::Int(i128::from(*u))),
            Raw::Counter64(u) => Some(Num::Int(i128::from(*u))),
            Raw::Boolean(b) => Some(Num::Int(i128::from(*b))),
            Raw::Octets(b) => decimal(b),
            Raw::Opaque(b) => float_of_opaque(b).map(Num::Float),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Num {
    Int(i128),
    Float(f64),
}

/// A decimal number written as text: `42`, `-7`, `21.5`, `1e3`.
fn decimal(bytes: &[u8]) -> Option<Num> {
    let s = std::str::from_utf8(bytes).ok()?.trim();
    if s.is_empty() || s.len() > 40 {
        return None;
    }
    if let Ok(i) = s.parse::<i128>() {
        return Some(Num::Int(i));
    }
    let digits = s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'));
    digits.then(|| s.parse::<f64>().ok().filter(|f| f.is_finite()).map(Num::Float)).flatten()
}

/// net-snmp's Opaque float (`9f 78 04` and four bytes) and double (`9f 79 08` and eight bytes).
pub fn float_of_opaque(b: &[u8]) -> Option<f64> {
    match b {
        [0x9f, 0x78, 0x04, rest @ ..] if rest.len() == 4 => Some(f64::from(f32::from_be_bytes(rest.try_into().ok()?))),
        [0x9f, 0x79, 0x08, rest @ ..] if rest.len() == 8 => Some(f64::from_be_bytes(rest.try_into().ok()?)),
        _ => None,
    }
    .filter(|f| f.is_finite())
}

/// Text that can be shown as it is: valid UTF-8 and no control characters but tab, line feed and carriage return.
fn printable(b: &[u8]) -> Option<&str> {
    let s = std::str::from_utf8(b).ok()?;
    s.chars().all(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r')).then_some(s)
}

/// Bytes as hexadecimal pairs separated by colons.
pub fn hex_colons(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(":")
}

/// The text of a value, for a `string` tag and for browse descriptions.
pub fn as_text(raw: &Raw) -> Option<String> {
    Some(match raw {
        Raw::Octets(b) | Raw::Opaque(b) => match printable(b) {
            Some(s) if !matches!(raw, Raw::Opaque(_)) => s.to_string(),
            _ => hex_colons(b),
        },
        Raw::IpAddress(a) => format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3]),
        Raw::Oid(o) => names::dotted(o),
        Raw::Integer(i) => i.to_string(),
        Raw::Counter32(u) | Raw::Gauge32(u) | Raw::TimeTicks(u) => u.to_string(),
        Raw::Counter64(u) => u.to_string(),
        Raw::Boolean(b) => b.to_string(),
        _ => return None,
    })
}

/// Why a value is not a tag value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    pub quality: Quality,
    pub reason: String,
}

fn rejected(quality: Quality, reason: impl Into<String>) -> Rejected {
    Rejected { quality, reason: reason.into() }
}

fn fits(n: i128, lo: i128, hi: i128, dtype: &str, raw: &Raw) -> Result<Value, Rejected> {
    if (lo..=hi).contains(&n) {
        Ok(if n >= 0 { Value::from_u64(n as u64) } else { Value::Int(n as i64) })
    } else {
        Err(rejected(Quality::BadDecode, format!("{} {n} does not fit {dtype}", raw.type_name())))
    }
}

/// Why a dtype has no SNMP reading at all (D-470), found when the tags are planned.
pub fn no_snmp_form(dtype: &str) -> Option<&'static str> {
    match dtype {
        "bcd16" | "bcd32" => Some("SNMP numbers are binary, not BCD: use an integer dtype"),
        "date" => Some(
            "an SNMP DateAndTime is an octet string whose form depends on the agent: read it with dtype string (TimeTicks reads as uint32)",
        ),
        _ => None,
    }
}

/// The tag value a GET reply and a notification both give for `raw` read as `dtype`, stamped `ts`: good, or the quality
/// [`decode`] gives it (D-362, D-500).
pub fn to_tag_value(raw: &Raw, dtype: &str, ts: DateTime<Utc>) -> TagValue {
    match decode(raw, dtype) {
        Ok(v) => TagValue::good(v, ts),
        Err(r) => {
            tracing::debug!(reason = %r.reason, quality = r.quality.as_str(), "snmp decode");
            TagValue::bad(r.quality, Some(ts))
        }
    }
}

/// The tag value of `raw` read as `dtype`.
pub fn decode(raw: &Raw, dtype: &str) -> Result<Value, Rejected> {
    if raw.is_missing() {
        return Err(rejected(Quality::BadConfig, format!("the agent has no such object ({})", raw.type_name())));
    }
    if matches!(raw, Raw::Null | Raw::Other) {
        return Err(rejected(Quality::BadDecode, format!("the agent sent {}", raw.type_name())));
    }
    if dtype == "string" {
        return as_text(raw).map(Value::Str).ok_or_else(|| rejected(Quality::BadDecode, "no text form"));
    }
    let Some(n) = raw.number() else {
        return Err(rejected(Quality::BadDecode, format!("{} cannot be read as {dtype}", raw.type_name())));
    };
    let int = |n: Num, what: &str| match n {
        Num::Int(i) => Ok(i),
        Num::Float(f) if f.fract() == 0.0 && f.abs() < 1e18 => Ok(f as i128),
        Num::Float(f) => Err(rejected(Quality::BadDecode, format!("{f} is not a whole number for {what}"))),
    };
    match dtype {
        "bool" => match int(n, dtype)? {
            0 | 2 => Ok(Value::Bool(false)),
            1 => Ok(Value::Bool(true)),
            other => Err(rejected(Quality::BadDecode, format!("{other} is not 0, 1 or 2 for bool"))),
        },
        "int8" => fits(int(n, dtype)?, i8::MIN.into(), i8::MAX.into(), dtype, raw),
        "uint8" => fits(int(n, dtype)?, 0, u8::MAX.into(), dtype, raw),
        "int16" => fits(int(n, dtype)?, i16::MIN.into(), i16::MAX.into(), dtype, raw),
        "uint16" => fits(int(n, dtype)?, 0, u16::MAX.into(), dtype, raw),
        "int32" => fits(int(n, dtype)?, i32::MIN.into(), i32::MAX.into(), dtype, raw),
        "uint32" => fits(int(n, dtype)?, 0, u32::MAX.into(), dtype, raw),
        "int64" => fits(int(n, dtype)?, i64::MIN.into(), i64::MAX.into(), dtype, raw),
        "uint64" => fits(int(n, dtype)?, 0, u64::MAX.into(), dtype, raw),
        "float32" | "float64" => {
            let f = match n {
                Num::Int(i) => i as f64,
                Num::Float(f) => f,
            };
            if dtype == "float32" && f.is_finite() && f.abs() > f64::from(f32::MAX) {
                return Err(rejected(Quality::BadDecode, format!("{f} does not fit float32")));
            }
            Ok(Value::Float(if dtype == "float32" { f64::from(f as f32) } else { f }))
        }
        other => Err(rejected(Quality::BadConfig, format!("unknown dtype {other}"))),
    }
}

/// The dtype a browse proposes for a value, `None` for a value no tag can hold.
pub fn dtype_of(raw: &Raw) -> Option<&'static str> {
    match raw {
        Raw::Integer(_) => Some("int32"),
        Raw::Counter32(_) | Raw::Gauge32(_) | Raw::TimeTicks(_) => Some("uint32"),
        Raw::Counter64(_) => Some("uint64"),
        Raw::Octets(_) | Raw::IpAddress(_) | Raw::Oid(_) => Some("string"),
        Raw::Opaque(b) => Some(match b.as_slice() {
            [0x9f, 0x78, ..] => "float32",
            [0x9f, 0x79, ..] => "float64",
            _ => "string",
        }),
        Raw::Boolean(_) => Some("bool"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Raw {
        Raw::Octets(s.as_bytes().to_vec())
    }

    #[test]
    fn numbers_fit_or_are_refused() {
        assert_eq!(decode(&Raw::Integer(-5), "int16"), Ok(Value::Int(-5)));
        assert_eq!(decode(&Raw::Counter32(4_000_000_000), "uint32"), Ok(Value::Int(4_000_000_000)));
        assert_eq!(decode(&Raw::Counter32(4_000_000_000), "int32").unwrap_err().quality, Quality::BadDecode);
        assert_eq!(decode(&Raw::Integer(-1), "uint16").unwrap_err().quality, Quality::BadDecode);
        assert_eq!(decode(&Raw::Counter64(u64::MAX), "uint64"), Ok(Value::UInt(u64::MAX)));
        assert_eq!(decode(&Raw::Counter64(u64::MAX), "int64").unwrap_err().quality, Quality::BadDecode);
        assert_eq!(decode(&Raw::TimeTicks(100), "float64"), Ok(Value::Float(100.0)));
        assert_eq!(decode(&Raw::Integer(7), "float32"), Ok(Value::Float(7.0)));
    }

    #[test]
    fn text_that_is_a_number() {
        assert_eq!(decode(&text("21.5"), "float32"), Ok(Value::Float(21.5)));
        assert_eq!(decode(&text(" 42 "), "int32"), Ok(Value::Int(42)));
        assert_eq!(decode(&text("4.0"), "int32"), Ok(Value::Int(4)));
        assert_eq!(decode(&text("4.5"), "int32").unwrap_err().quality, Quality::BadDecode);
        assert_eq!(decode(&text("warm"), "float32").unwrap_err().quality, Quality::BadDecode);
        assert_eq!(decode(&text("nan"), "float32").unwrap_err().quality, Quality::BadDecode);
    }

    #[test]
    fn booleans_follow_truth_value() {
        for (raw, want) in [(0, false), (1, true), (2, false)] {
            assert_eq!(decode(&Raw::Integer(raw), "bool"), Ok(Value::Bool(want)));
        }
        assert_eq!(decode(&Raw::Integer(3), "bool").unwrap_err().quality, Quality::BadDecode);
    }

    #[test]
    fn strings() {
        assert_eq!(decode(&text("Linux box"), "string"), Ok(Value::Str("Linux box".into())));
        assert_eq!(
            decode(&Raw::Octets(vec![0, 0x1b, 0x21, 0x3c, 0x4d, 0x5e]), "string"),
            Ok(Value::Str("00:1b:21:3c:4d:5e".into()))
        );
        assert_eq!(decode(&Raw::IpAddress([192, 0, 2, 7]), "string"), Ok(Value::Str("192.0.2.7".into())));
        assert_eq!(
            decode(&Raw::Oid(vec![1, 3, 6, 1, 4, 1, 8072]), "string"),
            Ok(Value::Str("1.3.6.1.4.1.8072".into()))
        );
        assert_eq!(decode(&Raw::Integer(3), "string"), Ok(Value::Str("3".into())));
        assert_eq!(decode(&Raw::Octets(vec![0xff, 0xfe]), "string"), Ok(Value::Str("ff:fe".into())));
        assert_eq!(decode(&Raw::Oid(vec![1, 3]), "int32").unwrap_err().quality, Quality::BadDecode);
    }

    #[test]
    fn missing_objects_are_a_configuration_fault() {
        for raw in [Raw::NoSuchObject, Raw::NoSuchInstance, Raw::EndOfMibView] {
            assert_eq!(decode(&raw, "int32").unwrap_err().quality, Quality::BadConfig);
            assert_eq!(decode(&raw, "string").unwrap_err().quality, Quality::BadConfig);
        }
        assert_eq!(decode(&Raw::Null, "int32").unwrap_err().quality, Quality::BadDecode);
    }

    #[test]
    fn opaque_floats() {
        let f = Raw::Opaque([&[0x9f, 0x78, 0x04][..], &21.5f32.to_be_bytes()].concat());
        assert_eq!(decode(&f, "float32"), Ok(Value::Float(21.5)));
        assert_eq!(dtype_of(&f), Some("float32"));
        let d = Raw::Opaque([&[0x9f, 0x79, 0x08][..], &(-0.25f64).to_be_bytes()].concat());
        assert_eq!(decode(&d, "float64"), Ok(Value::Float(-0.25)));
        assert_eq!(decode(&Raw::Opaque(vec![1, 2]), "float32").unwrap_err().quality, Quality::BadDecode);
    }

    #[test]
    fn browse_dtypes() {
        assert_eq!(dtype_of(&Raw::Integer(1)), Some("int32"));
        assert_eq!(dtype_of(&Raw::TimeTicks(1)), Some("uint32"));
        assert_eq!(dtype_of(&Raw::Counter64(1)), Some("uint64"));
        assert_eq!(dtype_of(&text("x")), Some("string"));
        assert_eq!(dtype_of(&Raw::Null), None);
        assert_eq!(dtype_of(&Raw::NoSuchObject), None);
    }
}
