//! Decoding of a block's value (Python `decode_block`): the value is what the PCCC read
//! returns (a scalar for one element, a list for several), exactly the shape the EtherNet/IP
//! libraries give, so the EtherNet/IP and DF1 drivers share this code.

use indexmap::IndexMap;

use opentag_core::value::Value;
use opentag_driver_ab_logix::decode::coerce_value;

use crate::plan::{PcccBlock, PcccItem};

#[derive(Debug, Clone, PartialEq)]
pub struct DecodeError(pub String);

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Bool(_) => "bool",
        Value::Int(_) | Value::UInt(_) => "int",
        Value::Float(_) => "float",
        Value::Str(_) => "str",
        Value::List(_) => "list",
    }
}

fn as_int(v: &Value) -> Result<i64, String> {
    match v {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Int(i) => Ok(*i),
        Value::UInt(u) => Ok(*u as i64),
        other => Err(format!("expected an integer word, got {}", type_name(other))),
    }
}

fn decode_item(block: &PcccBlock, item: &PcccItem, raw: &Option<Value>) -> Result<Value, String> {
    let Some(raw) = raw else { return Err("no value".into()) };
    if block.file_type == "ST" || block.file_type == "F" {
        return coerce_value(raw, item.dtype);
    }
    if let Some(f) = item.field {
        if f != "ACC" && f != "PRE" {
            return coerce_value(&Value::Bool(as_int(raw)? != 0), item.dtype);
        }
    }
    let word = as_int(raw)?;
    if let Some(bit) = item.bit {
        return coerce_value(&Value::Bool((word >> bit) & 1 != 0), item.dtype);
    }
    coerce_value(&Value::Int(word), item.dtype)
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
    let mut values = Vec::with_capacity(total);
    for (i, r) in raw.iter().enumerate() {
        values.push(decode_item(block, item, r).map_err(|e| format!("element {i}: {e}"))?);
    }
    Ok(match dims {
        [_, cols] => Value::List(values.chunks(*cols as usize).map(|row| Value::List(row.to_vec())).collect()),
        _ => Value::List(values),
    })
}

/// `values` is what the read returned as a sequence (a scalar is a one-element slice, a
/// missing element is `None`); `None` = no value at all. Every tag gets its value or a
/// [`DecodeError`]; one bad tag never hides the others.
pub fn decode_block(
    block: &PcccBlock,
    values: Option<&[Option<Value>]>,
) -> IndexMap<String, Result<Value, DecodeError>> {
    let mut out = IndexMap::new();
    let Some(seq) = values else {
        for item in &block.items {
            out.insert(item.tag.clone(), Err(DecodeError(format!("{}: no value in reply", block.address))));
        }
        return out;
    };
    for item in &block.items {
        if let Some(dims) = &item.array {
            out.insert(
                item.tag.clone(),
                decode_array(block, item, dims, seq)
                    .map_err(|e| DecodeError(format!("{}: {}: {e}", block.address, item.tag))),
            );
            continue;
        }
        let Some(raw) = seq.get(item.offset) else {
            out.insert(
                item.tag.clone(),
                Err(DecodeError(format!(
                    "{}: reply has {} elements, element {} missing",
                    block.address,
                    seq.len(),
                    block.start as usize + item.offset
                ))),
            );
            continue;
        };
        out.insert(
            item.tag.clone(),
            decode_item(block, item, raw).map_err(|e| DecodeError(format!("{}: {}: {e}", block.address, item.tag))),
        );
    }
    out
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
        let e = got["C"].clone().unwrap_err().0;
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
