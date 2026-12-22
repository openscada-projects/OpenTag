//! Point addresses: `[<CA>.]<IOA>[.<TYPE>][.<ATTRIBUTE>]`.
//!
//! - `CA` is the common address of the station (1..=65534); left out it is the first of the device's
//!   `common_addresses` (default 1). `IOA` is the information object address (0..=16777215).
//! - `TYPE` says what the point must be: `SP`, `DP`, `ST`, `BO`, `NA`, `NB`, `NC`, `IT` or a type name such as
//!   `M_ME_NC_1` (a name with a time tag, `M_ME_TF_1`, means the same measurand). A point of another kind reads as
//!   `bad_decode`. Without a type the point is read as whatever the station sends.
//! - `ATTRIBUTE`: `VALUE` (default), `FLAGS` (the quality octet), `IV`, `NT`, `SB`, `BL`, `OV` (one bit, a bool) and
//!   `TIME` (the station's time tag as epoch milliseconds, or ISO text for a string tag).
//!
//! Examples: `47.1001`, `47.1001.M_ME_NC_1`, `1001.SP`, `47.1001.NT`, `47.1001.TIME`. A leading `write:`, `set:`,
//! `select:`, `cmd:`, `sync:` and the like is refused: the driver only reads (ADR-0008).
//!
//! Pure; the vectors are `tests/conformance/iec104/addresses/`.

use std::fmt;

use opentag_core::config::DType;
use opentag_iec104::asdu::{self, Family};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    Iv,
    Nt,
    Sb,
    Bl,
    Ov,
}

impl Flag {
    pub fn mask(self) -> u8 {
        match self {
            Flag::Iv => asdu::Quality::IV,
            Flag::Nt => asdu::Quality::NT,
            Flag::Sb => asdu::Quality::SB,
            Flag::Bl => asdu::Quality::BL,
            Flag::Ov => asdu::Quality::OV,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Flag::Iv => "IV",
            Flag::Nt => "NT",
            Flag::Sb => "SB",
            Flag::Bl => "BL",
            Flag::Ov => "OV",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attribute {
    Value,
    Flags,
    Flag(Flag),
    Time,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointAddress {
    pub common_address: u16,
    pub ioa: u32,
    pub family: Option<Family>,
    pub attribute: Attribute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Syntax,
    CommonAddress,
    Ioa,
    TypeName,
    Attribute,
    DType,
    /// A prefix that asks for a write, a command or a clock change.
    Write,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Syntax => "syntax",
            Reason::CommonAddress => "common_address",
            Reason::Ioa => "ioa",
            Reason::TypeName => "type",
            Reason::Attribute => "attribute",
            Reason::DType => "dtype",
            Reason::Write => "write",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressError {
    pub reason: Reason,
    pub message: String,
}

impl fmt::Display for AddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AddressError {}

fn err(reason: Reason, message: impl Into<String>) -> AddressError {
    AddressError { reason, message: message.into() }
}

const WRITE_WORDS: [&str; 18] = [
    "write", "set", "w", "cmd", "command", "select", "execute", "operate", "sync", "clock", "reset", "freeze", "param",
    "send", "put", "activate", "setpoint", "control",
];

/// The type a name stands for: the short names and every monitor type name.
pub fn family_of(name: &str) -> Option<Family> {
    let up = name.to_ascii_uppercase();
    Some(match up.as_str() {
        "SP" => Family::SinglePoint,
        "DP" => Family::DoublePoint,
        "ST" => Family::StepPosition,
        "BO" => Family::Bitstring,
        "NA" => Family::Normalized,
        "NB" => Family::Scaled,
        "NC" => Family::Float,
        "IT" => Family::IntegratedTotals,
        _ => asdu::TYPES.iter().find(|t| t.name == up)?.family,
    })
}

/// The short name of a family, as a generated address spells it.
pub fn family_name(f: Family) -> &'static str {
    match f {
        Family::SinglePoint => "SP",
        Family::DoublePoint => "DP",
        Family::StepPosition => "ST",
        Family::Bitstring => "BO",
        Family::Normalized => "NA",
        Family::Scaled => "NB",
        Family::Float => "NC",
        Family::IntegratedTotals => "IT",
    }
}

fn attribute_of(token: &str) -> Option<Attribute> {
    Some(match token.to_ascii_uppercase().as_str() {
        "VALUE" => Attribute::Value,
        "FLAGS" => Attribute::Flags,
        "IV" => Attribute::Flag(Flag::Iv),
        "NT" => Attribute::Flag(Flag::Nt),
        "SB" => Attribute::Flag(Flag::Sb),
        "BL" => Attribute::Flag(Flag::Bl),
        "OV" => Attribute::Flag(Flag::Ov),
        "TIME" => Attribute::Time,
        _ => return None,
    })
}

fn number(token: &str) -> Option<u64> {
    (!token.is_empty() && token.len() <= 10 && token.bytes().all(|b| b.is_ascii_digit()))
        .then(|| token.parse().ok())
        .flatten()
}

fn is_integer(d: DType) -> bool {
    matches!(
        d,
        DType::Int8
            | DType::Uint8
            | DType::Int16
            | DType::Uint16
            | DType::Int32
            | DType::Uint32
            | DType::Int64
            | DType::Uint64
    )
}

fn is_float(d: DType) -> bool {
    matches!(d, DType::Float32 | DType::Float64)
}

fn dtype_ok(address: &PointAddress, dtype: DType) -> Result<(), AddressError> {
    let bad = |what: &str| err(Reason::DType, format!("{what} cannot be read as {}", dtype.as_str()));
    // the dtypes of D-470 that no information object reads as
    if matches!(dtype, DType::Bcd16 | DType::Bcd32) {
        return Err(err(
            Reason::DType,
            format!("IEC 104 values are binary, not BCD: use an integer or float type, not {}", dtype.as_str()),
        ));
    }
    if dtype == DType::Date && address.attribute != Attribute::Time {
        return Err(err(
            Reason::DType,
            "data type date reads the time tag of a point: add .TIME to the address (for example 1.1001.TIME)"
                .to_string(),
        ));
    }
    match address.attribute {
        Attribute::Value => {
            if dtype == DType::String {
                return Err(bad("a value"));
            }
            match address.family {
                Some(Family::SinglePoint | Family::DoublePoint) if is_float(dtype) => {
                    Err(bad("a single or double point"))
                }
                Some(Family::StepPosition | Family::Bitstring | Family::Scaled | Family::IntegratedTotals)
                    if dtype == DType::Bool =>
                {
                    Err(bad("a number"))
                }
                Some(Family::Normalized | Family::Float) if dtype == DType::Bool => Err(bad("a measurand")),
                _ => Ok(()),
            }
        }
        Attribute::Flags if !is_integer(dtype) => Err(bad("the quality octet")),
        Attribute::Flag(_) if dtype != DType::Bool => Err(bad("a quality bit")),
        Attribute::Time
            if !matches!(dtype, DType::Date | DType::Int64 | DType::Uint64 | DType::Float64 | DType::String) =>
        {
            Err(bad("a time (a date, or epoch milliseconds)"))
        }
        _ => Ok(()),
    }
}

/// Parse `text` for a tag of `dtype`. `default_ca` stands for a left-out common address.
pub fn parse_address(text: &str, dtype: DType, default_ca: u16) -> Result<PointAddress, AddressError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(err(Reason::Syntax, "the address is empty: write <CA>.<IOA>, for example 47.1001"));
    }
    if let Some((word, _)) = text.split_once(':') {
        let word = word.trim().to_ascii_lowercase();
        return Err(if WRITE_WORDS.contains(&word.as_str()) {
            err(Reason::Write, format!("{word}: is a write; this driver only reads (a station is never commanded)"))
        } else {
            err(
                Reason::Syntax,
                format!("{text:?}: no ':' in an IEC 104 address, write <CA>.<IOA>, for example 47.1001"),
            )
        });
    }
    let tokens: Vec<&str> = text.split('.').collect();
    if tokens.iter().any(|t| t.is_empty() || t.contains(char::is_whitespace)) {
        return Err(err(
            Reason::Syntax,
            format!("{text:?}: empty or blank part: write <CA>.<IOA>[.<TYPE>][.<ATTRIBUTE>]"),
        ));
    }
    let Some(first) = number(tokens[0]) else {
        return Err(err(
            Reason::Syntax,
            format!("{text:?}: starts with {:?}, which is not a number (the common address or the IOA)", tokens[0]),
        ));
    };
    // CA.IOA, or a bare IOA followed by a type or an attribute
    let (ca, ioa_token, rest): (Option<u64>, u64, &[&str]) = match tokens.get(1).and_then(|t| number(t)) {
        Some(second) => (Some(first), second, &tokens[2..]),
        None => (None, first, &tokens[1..]),
    };
    let common_address = match ca {
        None => default_ca,
        Some(n) if (1..=65534).contains(&n) => n as u16,
        Some(n) => {
            return Err(err(
                Reason::CommonAddress,
                format!("common address {n}: must be 1..65534 (0 is unused, 65535 is the global address)"),
            ))
        }
    };
    if ioa_token > 0x00FF_FFFF {
        return Err(err(Reason::Ioa, format!("information object address {ioa_token}: must be 0..16777215")));
    }
    let mut family = None;
    let mut attribute = Attribute::Value;
    let mut parts = rest.iter().peekable();
    if let Some(&&t) = parts.peek() {
        if attribute_of(t).is_none() {
            family = Some(family_of(t).ok_or_else(|| {
                err(Reason::TypeName, format!("{t:?} is neither a type (SP, DP, ST, BO, NA, NB, NC, IT or M_ME_NC_1 ...) nor an attribute (VALUE, FLAGS, IV, NT, SB, BL, OV, TIME)"))
            })?);
            parts.next();
        }
    }
    if let Some(&t) = parts.next() {
        attribute = attribute_of(t).ok_or_else(|| {
            err(Reason::Attribute, format!("attribute {t:?}: use VALUE, FLAGS, IV, NT, SB, BL, OV or TIME"))
        })?;
    }
    if parts.next().is_some() {
        return Err(err(Reason::Syntax, format!("{text:?}: too many parts after the IOA")));
    }
    let address = PointAddress { common_address, ioa: ioa_token as u32, family, attribute };
    dtype_ok(&address, dtype)?;
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dtypes_of_d470_are_read_or_refused() {
        assert!(parse_address("1.1001", DType::Int8, 1).is_ok() && parse_address("1.1001", DType::Uint8, 1).is_ok());
        assert!(parse_address("1.1001.TIME", DType::Date, 1).is_ok());
        for (text, dtype, why) in [
            ("1.1001", DType::Bcd16, "not BCD"),
            ("1.1001", DType::Bcd32, "not BCD"),
            ("1.1001", DType::Date, "add .TIME"),
            ("1.1001.TIME", DType::Int8, "a time"),
        ] {
            let e = parse_address(text, dtype, 1).unwrap_err();
            assert_eq!(e.reason, Reason::DType, "{text}");
            assert!(e.message.contains(why), "{text} as {dtype:?}: {}", e.message);
        }
    }

    #[test]
    fn forms() {
        let a = parse_address("47.1001", DType::Float32, 1).unwrap();
        assert_eq!((a.common_address, a.ioa, a.family, a.attribute), (47, 1001, None, Attribute::Value));
        let a = parse_address("1001.SP", DType::Bool, 9).unwrap();
        assert_eq!((a.common_address, a.family), (9, Some(Family::SinglePoint)));
        let a = parse_address("47.1001.M_ME_TF_1.nt", DType::Bool, 1).unwrap();
        assert_eq!((a.family, a.attribute), (Some(Family::Float), Attribute::Flag(Flag::Nt)));
        let a = parse_address("5.0.TIME", DType::String, 1).unwrap();
        assert_eq!((a.ioa, a.attribute), (0, Attribute::Time));
        let a = parse_address("5.6.7.FLAGS", DType::Uint16, 1);
        assert_eq!(a.unwrap_err().reason, Reason::TypeName);
    }

    #[test]
    fn writes_are_refused() {
        for t in ["write:47.1", "Set:1.2", "select:1.2", "cmd:3", "sync:1.0", "operate:1.1", "freeze:1.1"] {
            assert_eq!(parse_address(t, DType::Int32, 1).unwrap_err().reason, Reason::Write, "{t}");
        }
        assert_eq!(parse_address("x:1.1", DType::Int32, 1).unwrap_err().reason, Reason::Syntax);
    }

    #[test]
    fn refusals() {
        for (t, d, r) in [
            ("", DType::Int32, Reason::Syntax),
            ("a.1", DType::Int32, Reason::Syntax),
            ("1..2", DType::Int32, Reason::Syntax),
            ("0.5", DType::Int32, Reason::CommonAddress),
            ("65535.5", DType::Int32, Reason::CommonAddress),
            ("1.16777216", DType::Int32, Reason::Ioa),
            ("1.2.XX", DType::Int32, Reason::TypeName),
            ("1.2.SP.RAW", DType::Bool, Reason::Attribute),
            ("1.2.SP.IV.X", DType::Bool, Reason::Syntax),
            ("1.2", DType::String, Reason::DType),
            ("1.2.NC", DType::Bool, Reason::DType),
            ("1.2.SP", DType::Float32, Reason::DType),
            ("1.2.FLAGS", DType::Bool, Reason::DType),
            ("1.2.IV", DType::Int16, Reason::DType),
            ("1.2.TIME", DType::Int32, Reason::DType),
        ] {
            assert_eq!(parse_address(t, d, 1).map_err(|e| e.reason), Err(r), "{t}");
        }
    }
}
