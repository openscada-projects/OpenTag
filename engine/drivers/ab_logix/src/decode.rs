//! Values read from the controller turned into the configured dtype: `.n` bits are taken from the integer, and a missing
//! or unusable value is a [`DecodeError`] of that one tag.
//!
//! The 16, 32 and 64-bit integer dtypes wrap to their width. The dtypes of D-470 do not, they are checked: `int8` /
//! `uint8` take a value that fits 8 bits (a SINT reads as `uint8` and a USINT as `int8` by their bits), `bcd16` /
//! `bcd32` read the 16 or 32 bits of an integer as packed BCD, and `date` reads a LINT as microseconds since 1970-01-01
//! UTC (the controller's wall clock and LDT format).
//!
//! An array tag (D-472) is decoded element by element with the same rules and shaped into a list, or a list of rows
//! for two dimensions; one element that cannot be decoded fails the tag.

use indexmap::IndexMap;

use opentag_core::config::arrays::element_count;
use opentag_core::config::DType;
use opentag_core::decode::{element, shape, DecodeError};
use opentag_core::dtypes::{date_value, from_unix_millis, NonNormal};
use opentag_core::pyfmt::py_float_repr;
use opentag_core::value::Value;

use crate::plan::{LogixBlock, LogixItem};

/// An integer or a bool as a 128-bit number, which holds every value of the controller's integer types.
fn as_int(v: &Value) -> Option<i128> {
    match v {
        Value::Bool(b) => Some(i128::from(*b)),
        Value::Int(i) => Some(i128::from(*i)),
        Value::UInt(u) => Some(i128::from(*u)),
        _ => None,
    }
}

/// Convert a raw value to the configured dtype.
pub fn coerce_value(raw: &Value, dtype: DType) -> Result<Value, String> {
    let expected = |what: &str| Err(format!("expected {what}, got {}", raw.type_name()));
    let Some(n) = as_int(raw) else {
        return match (raw, dtype) {
            (Value::Str(_), DType::String) | (Value::Float(_), DType::Float32 | DType::Float64) => Ok(raw.clone()),
            (_, DType::String) => expected("a string"),
            (Value::Float(f), DType::Bool) => Ok(Value::Bool(*f != 0.0)), // a NaN is on
            (Value::Float(f), _) => Err(format!("float value {} for integer dtype {dtype}", py_float_repr(*f))),
            _ => expected("a number"),
        };
    };
    match dtype {
        DType::String => expected("a string"),
        DType::Bool => Ok(Value::Bool(n != 0)),
        DType::Float32 | DType::Float64 => Ok(Value::Float(n as f64)),
        DType::Date => i64::try_from(n)
            .ok()
            .and_then(|us| from_unix_millis(us.div_euclid(1000)))
            .map(date_value)
            .ok_or_else(|| format!("{n} is not a time in microseconds since 1970-01-01 UTC")),
        _ => {
            let bits = dtype.bits().expect("an integer dtype");
            // whichever way the controller signs it
            let fits = (-(1i128 << (bits - 1))..1i128 << bits).contains(&n);
            if !fits && matches!(dtype, DType::Int8 | DType::Uint8 | DType::Bcd16 | DType::Bcd32) {
                return Err(format!("{n} does not fit {bits} bits (dtype {dtype})"));
            }
            element((n & ((1i128 << bits) - 1)) as u64, bits, dtype, NonNormal::Unmodified)
        }
    }
}

/// The value of an array tag from what its name read: the first `rows * cols` elements, each to the dtype.
fn array_value(raw: &Value, dims: &[u32], dtype: DType) -> Result<Value, String> {
    let n = usize::try_from(element_count(dims)).unwrap_or(usize::MAX);
    let read = match raw {
        Value::List(l) => l.as_slice(),
        one => std::slice::from_ref(one),
    };
    if read.len() < n {
        return Err(format!("{} element(s) in reply for an array of {n}", read.len()));
    }
    let element = |(i, e)| coerce_value(e, dtype).map_err(|why| format!("element {i}: {why}"));
    Ok(shape(read[..n].iter().enumerate().map(element).collect::<Result<_, _>>()?, dims))
}

/// The value of one tag from what its name read. `elements` is how many the name was asked for.
fn decode_item(item: &LogixItem, elements: usize, raw: &Value) -> Result<Value, String> {
    if let Some(dims) = &item.dims {
        return array_value(raw, dims, item.dtype);
    }
    // a name an array tag reads too is asked for several elements and comes back as a list: a single value is the
    // first of them. A list for a name asked for one element is not a number (conformance: int-from-list)
    let raw = match raw {
        Value::List(l) if elements > 1 => l.first().ok_or("an empty array in reply")?,
        other => other,
    };
    match item.bit {
        // a bit above the value's width is its sign bit
        Some(bit) => match as_int(raw) {
            Some(i) => coerce_value(&Value::Bool((i >> bit.min(126)) & 1 == 1), item.dtype),
            None => Err(format!("expected an integer for a bit, got {}", raw.type_name())),
        },
        None => coerce_value(raw, item.dtype),
    }
}

/// Decode what the names of the block read: `values[i]` is the value of name `i`, `None` when the controller gave none
/// (or `values` is `None`). Output is keyed by tag name in name order.
pub fn decode_block(
    block: &LogixBlock,
    values: Option<&[Option<Value>]>,
) -> IndexMap<String, Result<Value, DecodeError>> {
    let values = values.unwrap_or(&[]);
    let decode = |item: &LogixItem| {
        let read = &block.reads[item.index];
        let value = match values.get(item.index) {
            Some(Some(raw)) => {
                decode_item(item, read.elements, raw).map_err(|why| DecodeError::from(why).at(&item.tag))
            }
            _ => Err("no value in reply".into()),
        };
        (item.tag.clone(), value.map_err(|e| e.at(&read.name)))
    };
    block.items.iter().map(decode).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (tag, dtype, bit, shape) of an item on the one name `Arr`.
    type Item<'a> = (&'a str, DType, Option<u32>, Option<&'a [u32]>);

    fn block(items: &[Item]) -> LogixBlock {
        LogixBlock {
            tags: items.iter().map(|i| i.0.to_string()).collect(),
            reads: vec![crate::plan::LogixRead { name: "Arr".into(), data_size: 0, elements: 6, path_size: 0 }],
            items: items
                .iter()
                .map(|(tag, dtype, bit, dims)| crate::plan::LogixItem {
                    tag: (*tag).to_string(),
                    index: 0,
                    dtype: *dtype,
                    bit: *bit,
                    dims: dims.map(<[u32]>::to_vec),
                })
                .collect(),
            micro800: false,
            connection_size: 500,
        }
    }

    #[test]
    fn an_array_tag_is_a_list_of_its_shape_and_a_single_value_is_the_first_element() {
        let ints = |v: &[i64]| Value::List(v.iter().map(|i| Value::Int(*i)).collect());
        let b = block(&[
            ("ALL", DType::Int16, None, Some(&[6])),
            ("FIRST3", DType::Uint16, None, Some(&[3])),
            ("GRID", DType::Int32, None, Some(&[2, 3])),
            ("BCD", DType::Bcd16, None, Some(&[2])),
            ("ONE", DType::Int16, None, None),
            ("BIT", DType::Bool, Some(1), None),
            ("TOO_MANY", DType::Int16, None, Some(&[7])),
            ("NOT_BCD", DType::Bcd16, None, Some(&[4])),
        ]);
        let read = [Some(ints(&[0x11, 0x22, -1, 0xABC, 5, 6]))];
        let out = decode_block(&b, Some(&read));
        assert_eq!(out["ALL"], Ok(ints(&[0x11, 0x22, -1, 0xABC, 5, 6])));
        assert_eq!(out["FIRST3"], Ok(ints(&[0x11, 0x22, 65535])));
        assert_eq!(out["GRID"], Ok(Value::List(vec![ints(&[0x11, 0x22, -1]), ints(&[0xABC, 5, 6])])));
        assert_eq!(out["BCD"], Ok(ints(&[11, 22])));
        assert_eq!(out["ONE"], Ok(Value::Int(0x11)));
        assert_eq!(out["BIT"], Ok(Value::Bool(false)), "bit 1 of the first element, 0x11");
        assert!(out["TOO_MANY"].as_ref().unwrap_err().reason.contains("6 element(s) in reply for an array of 7"));
        assert!(out["NOT_BCD"].as_ref().unwrap_err().reason.contains("element 2: "), "{:?}", out["NOT_BCD"]);
        // a list for a name that was asked for one element is no number: only a shared read is taken apart
        let mut alone = block(&[("ONE", DType::Int16, None, None)]);
        alone.reads[0].elements = 1;
        let why = decode_block(&alone, Some(&read))["ONE"].clone().unwrap_err();
        assert!(why.reason.contains("expected a number, got list"), "{why:?}");
        // an array of one element is a list of one, whatever the controller sent
        let single = block(&[("ONE_LONG", DType::Int16, None, Some(&[1]))]);
        assert_eq!(decode_block(&single, Some(&[Some(Value::Int(7))]))["ONE_LONG"], Ok(ints(&[7])));
    }

    #[test]
    fn integers_wrap_to_the_dtype() {
        assert_eq!(coerce_value(&Value::Int(65535), DType::Int16), Ok(Value::Int(-1)));
        assert_eq!(coerce_value(&Value::Int(-1), DType::Uint64), Ok(Value::UInt(u64::MAX)));
        assert_eq!(coerce_value(&Value::UInt(u64::MAX), DType::Int64), Ok(Value::Int(-1)));
        assert_eq!(coerce_value(&Value::Bool(true), DType::Float32), Ok(Value::Float(1.0)));
        assert!(coerce_value(&Value::Float(1.5), DType::Int16).unwrap_err().contains("float value 1.5"));
    }

    #[test]
    fn eight_bit_dtypes_take_what_fits_eight_bits_and_never_wrap_a_wider_value() {
        let c = |n: i64, d: DType| coerce_value(&Value::Int(n), d);
        assert_eq!(c(-128, DType::Int8), Ok(Value::Int(-128)));
        assert_eq!(c(127, DType::Int8), Ok(Value::Int(127)));
        assert_eq!(c(255, DType::Uint8), Ok(Value::Int(255)));
        // the same 8 bits with the other sign: a SINT -1 as uint8, a USINT 200 as int8
        assert_eq!(c(-1, DType::Uint8), Ok(Value::Int(255)));
        assert_eq!(c(200, DType::Int8), Ok(Value::Int(-56)));
        for (n, d) in [(256, DType::Uint8), (300, DType::Int8), (-129, DType::Int8), (-129, DType::Uint8)] {
            assert!(c(n, d).unwrap_err().contains("does not fit 8 bits"), "{n} {}", d.as_str());
        }
        assert!(coerce_value(&Value::Float(1.0), DType::Int8).unwrap_err().contains("float value 1.0"));
        assert!(coerce_value(&Value::Str("x".into()), DType::Uint8).unwrap_err().contains("expected a number"));
    }

    #[test]
    fn bcd_reads_the_bits_of_an_int_or_dint() {
        let c = |n: i64, d: DType| coerce_value(&Value::Int(n), d);
        assert_eq!(c(0x1234, DType::Bcd16), Ok(Value::Int(1234)));
        assert_eq!(c(0, DType::Bcd16), Ok(Value::Int(0)));
        // an INT holding 0x9999 is negative in the controller
        assert_eq!(c(i64::from(0x9999u16 as i16), DType::Bcd16), Ok(Value::Int(9999)));
        assert_eq!(c(0x1234_5678, DType::Bcd32), Ok(Value::Int(12_345_678)));
        assert_eq!(c(i64::from(0x9999_9999u32 as i32), DType::Bcd32), Ok(Value::Int(99_999_999)));
        assert!(c(0x12A4, DType::Bcd16).unwrap_err().contains("0x12A4 is not BCD"));
        assert!(c(0x1234_567F, DType::Bcd32).unwrap_err().contains("is not BCD"));
        assert!(c(0x1_0000, DType::Bcd16).unwrap_err().contains("does not fit 16 bits"));
        assert!(c(1 << 32, DType::Bcd32).unwrap_err().contains("does not fit 32 bits"));
    }

    #[test]
    fn a_date_is_a_lint_of_microseconds_since_1970_utc() {
        let c = |n: i64| coerce_value(&Value::Int(n), DType::Date);
        assert_eq!(c(0), Ok(Value::Str("1970-01-01T00:00:00.000Z".into())));
        assert_eq!(c(1_794_824_100_123_456), Ok(Value::Str("2026-11-16T10:15:00.123Z".into())));
        assert_eq!(c(-1), Ok(Value::Str("1969-12-31T23:59:59.999Z".into())));
        assert!(c(i64::MAX).unwrap_err().contains("is not a time"));
        assert!(coerce_value(&Value::UInt(u64::MAX), DType::Date).unwrap_err().contains("is not a time"));
        assert!(coerce_value(&Value::Float(1.5), DType::Date).unwrap_err().contains("float value"));
    }
}
