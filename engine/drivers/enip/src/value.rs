//! What a tag reads from the bytes a reply holds. CIP data is little-endian. Pure.

use opentag_core::config::DType;
use opentag_core::decode::{combine_bytes, element, until_nul, utf8_or_latin1, DecodeError};
use opentag_core::dtypes::NonNormal;
use opentag_core::value::Value;

use crate::address::StringKind;

/// Why a dtype has no reading here, found when the tags are planned. `None` when it reads.
pub fn no_cip_form(dtype: DType) -> Option<&'static str> {
    match dtype {
        DType::Bcd16 | DType::Bcd32 => Some(
            "CIP data is binary, not BCD: read the value as uint16 or uint32 (bcd16 and bcd32 are for PLCs that store BCD)",
        ),
        DType::Date => Some(
            "an EtherNet/IP attribute has no date type of its own: read the number it holds as uint32 or uint64",
        ),
        _ => None,
    }
}

fn take(data: &[u8], at: usize, len: usize) -> Result<&[u8], String> {
    at.checked_add(len)
        .and_then(|end| data.get(at..end))
        .ok_or_else(|| format!("the device sent {} bytes, the tag needs {len} bytes at {at}", data.len()))
}

/// The value of one tag: `at` is the byte, `bit` a bit of it (bool only), `kind` the form of a string.
pub fn decode(
    data: &[u8],
    dtype: DType,
    at: usize,
    bit: Option<u8>,
    kind: Option<StringKind>,
) -> Result<Value, DecodeError> {
    let Some(width) = dtype.bytes() else {
        return Ok(Value::Str(text(data, at, kind.unwrap_or(StringKind::Short))?));
    };
    let raw = combine_bytes(take(data, at, width)?, true);
    match (dtype, bit) {
        (DType::Bool, Some(n)) => Ok(Value::Bool((raw >> n) & 1 == 1)),
        (DType::Bool, None) => Ok(Value::Bool(raw != 0)),
        _ => match element(raw, 8 * width as u32, dtype, NonNormal::Unmodified)? {
            Value::Float(f) if !f.is_finite() => {
                Err("the device sent a floating point value that is not a number or is infinite".into())
            }
            value => Ok(value),
        },
    }
}

fn text(data: &[u8], at: usize, kind: StringKind) -> Result<String, String> {
    let (header, len) = match kind {
        StringKind::Short => (1, combine_bytes(take(data, at, 1)?, true)),
        StringKind::String => (2, combine_bytes(take(data, at, 2)?, true)),
        StringKind::Ascii => {
            let rest = data
                .get(at..)
                .ok_or_else(|| format!("the device sent {} bytes, the tag starts at {at}", data.len()))?;
            return Ok(utf8_or_latin1(until_nul(rest)).trim_end().to_string());
        }
    };
    Ok(utf8_or_latin1(take(data, at + header, len as usize)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentag_core::value::Quality;

    #[test]
    fn integers_are_little_endian() {
        assert_eq!(decode(&[0x34, 0x12], DType::Uint16, 0, None, None), Ok(Value::Int(0x1234)));
        assert_eq!(decode(&[0xFF, 0xFF], DType::Int16, 0, None, None), Ok(Value::Int(-1)));
        assert_eq!(decode(&[0, 0, 0, 0, 1, 0, 0, 0], DType::Uint32, 4, None, None), Ok(Value::Int(1)));
        assert_eq!(decode(&[0xFF; 8], DType::Uint64, 0, None, None), Ok(Value::UInt(u64::MAX)));
        assert_eq!(decode(&[0x80], DType::Int8, 0, None, None), Ok(Value::Int(-128)));
    }

    #[test]
    fn floats_and_their_refusals() {
        assert_eq!(decode(&1.5f32.to_le_bytes(), DType::Float32, 0, None, None), Ok(Value::Float(1.5)));
        assert_eq!(decode(&(-0.25f64).to_le_bytes(), DType::Float64, 0, None, None), Ok(Value::Float(-0.25)));
        assert!(decode(&f32::NAN.to_le_bytes(), DType::Float32, 0, None, None).is_err());
        assert!(decode(&f64::INFINITY.to_le_bytes(), DType::Float64, 0, None, None).is_err());
    }

    #[test]
    fn bits_and_bytes_as_bool() {
        assert_eq!(decode(&[0b0000_1000], DType::Bool, 0, Some(3), None), Ok(Value::Bool(true)));
        assert_eq!(decode(&[0b0000_1000], DType::Bool, 0, Some(2), None), Ok(Value::Bool(false)));
        assert_eq!(decode(&[0, 2], DType::Bool, 1, None, None), Ok(Value::Bool(true)));
    }

    #[test]
    fn too_short_data_is_a_decode_error_not_a_panic() {
        let e = decode(&[1, 2], DType::Uint32, 0, None, None).unwrap_err();
        assert_eq!(e.quality, Quality::BadDecode);
        assert!(decode(&[], DType::Uint8, 0, None, None).is_err());
        assert!(decode(&[1], DType::Uint8, usize::MAX, None, None).is_err());
    }

    #[test]
    fn strings_in_three_forms() {
        let short = [5, b'h', b'e', b'l', b'l', b'o'];
        assert_eq!(decode(&short, DType::String, 0, None, None), Ok(Value::Str("hello".into())));
        let long = [2, 0, b'o', b'k'];
        assert_eq!(decode(&long, DType::String, 0, None, Some(StringKind::String)), Ok(Value::Str("ok".into())));
        let ascii = *b"abc\0\0def";
        assert_eq!(decode(&ascii, DType::String, 0, None, Some(StringKind::Ascii)), Ok(Value::Str("abc".into())));
        assert!(decode(&[9, b'a'], DType::String, 0, None, None).is_err(), "a length past the data");
    }
}
