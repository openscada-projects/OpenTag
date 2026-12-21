//! What the bytes of a variable are, and how that becomes a tag value of a dtype. Pure: vectors `ads/values`.
//!
//! The rules (D-383):
//! - the PLC's own data type says what the bytes are (BOOL, INT, UDINT, REAL, STRING ...); an address by index group
//!   and offset has only the tag's dtype to go by, so the bytes are read as that dtype, little endian;
//! - an integer reads as any integer or float dtype when it fits (`bad_decode` when it does not), a REAL or LREAL as a
//!   float dtype, or as an integer dtype when it has no fraction;
//! - `bool`: a BOOL as it is, an integer is true when it is not 0, a bit of an integer (`MAIN.w.3`) is that bit;
//! - `string`: the text up to the first zero byte (UTF-8, or Latin-1 when it is not valid UTF-8; a WSTRING is UTF-16);
//!   a number as its decimal digits;
//! - a REAL that is not a number (NaN, infinity) is `bad_decode`.

use opentag_core::value::{Quality, Value};

use crate::symbols::adst;

/// A decoded variable before it is made a tag value.
#[derive(Debug, Clone, PartialEq)]
pub enum Raw {
    Bool(bool),
    Int(i128),
    Float(f64),
    Text(String),
}

/// Why a value is not a tag value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    pub quality: Quality,
    pub reason: String,
}

fn rejected(reason: impl Into<String>) -> Rejected {
    Rejected { quality: Quality::BadDecode, reason: reason.into() }
}

/// The width in bytes of a dtype that is read from an index group and offset; strings have no fixed width.
pub fn dtype_width(dtype: &str) -> Option<usize> {
    match dtype {
        "bool" | "int8" | "uint8" => Some(1),
        "int16" | "uint16" => Some(2),
        "int32" | "uint32" | "float32" => Some(4),
        "int64" | "uint64" | "float64" => Some(8),
        _ => None,
    }
}

fn latin1_or_utf8(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|c| char::from(*c)).collect(),
    }
}

fn text_of(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    latin1_or_utf8(&bytes[..end])
}

fn wide_text_of(bytes: &[u8]) -> String {
    let units: Vec<u16> =
        bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|u| *u != 0).collect();
    String::from_utf16_lossy(&units)
}

/// The value of a variable whose ADS data type is known.
pub fn raw_of_base(base: u32, bytes: &[u8]) -> Result<Raw, Rejected> {
    let need = |n: usize| {
        if bytes.len() < n {
            Err(rejected(format!("the device sent {} bytes, the type needs {n}", bytes.len())))
        } else {
            Ok(())
        }
    };
    let int = |v: i128| Ok(Raw::Int(v));
    match base {
        adst::BIT => {
            need(1)?;
            Ok(Raw::Bool(bytes[0] != 0))
        }
        adst::INT8 => {
            need(1)?;
            int(i128::from(bytes[0] as i8))
        }
        adst::UINT8 => {
            need(1)?;
            int(i128::from(bytes[0]))
        }
        adst::INT16 => {
            need(2)?;
            int(i128::from(i16::from_le_bytes([bytes[0], bytes[1]])))
        }
        adst::UINT16 => {
            need(2)?;
            int(i128::from(u16::from_le_bytes([bytes[0], bytes[1]])))
        }
        adst::INT32 => {
            need(4)?;
            int(i128::from(i32::from_le_bytes(bytes[..4].try_into().expect("4 bytes"))))
        }
        adst::UINT32 => {
            need(4)?;
            int(i128::from(u32::from_le_bytes(bytes[..4].try_into().expect("4 bytes"))))
        }
        adst::INT64 => {
            need(8)?;
            int(i128::from(i64::from_le_bytes(bytes[..8].try_into().expect("8 bytes"))))
        }
        adst::UINT64 => {
            need(8)?;
            int(i128::from(u64::from_le_bytes(bytes[..8].try_into().expect("8 bytes"))))
        }
        adst::REAL32 => {
            need(4)?;
            finite(f64::from(f32::from_le_bytes(bytes[..4].try_into().expect("4 bytes"))))
        }
        adst::REAL64 => {
            need(8)?;
            finite(f64::from_le_bytes(bytes[..8].try_into().expect("8 bytes")))
        }
        adst::STRING => Ok(Raw::Text(text_of(bytes))),
        adst::WSTRING => Ok(Raw::Text(wide_text_of(bytes))),
        adst::REAL80 => Err(rejected("a REAL80 (80 bit) value is not supported")),
        other => Err(rejected(format!("the ADS data type {other} is not a plain value"))),
    }
}

fn finite(f: f64) -> Result<Raw, Rejected> {
    if f.is_finite() {
        Ok(Raw::Float(f))
    } else {
        Err(rejected("the value is not a finite number"))
    }
}

/// The bytes read from an index group and offset, as the tag's dtype.
pub fn raw_of_dtype(dtype: &str, bytes: &[u8]) -> Result<Raw, Rejected> {
    let base = match dtype {
        "bool" => adst::BIT,
        "int8" => adst::INT8,
        "uint8" => adst::UINT8,
        "int16" => adst::INT16,
        "uint16" => adst::UINT16,
        "int32" => adst::INT32,
        "uint32" => adst::UINT32,
        "int64" => adst::INT64,
        "uint64" => adst::UINT64,
        "float32" => adst::REAL32,
        "float64" => adst::REAL64,
        "string" => adst::STRING,
        other => return Err(rejected(format!("unknown dtype {other}"))),
    };
    raw_of_base(base, bytes)
}

fn fits(n: i128, lo: i128, hi: i128, dtype: &str) -> Result<Value, Rejected> {
    if (lo..=hi).contains(&n) {
        Ok(if n >= 0 { Value::from_u64(n as u64) } else { Value::Int(n as i64) })
    } else {
        Err(rejected(format!("{n} does not fit {dtype}")))
    }
}

/// Why a dtype has no ADS reading at all (D-470), found when the tags are planned.
pub fn no_ads_form(dtype: &str) -> Option<&'static str> {
    match dtype {
        "bcd16" | "bcd32" => Some(
            "TwinCAT variables are binary, not BCD: read the variable as uint16 or uint32 (bcd16 and bcd32 are for PLCs that store BCD)",
        ),
        _ => None,
    }
}

/// The IEC date types a `date` tag reads, and how many of their units are in one second. DT and DATE count seconds
/// since 1970-01-01, the 64-bit LDT and LDATE nanoseconds (TwinCAT 3). TIME and TOD are spans, not dates.
pub fn date_units(type_name: &str) -> Option<u64> {
    match type_name.trim().to_ascii_uppercase().as_str() {
        "DT" | "DATE_AND_TIME" | "DATE" => Some(1),
        "LDT" | "LDATE_AND_TIME" | "LDATE" => Some(1_000_000_000),
        _ => None,
    }
}

/// The bytes of a DT, DATE (4 bytes) or LDT, LDATE (8 bytes) variable as a `date` value. The PLC's count is in the
/// device's own clock (`device_timezone`, UTC when it is not set).
pub fn date_of(bytes: &[u8], zone: &opentag_core::device_time::DeviceZone) -> Result<Value, Rejected> {
    let (secs, nanos) = match bytes.len() {
        4 => (i64::from(u32::from_le_bytes(bytes.try_into().expect("4 bytes"))), 0),
        8 => {
            let n = u64::from_le_bytes(bytes.try_into().expect("8 bytes"));
            ((n / 1_000_000_000) as i64, (n % 1_000_000_000) as u32)
        }
        n => return Err(rejected(format!("a date is 4 or 8 bytes, the device sent {n}"))),
    };
    let local = chrono::DateTime::from_timestamp(secs, nanos)
        .ok_or_else(|| rejected("the date is outside the calendar"))?
        .naive_utc();
    Ok(opentag_core::dtypes::date_value(zone.local_to_utc(local).0))
}

/// The elements of an array variable of ADS data type `base`, each as the tag's `dtype`, in the shape the tag says:
/// a list, or a list of rows for two dimensions (the device stores the last index fastest). One element that does
/// not read fails the array.
pub fn array_of(bytes: &[u8], base: u32, dtype: &str, dims: &[u32]) -> Result<Value, Rejected> {
    let n: usize = dims.iter().map(|d| *d as usize).product();
    if n == 0 || bytes.is_empty() || bytes.len() % n != 0 {
        return Err(rejected(format!("{} bytes do not hold {n} elements", bytes.len())));
    }
    let flat = bytes
        .chunks_exact(bytes.len() / n)
        .enumerate()
        .map(|(i, chunk)| {
            raw_of_base(base, chunk)
                .and_then(|raw| decode(&raw, dtype, None))
                .map_err(|r| Rejected { quality: r.quality, reason: format!("element {i}: {}", r.reason) })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(match dims {
        [_, cols] => Value::List(flat.chunks((*cols).max(1) as usize).map(|row| Value::List(row.to_vec())).collect()),
        _ => Value::List(flat),
    })
}

/// `raw` as a value of `dtype`. `bit` picks one bit of an integer first.
pub fn decode(raw: &Raw, dtype: &str, bit: Option<u8>) -> Result<Value, Rejected> {
    let raw = match (bit, raw) {
        (None, r) => r.clone(),
        (Some(b), Raw::Int(n)) => {
            if b >= 64 {
                return Err(rejected("a bit number is 0 to 63"));
            }
            Raw::Int((n >> b) & 1)
        }
        (Some(_), Raw::Bool(_)) => return Err(rejected("a BOOL has no bits")),
        (Some(_), _) => return Err(rejected("a bit can be taken only from an integer")),
    };
    match dtype {
        "bool" => match raw {
            Raw::Bool(b) => Ok(Value::Bool(b)),
            Raw::Int(n) => Ok(Value::Bool(n != 0)),
            Raw::Float(_) | Raw::Text(_) => Err(rejected("only an integer or a BOOL reads as bool")),
        },
        "string" => Ok(Value::Str(match raw {
            Raw::Text(t) => t,
            Raw::Bool(b) => b.to_string(),
            Raw::Int(n) => n.to_string(),
            Raw::Float(f) => opentag_core::pyfmt::py_float_repr(f),
        })),
        "float32" | "float64" => match raw {
            Raw::Float(f) => Ok(Value::Float(f)),
            Raw::Int(n) => Ok(Value::Float(n as f64)),
            Raw::Bool(b) => Ok(Value::Float(f64::from(u8::from(b)))),
            Raw::Text(_) => Err(rejected("text does not read as a number")),
        },
        int_dtype => {
            let (lo, hi) = match int_dtype {
                "int8" => (i128::from(i8::MIN), i128::from(i8::MAX)),
                "uint8" => (0, i128::from(u8::MAX)),
                "int16" => (i128::from(i16::MIN), i128::from(i16::MAX)),
                "uint16" => (0, i128::from(u16::MAX)),
                "int32" => (i128::from(i32::MIN), i128::from(i32::MAX)),
                "uint32" => (0, i128::from(u32::MAX)),
                "int64" => (i128::from(i64::MIN), i128::from(i64::MAX)),
                "uint64" => (0, i128::from(u64::MAX)),
                other => return Err(rejected(format!("unknown dtype {other}"))),
            };
            match raw {
                Raw::Int(n) => fits(n, lo, hi, int_dtype),
                Raw::Bool(b) => fits(i128::from(b), lo, hi, int_dtype),
                Raw::Float(f) if f.fract() == 0.0 && f.abs() < 1e30 => fits(f as i128, lo, hi, int_dtype),
                Raw::Float(f) => Err(rejected(format!("{f} has a fraction and does not read as {int_dtype}"))),
                Raw::Text(_) => Err(rejected("text does not read as a number")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_array_is_its_elements_in_the_shape_of_the_tag() {
        let ints = |v: &[i64]| Value::List(v.iter().map(|i| Value::Int(*i)).collect());
        let words: Vec<u8> = [310i16, -295, 280, 7, 8, 9].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(array_of(&words, adst::INT16, "int16", &[6]), Ok(ints(&[310, -295, 280, 7, 8, 9])));
        assert_eq!(
            array_of(&words, adst::INT16, "int32", &[2, 3]),
            Ok(Value::List(vec![ints(&[310, -295, 280]), ints(&[7, 8, 9])])),
            "two rows of three, the last index fastest"
        );
        assert_eq!(
            array_of(&[1, 0, 1], adst::BIT, "bool", &[3]),
            Ok(Value::List(vec![Value::Bool(true), Value::Bool(false), Value::Bool(true)]))
        );
        assert_eq!(
            array_of(b"ab\0\0cd\0\0", adst::STRING, "string", &[2]),
            Ok(Value::List(vec![Value::Str("ab".into()), Value::Str("cd".into())]))
        );
        // one element that does not fit the dtype fails the array, and says which
        let why = array_of(&words, adst::INT16, "uint16", &[6]).unwrap_err();
        assert!(why.reason.starts_with("element 1: "), "{}", why.reason);
        assert!(array_of(&words, adst::INT16, "int16", &[5]).unwrap_err().reason.contains("do not hold 5 elements"));
        assert!(array_of(&[], adst::INT16, "int16", &[2]).is_err());
    }

    #[test]
    fn plc_types_decode() {
        assert_eq!(raw_of_base(adst::BIT, &[1]), Ok(Raw::Bool(true)));
        assert_eq!(raw_of_base(adst::INT16, &[0xFE, 0xFF]), Ok(Raw::Int(-2)));
        assert_eq!(raw_of_base(adst::UINT32, &[0xFF; 4]), Ok(Raw::Int(4_294_967_295)));
        assert_eq!(raw_of_base(adst::REAL32, &1.5f32.to_le_bytes()), Ok(Raw::Float(1.5)));
        assert_eq!(raw_of_base(adst::REAL64, &(-0.25f64).to_le_bytes()), Ok(Raw::Float(-0.25)));
        assert_eq!(raw_of_base(adst::STRING, b"Hello\0junk\0"), Ok(Raw::Text("Hello".into())));
        assert_eq!(raw_of_base(adst::STRING, b"caf\xe9\0"), Ok(Raw::Text("caf\u{e9}".into())), "Latin-1");
        assert_eq!(raw_of_base(adst::WSTRING, &[b'H', 0, b'i', 0, 0, 0, b'x', 0]), Ok(Raw::Text("Hi".into())));
        assert!(raw_of_base(adst::INT32, &[1, 2]).is_err());
        assert!(raw_of_base(adst::REAL32, &f32::NAN.to_le_bytes()).is_err());
        assert!(raw_of_base(adst::REAL80, &[0; 10]).is_err());
        assert!(raw_of_base(adst::BIGTYPE, &[0; 4]).is_err());
    }

    #[test]
    fn dtypes_fit_or_are_rejected() {
        let v = |raw: &Raw, dtype: &str| decode(raw, dtype, None);
        assert_eq!(v(&Raw::Int(300), "uint16"), Ok(Value::Int(300)));
        assert!(v(&Raw::Int(70_000), "uint16").is_err());
        assert!(v(&Raw::Int(-1), "uint32").is_err());
        assert_eq!(v(&Raw::Int(u64::MAX as i128), "uint64"), Ok(Value::UInt(u64::MAX)));
        assert_eq!(v(&Raw::Float(2.0), "int32"), Ok(Value::Int(2)));
        assert!(v(&Raw::Float(2.5), "int32").is_err());
        assert_eq!(v(&Raw::Int(7), "float32"), Ok(Value::Float(7.0)));
        assert_eq!(v(&Raw::Int(2), "bool"), Ok(Value::Bool(true)));
        assert_eq!(v(&Raw::Bool(false), "bool"), Ok(Value::Bool(false)));
        assert!(v(&Raw::Float(1.0), "bool").is_err());
        assert_eq!(v(&Raw::Int(-5), "string"), Ok(Value::Str("-5".into())));
        assert_eq!(v(&Raw::Text("a".into()), "string"), Ok(Value::Str("a".into())));
        assert!(v(&Raw::Text("5".into()), "int16").is_err());
    }

    #[test]
    fn the_dtypes_of_d470() {
        let v = |raw: &Raw, dtype: &str| decode(raw, dtype, None);
        assert_eq!(v(&Raw::Int(-128), "int8"), Ok(Value::Int(-128)));
        assert_eq!(v(&Raw::Int(255), "uint8"), Ok(Value::Int(255)));
        assert!(v(&Raw::Int(128), "int8").is_err() && v(&Raw::Int(256), "uint8").is_err());
        assert!(v(&Raw::Int(-1), "uint8").is_err());
        assert_eq!((dtype_width("int8"), dtype_width("uint8"), dtype_width("date")), (Some(1), Some(1), None));
        assert_eq!(raw_of_dtype("int8", &[0xFE]), Ok(Raw::Int(-2)));
        assert_eq!(raw_of_dtype("uint8", &[0xFE]), Ok(Raw::Int(254)));
        assert!(no_ads_form("bcd16").unwrap().contains("uint16") && no_ads_form("int8").is_none());
        assert_eq!(
            (date_units("DT"), date_units("date_and_time"), date_units("LDT")),
            (Some(1), Some(1), Some(1_000_000_000))
        );
        assert_eq!((date_units("TIME"), date_units("UDINT")), (None, None));
        let utc = opentag_core::device_time::DeviceZone::Utc;
        // 2026-11-16 10:15:00
        assert_eq!(date_of(&1_794_824_100u32.to_le_bytes(), &utc), Ok(Value::Str("2026-11-16T10:15:00.000Z".into())));
        assert_eq!(
            date_of(&(1_794_824_100u64 * 1_000_000_000 + 250_000_000).to_le_bytes(), &utc),
            Ok(Value::Str("2026-11-16T10:15:00.250Z".into()))
        );
        let berlin = opentag_core::device_time::DeviceZone::parse("Europe/Berlin").unwrap();
        assert_eq!(
            date_of(&1_794_824_100u32.to_le_bytes(), &berlin),
            Ok(Value::Str("2026-11-16T09:15:00.000Z".into())),
            "the PLC's clock is local time"
        );
        assert!(date_of(&[0; 2], &utc).is_err());
    }

    #[test]
    fn a_bit_of_an_integer() {
        assert_eq!(decode(&Raw::Int(0b1000), "bool", Some(3)), Ok(Value::Bool(true)));
        assert_eq!(decode(&Raw::Int(0b1000), "bool", Some(2)), Ok(Value::Bool(false)));
        assert_eq!(decode(&Raw::Int(0b1000), "uint16", Some(3)), Ok(Value::Int(1)));
        assert!(decode(&Raw::Float(1.0), "bool", Some(0)).is_err());
        assert!(decode(&Raw::Bool(true), "bool", Some(0)).is_err());
    }

    #[test]
    fn index_group_reads_follow_the_dtype() {
        assert_eq!(dtype_width("int64"), Some(8));
        assert_eq!(dtype_width("string"), None);
        assert_eq!(raw_of_dtype("uint16", &[0x34, 0x12]), Ok(Raw::Int(0x1234)));
        assert_eq!(raw_of_dtype("float32", &2.5f32.to_le_bytes()), Ok(Raw::Float(2.5)));
        assert_eq!(raw_of_dtype("bool", &[0]), Ok(Raw::Bool(false)));
        assert!(raw_of_dtype("complex", &[0]).is_err());
    }
}
