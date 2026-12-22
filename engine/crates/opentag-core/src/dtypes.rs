//! What the dtypes added by D-470 mean, in one place for every driver and consumer: packed BCD, the `date` value, and
//! the range checks of the small integers.
//!
//! - **BCD** (`bcd16`, `bcd32`): each 4 bits are one decimal digit, most significant first. A nibble above 9 is not a
//!   number: [`bcd_decode`] returns an error and the driver reports `bad_decode`, never a value.
//! - **date**: a tag value of dtype `date` is `Value::Str` holding ISO 8601 in UTC with milliseconds and `Z`
//!   (`2026-11-16T10:15:00.000Z`), the format of the payload's own timestamps. [`date_value`] writes it and
//!   [`parse_date`] reads it back for the consumers that have a native time type (OPC UA `DateTime`, Sparkplug
//!   `DateTime`).

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};

use crate::config::DType;
use crate::value::{iso_utc, Value};

/// Decode `digits` packed BCD digits (4 for `bcd16`, 8 for `bcd32`) from the low bits of `raw`.
pub fn bcd_decode(raw: u64, digits: u32) -> Result<u64, String> {
    let mut out = 0u64;
    for i in (0..digits).rev() {
        let nibble = (raw >> (4 * i)) & 0xF;
        if nibble > 9 {
            return Err(format!(
                "0x{raw:0width$X} is not BCD (digit {nibble:X} at position {})",
                digits - i,
                width = digits as usize
            ));
        }
        out = out * 10 + nibble;
    }
    Ok(out)
}

/// The number of BCD digits of a BCD dtype.
pub fn bcd_digits(dtype: DType) -> Option<u32> {
    match dtype {
        DType::Bcd16 => Some(4),
        DType::Bcd32 => Some(8),
        _ => None,
    }
}

/// `n` as a value of the integer dtype `dtype` when it is inside the dtype's range, else why not. For the callers that
/// read a wider or differently typed number from the device and must not wrap it silently.
pub fn int_in_range(n: i128, dtype: DType) -> Result<Value, String> {
    let Some((lo, hi)) = dtype.int_range() else { return Err(format!("{} is not an integer dtype", dtype.as_str())) };
    if n < lo || n > hi {
        return Err(format!("{n} does not fit {}", dtype.as_str()));
    }
    Ok(if n > i128::from(i64::MAX) { Value::UInt(n as u64) } else { Value::Int(n as i64) })
}

/// The value of a `date` tag for the instant `ts`.
pub fn date_value(ts: DateTime<Utc>) -> Value {
    Value::Str(iso_utc(ts))
}

/// The instant a `date` tag's value names, `None` when the text is not one.
pub fn parse_date(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text).ok().map(|t| t.to_utc())
}

/// Milliseconds since 1970-01-01 UTC as an instant, `None` outside chrono's range.
pub fn from_unix_millis(ms: i64) -> Option<DateTime<Utc>> {
    Utc.timestamp_millis_opt(ms).single()
}

/// An OLE automation date (KEPServerEX Date on the wire: days since 1899-12-30 as a double, the fraction is the time
/// of day) as a calendar date and time. It has no zone: the caller says whose clock it is.
pub fn from_ole_date(days: f64) -> Result<NaiveDateTime, String> {
    // OLE's documented range: 0100-01-01 to 9999-12-31
    if !days.is_finite() || !(-657_434.0..2_958_466.0).contains(&days) {
        return Err(format!("{days} is not an OLE date (days since 1899-12-30, years 100 to 9999)"));
    }
    let base = NaiveDate::from_ymd_opt(1899, 12, 30).expect("a date").and_hms_opt(0, 0, 0).expect("midnight");
    // before the epoch the fraction still counts forward from the whole day (the OLE convention)
    let whole = days.trunc();
    let frac = (days - whole).abs();
    let ms = (frac * 86_400_000.0).round() as i64;
    base.checked_add_signed(Duration::days(whole as i64))
        .and_then(|d| d.checked_add_signed(Duration::milliseconds(ms)))
        .ok_or_else(|| format!("{days} is not an OLE date"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bcd_digits_decode_and_an_invalid_nibble_is_an_error() {
        assert_eq!(bcd_decode(0x0000, 4), Ok(0));
        assert_eq!(bcd_decode(0x1234, 4), Ok(1234));
        assert_eq!(bcd_decode(0x9999, 4), Ok(9999));
        assert_eq!(bcd_decode(0x9999_9999, 8), Ok(99_999_999));
        assert_eq!(bcd_decode(0x0012_3456, 8), Ok(123_456));
        // every position of a 4 digit value, and of the high half of an 8 digit one
        for bad in [0xA000u64, 0x0B00, 0x00C0, 0x000F] {
            let e = bcd_decode(bad, 4).unwrap_err();
            assert!(e.contains("is not BCD"), "{e}");
        }
        for shift in 0..8 {
            assert!(bcd_decode(0xAu64 << (4 * shift), 8).is_err(), "nibble {shift}");
        }
        assert_eq!(bcd_decode(0x00A0, 4).unwrap_err(), "0x00A0 is not BCD (digit A at position 3)");
        // only the asked digits are read
        assert_eq!(bcd_decode(0xF_1234, 4), Ok(1234));
    }

    #[test]
    fn integers_fit_their_dtype_or_are_refused() {
        assert_eq!(int_in_range(-128, DType::Int8), Ok(Value::Int(-128)));
        assert_eq!(int_in_range(255, DType::Uint8), Ok(Value::Int(255)));
        assert_eq!(int_in_range(128, DType::Int8).unwrap_err(), "128 does not fit int8");
        assert_eq!(int_in_range(-1, DType::Uint8).unwrap_err(), "-1 does not fit uint8");
        assert_eq!(int_in_range(10_000, DType::Bcd16).unwrap_err(), "10000 does not fit bcd16");
        assert_eq!(int_in_range(i128::from(u64::MAX), DType::Uint64), Ok(Value::UInt(u64::MAX)));
        assert!(int_in_range(1, DType::Float32).is_err());
    }

    #[test]
    fn a_date_value_is_iso_utc_text_and_reads_back() {
        let t = Utc.with_ymd_and_hms(2026, 11, 16, 10, 15, 0).unwrap();
        assert_eq!(date_value(t), Value::Str("2026-11-16T10:15:00.000Z".into()));
        assert_eq!(parse_date("2026-11-16T10:15:00.000Z"), Some(t));
        assert_eq!(parse_date("2026-11-16T15:45:00+05:30"), Some(t));
        assert_eq!(parse_date("yesterday"), None);
        assert_eq!(from_unix_millis(0).map(iso_utc).as_deref(), Some("1970-01-01T00:00:00.000Z"));
    }

    #[test]
    fn ole_dates_at_the_epoch_and_the_edges() {
        let text = |d: f64| from_ole_date(d).map(|t| t.format("%Y-%m-%dT%H:%M:%S%.3f").to_string());
        assert_eq!(text(0.0).as_deref(), Ok("1899-12-30T00:00:00.000"));
        assert_eq!(text(25_569.0).as_deref(), Ok("1970-01-01T00:00:00.000"));
        assert_eq!(text(25_569.5).as_deref(), Ok("1970-01-01T12:00:00.000"));
        assert_eq!(text(-1.25).as_deref(), Ok("1899-12-29T06:00:00.000"));
        assert_eq!(text(2_958_465.0).as_deref(), Ok("9999-12-31T00:00:00.000"));
        assert_eq!(text(-657_434.0).as_deref(), Ok("0100-01-01T00:00:00.000"));
        for bad in [f64::NAN, f64::INFINITY, 2_958_466.0, -657_435.0] {
            assert!(from_ole_date(bad).is_err(), "{bad}");
        }
    }
}
