//! Decoding of a block's value: what the PCCC read returns (one value for one element, a list for several), in the shape
//! the EtherNet/IP libraries give, so the EtherNet/IP and DF1 drivers share this code.

use indexmap::IndexMap;

use opentag_core::decode::{shape, DecodeError};
use opentag_core::value::Value;
use opentag_driver_ab_logix::decode::coerce_value;

use crate::plan::{PcccBlock, PcccItem};

fn as_int(v: &Value) -> Result<i64, String> {
    match v {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Int(i) => Ok(*i),
        Value::UInt(u) => Ok(*u as i64),
        other => Err(format!("expected an integer word, got {}", other.type_name())),
    }
}

fn decode_item(block: &PcccBlock, item: &PcccItem, raw: &Option<Value>) -> Result<Value, String> {
    let Some(raw) = raw else { return Err("no value".into()) };
    if block.file_type == "ST" || block.file_type == "F" {
        return coerce_value(raw, item.dtype);
    }
    let word = as_int(raw)?;
    if item.field.is_some_and(|f| f != "ACC" && f != "PRE") {
        return coerce_value(&Value::Bool(word != 0), item.dtype);
    }
    match item.bit {
        Some(bit) => coerce_value(&Value::Bool((word >> bit) & 1 != 0), item.dtype),
        None => coerce_value(&Value::Int(word), item.dtype),
    }
}

/// An array tag: every element decoded as a single value of the tag's dtype; an element that does not decode, or a
/// reply that holds fewer elements than the shape, fails the whole tag (an array has one quality). Two dimensions
/// are the consecutive elements row by row.
fn decode_array(block: &PcccBlock, item: &PcccItem, dims: &[u32], seq: &[Option<Value>]) -> Result<Value, String> {
    let total = dims.iter().map(|d| *d as usize).product::<usize>();
    let Some(raw) = seq.get(item.offset..item.offset + total) else {
        return Err(format!(
            "the shape {dims:?} is {total} elements and the reply has {}",
            seq.len().saturating_sub(item.offset)
        ));
    };
    let element = |(i, r)| decode_item(block, item, r).map_err(|e| format!("element {i}: {e}"));
    Ok(shape(raw.iter().enumerate().map(element).collect::<Result<_, _>>()?, dims))
}

/// `values` is what the read returned as a sequence (a scalar is a one-element slice, a
/// missing element is `None`); `None` = no value at all. Every tag gets its value or a
/// [`DecodeError`]; one bad tag never hides the others.
pub fn decode_block(
    block: &PcccBlock,
    values: Option<&[Option<Value>]>,
) -> IndexMap<String, Result<Value, DecodeError>> {
    let decode = |item: &PcccItem| -> Result<Value, DecodeError> {
        let seq = values.ok_or("no value in reply")?;
        let value = match (&item.array, seq.get(item.offset)) {
            (Some(dims), _) => decode_array(block, item, dims, seq),
            (None, Some(raw)) => decode_item(block, item, raw),
            (None, None) => {
                let missing = block.start as usize + item.offset;
                return Err(format!("reply has {} elements, element {missing} missing", seq.len()).into());
            }
        };
        value.map_err(|why| DecodeError::from(why).at(&item.tag))
    };
    block.items.iter().map(|item| (item.tag.clone(), decode(item).map_err(|e| e.at(&block.address)))).collect()
}

#[cfg(test)]
mod tests {
    use opentag_core::config::{DType, Tag};
    use serde_json::Map;

    use super::*;
    use crate::plan::{plan_pccc, PcccParams};
    use crate::values::{as_sequence, pccc_values};

    /// Plan the tags, answer the one block with `data` and decode it.
    fn read(tags: &[Tag], data: &[u8]) -> IndexMap<String, Result<Value, DecodeError>> {
        let plan = plan_pccc(&PcccParams::from_map(&Map::new(), "ab_pccc").unwrap(), tags);
        assert!(plan.invalid.is_empty(), "{:?}", plan.invalid);
        assert_eq!(plan.blocks.len(), 1);
        let block = plan.blocks[0].as_any().downcast_ref::<PcccBlock>().unwrap();
        decode_block(block, as_sequence(&pccc_values(block, data)).as_deref())
    }

    #[test]
    fn an_integer_word_reads_as_bcd16_and_a_long_as_bcd32() {
        // N7:0 = 0x1234, N7:1 = 0x9999 (negative as a signed word), N7:2 = 0x12F4 (not BCD)
        let got = read(
            &[
                Tag::new("A", "N7:0", DType::Bcd16),
                Tag::new("B", "N7:1", DType::Bcd16),
                Tag::new("C", "N7:2", DType::Bcd16),
                Tag::new("PLAIN", "N7:0", DType::Uint16),
            ],
            &[0x34, 0x12, 0x99, 0x99, 0xF4, 0x12],
        );
        assert_eq!(got["A"], Ok(Value::Int(1234)));
        assert_eq!(got["B"], Ok(Value::Int(9999)));
        assert_eq!(got["PLAIN"], Ok(Value::Int(0x1234)));
        let e = got["C"].clone().unwrap_err().reason;
        assert!(e.contains("0x12F4 is not BCD"), "{e}");
        let got = read(&[Tag::new("L", "L9:0", DType::Bcd32)], &0x1234_5678i32.to_le_bytes());
        assert_eq!(got["L"], Ok(Value::Int(12_345_678)));
        let got = read(&[Tag::new("L", "L9:0", DType::Bcd32)], &0x9999_9999u32.to_le_bytes());
        assert_eq!(got["L"], Ok(Value::Int(99_999_999)));
    }

    #[test]
    fn the_other_dtypes_of_d470_have_no_pccc_form_and_the_planner_says_what_is_allowed() {
        let tags = [
            Tag::new("I8", "N7:0", DType::Int8),
            Tag::new("U8", "N7:0", DType::Uint8),
            Tag::new("WHEN", "N7:0", DType::Date),
            Tag::new("WIDE", "N7:0", DType::Bcd32),
            Tag::new("NARROW", "L9:0", DType::Bcd16),
            Tag::new("BIT", "B3:0/1", DType::Bcd16),
            Tag::new("FLOAT", "F8:0", DType::Bcd32),
        ];
        let plan = plan_pccc(&PcccParams::from_map(&Map::new(), "ab_pccc").unwrap(), &tags);
        assert!(plan.blocks.is_empty());
        assert_eq!(
            plan.invalid["I8"],
            "dtype int8 is not supported on a 16-bit word (N7:0); allowed: bool, float32, float64, int16, uint16, bcd16"
        );
        for name in ["U8", "WHEN", "WIDE", "NARROW", "BIT", "FLOAT"] {
            assert!(plan.invalid[name].contains("is not supported on"), "{name}: {}", plan.invalid[name]);
        }
    }
}
