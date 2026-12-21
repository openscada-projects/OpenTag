//! Point addresses. Two forms read the same point:
//!
//! - opentag: `<type>:<index>[.<attribute>]`, for example `AI:12`, `BI:3`, `CNT:0`, `AI:4.FLAGS`;
//! - KEPServerEX "DNP3 Client": `OBJ.VAR.IDX.SUB`, for example `30.0.12.Value` or `1.0.9.Flags`. Only the object
//!   groups opentag reads (1, 3, 10, 20, 21, 30, 40) and the sub-types that read are accepted; the variation does not
//!   choose what is requested (class polls return the outstation's variations).
//!
//! Pure; the vectors are `tests/conformance/dnp3/addresses/`.

use std::fmt;

use opentag_core::config::DType;
use opentag_dnp3::response::flags;
pub use opentag_dnp3::response::PointKind;

/// Which part of a point a tag reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attribute {
    Value,
    /// The whole flags octet; for binary and double-bit points with the state bits.
    Flags,
    /// One flag, a bool.
    Flag(u8),
    /// The time of the last event that carried one.
    Time,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointAddress {
    pub kind: PointKind,
    pub index: u16,
    pub attribute: Attribute,
}

/// Why an address was refused (the vector files name these).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Syntax,
    PointType,
    Index,
    Attribute,
    DType,
    /// A KEPServerEX sub-type that writes to the device.
    Write,
    /// A KEPServerEX object group opentag does not read.
    Unsupported,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Syntax => "syntax",
            Reason::PointType => "point_type",
            Reason::Index => "index",
            Reason::Attribute => "attribute",
            Reason::DType => "dtype",
            Reason::Write => "write",
            Reason::Unsupported => "unsupported",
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

pub const KINDS: [PointKind; 7] = [
    PointKind::BinaryInput,
    PointKind::DoubleBitInput,
    PointKind::BinaryOutput,
    PointKind::Counter,
    PointKind::FrozenCounter,
    PointKind::AnalogInput,
    PointKind::AnalogOutput,
];

/// The address prefix of a point type.
pub fn prefix(kind: PointKind) -> &'static str {
    match kind {
        PointKind::BinaryInput => "BI",
        PointKind::DoubleBitInput => "DBI",
        PointKind::BinaryOutput => "BO",
        PointKind::Counter => "CNT",
        PointKind::FrozenCounter => "FCNT",
        PointKind::AnalogInput => "AI",
        PointKind::AnalogOutput => "AO",
    }
}

pub fn title(kind: PointKind) -> &'static str {
    match kind {
        PointKind::BinaryInput => "Binary inputs",
        PointKind::DoubleBitInput => "Double-bit inputs",
        PointKind::BinaryOutput => "Binary output status",
        PointKind::Counter => "Counters",
        PointKind::FrozenCounter => "Frozen counters",
        PointKind::AnalogInput => "Analog inputs",
        PointKind::AnalogOutput => "Analog output status",
    }
}

fn is_binary(kind: PointKind) -> bool {
    matches!(kind, PointKind::BinaryInput | PointKind::DoubleBitInput | PointKind::BinaryOutput)
}

fn is_counter(kind: PointKind) -> bool {
    matches!(kind, PointKind::Counter | PointKind::FrozenCounter)
}

fn is_analog(kind: PointKind) -> bool {
    matches!(kind, PointKind::AnalogInput | PointKind::AnalogOutput)
}

/// The flag mask of a flag attribute name (opentag spelling, upper case), if the point type has it.
fn flag_mask(name: &str, kind: PointKind) -> Option<u8> {
    Some(match name {
        "ONLINE" => flags::ONLINE,
        "RESTART" => flags::RESTART,
        "COMM_LOST" => flags::COMM_LOST,
        "REMOTE_FORCED" => flags::REMOTE_FORCED,
        "LOCAL_FORCED" => flags::LOCAL_FORCED,
        "CHATTER" if is_binary(kind) => flags::CHATTER_OVERRANGE_ROLLOVER,
        "OVER_RANGE" if is_analog(kind) => flags::CHATTER_OVERRANGE_ROLLOVER,
        "ROLLOVER" if is_counter(kind) => flags::CHATTER_OVERRANGE_ROLLOVER,
        "REFERENCE_ERR" if is_analog(kind) => flags::REFERENCE_DISCONTINUITY,
        "DISCONTINUITY" if is_counter(kind) => flags::REFERENCE_DISCONTINUITY,
        _ => return None,
    })
}

fn dtype_fits(attribute: Attribute, kind: PointKind, dtype: DType) -> bool {
    use DType::*;
    let integer = matches!(dtype, Int8 | Uint8 | Int16 | Uint16 | Int32 | Uint32 | Int64 | Uint64);
    let number = integer || matches!(dtype, Float32 | Float64);
    match attribute {
        Attribute::Value if is_binary(kind) => dtype == Bool || integer,
        Attribute::Value => number,
        Attribute::Flags => integer,
        Attribute::Flag(_) => dtype == Bool,
        // a date (D-470), epoch milliseconds, or ISO 8601 text
        Attribute::Time => matches!(dtype, Date | String | Int64 | Uint64 | Float64),
    }
}

fn fail<T>(reason: Reason, address: &str, why: impl fmt::Display) -> Result<T, AddressError> {
    Err(AddressError { reason, message: format!("DNP3 address {address:?}: {why}") })
}

fn index(address: &str, text: &str) -> Result<u16, AddressError> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return fail(Reason::Syntax, address, "the point index is a number from 0 to 65535");
    }
    match text.parse::<u16>() {
        Ok(i) => Ok(i),
        Err(_) => fail(Reason::Index, address, "the point index is a number from 0 to 65535"),
    }
}

const FORMS: &str = "use <type>:<index> with type BI, DBI, BO, CNT, FCNT, AI or AO (for example AI:12), \
or KEPServerEX OBJ.VAR.IDX.SUB (for example 30.0.12.Value)";

fn native(address: &str, text: &str) -> Result<PointAddress, AddressError> {
    let Some((kind_text, rest)) = text.split_once(':') else { return fail(Reason::Syntax, address, FORMS) };
    let Some(kind) = KINDS.into_iter().find(|k| prefix(*k).eq_ignore_ascii_case(kind_text)) else {
        return fail(Reason::PointType, address, FORMS);
    };
    let (number, attribute) = match rest.split_once('.') {
        None => (rest, Attribute::Value),
        Some((number, name)) => {
            let name = name.to_ascii_uppercase();
            let attribute = match name.as_str() {
                "FLAGS" => Attribute::Flags,
                "TIME" => Attribute::Time,
                other => match flag_mask(other, kind) {
                    Some(mask) => Attribute::Flag(mask),
                    None => {
                        return fail(Reason::Attribute, address, format!("{} points have no .{name}", prefix(kind)))
                    }
                },
            };
            (number, attribute)
        }
    };
    Ok(PointAddress { kind, index: index(address, number)?, attribute })
}

/// KEPServerEX `OBJ.VAR.IDX.SUB`.
fn kepware(address: &str, parts: &[&str]) -> Result<PointAddress, AddressError> {
    let [object, variation, idx, sub] = parts else { return fail(Reason::Syntax, address, FORMS) };
    let (Ok(object), Ok(variation)) = (object.parse::<u16>(), variation.parse::<u16>()) else {
        return fail(Reason::Syntax, address, FORMS);
    };
    let (kind, variations): (PointKind, &[u16]) = match object {
        1 => (PointKind::BinaryInput, &[0, 1, 2]),
        3 => (PointKind::DoubleBitInput, &[0, 1, 2]),
        10 => (PointKind::BinaryOutput, &[0, 1, 2]),
        20 => (PointKind::Counter, &[0, 1, 2, 5, 6]),
        21 => (PointKind::FrozenCounter, &[0, 1, 2, 5, 6, 9, 10]),
        30 => (PointKind::AnalogInput, &[0, 1, 2, 3, 4, 5, 6]),
        40 => (PointKind::AnalogOutput, &[0, 1, 2, 3, 4]),
        41 => return fail(Reason::Write, address, "analog output commands write to the device; opentag is read-only"),
        _ => {
            return fail(
                Reason::Unsupported,
                address,
                format!("object group {object} is not read (groups 1, 3, 10, 20, 21, 30 and 40 are)"),
            )
        }
    };
    if !variations.contains(&variation) {
        return fail(Reason::Unsupported, address, format!("object group {object} has no variation {variation}"));
    }
    let sub_upper: String = sub.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_uppercase();
    let attribute = match sub_upper.as_str() {
        // variation 2 of a binary object is "with flags": KEPServerEX shows it as a byte of flags and state
        "VALUE" | "EXPLICIT" => Attribute::Value,
        "FLAGS" => Attribute::Flags,
        "TIMESTAMP" => Attribute::Time,
        "DO" | "SO" | "OPERATE" => {
            return fail(Reason::Write, address, format!(".{sub} operates the output; opentag is read-only"))
        }
        other => {
            let name = match other {
                "LOST" => "COMM_LOST",
                "REMOTEFORCE" => "REMOTE_FORCED",
                "LOCALFORCE" => "LOCAL_FORCED",
                "OVERRANGE" => "OVER_RANGE",
                "REFERENCECHECK" => "REFERENCE_ERR",
                n => n,
            };
            match flag_mask(name, kind) {
                Some(mask) => Attribute::Flag(mask),
                None => return fail(Reason::Attribute, address, format!("object group {object} has no .{sub}")),
            }
        }
    };
    Ok(PointAddress { kind, index: index(address, idx)?, attribute })
}

/// Parse an address without judging the data type.
pub fn parse_point(address: &str) -> Result<PointAddress, AddressError> {
    let text = address.trim();
    if text.starts_with(|c: char| c.is_ascii_digit()) {
        let parts: Vec<&str> = text.split('.').collect();
        kepware(address, &parts)
    } else {
        native(address, text)
    }
}

/// Parse an address for a tag of type `dtype`.
pub fn parse_address(address: &str, dtype: DType) -> Result<PointAddress, AddressError> {
    let mut point = parse_point(address)?;
    // KEPServerEX `1.2.n.Value` with a byte type is the flags-and-state octet of the point
    let parts: Vec<&str> = address.trim().split('.').collect();
    if matches!(parts.as_slice(), ["1" | "3" | "10", "2", _, sub] if sub.eq_ignore_ascii_case("value") || sub.eq_ignore_ascii_case("explicit"))
        && !matches!(dtype, DType::Bool)
    {
        point.attribute = Attribute::Flags;
    }
    // the dtypes of D-470 that no DNP3 object reads as
    if matches!(dtype, DType::Bcd16 | DType::Bcd32) {
        return fail(Reason::DType, address, "DNP3 values are binary, not BCD: use an integer or float type");
    }
    if dtype == DType::Date && point.attribute != Attribute::Time {
        return fail(
            Reason::DType,
            address,
            "data type date reads the time of a point: add .TIME to the address (for example 30.0.5.TIME)",
        );
    }
    if !dtype_fits(point.attribute, point.kind, dtype) {
        let want = match point.attribute {
            Attribute::Value if is_binary(point.kind) => "bool or an integer type",
            Attribute::Value => "an integer or float type",
            Attribute::Flags => "an integer type",
            Attribute::Flag(_) => "bool",
            Attribute::Time => "date, string, int64, uint64 or float64",
        };
        let got = format!("{dtype:?}").to_ascii_lowercase();
        return fail(Reason::DType, address, format!("data type {got} does not fit: use {want}"));
    }
    Ok(point)
}
