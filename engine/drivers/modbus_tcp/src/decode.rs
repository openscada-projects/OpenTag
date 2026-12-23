//! Register decoder: byte order, first word low, first dword low, bits in registers, strings, arrays. No scaling here.

use indexmap::IndexMap;

use opentag_core::decode::{combine_words, element, shape, words_text, DecodeError};
use opentag_core::value::Value;

use super::address::regs_per_dtype;
use super::params::{ModbusParams, BITS_PER_REGISTER};
use super::plan::{ModbusBlock, ModbusItem};

/// Reply data: `registers` (u16, wire bytes high-first) for FC03/04, `bits` for FC01/02
/// (may be padded to a multiple of 8).
#[derive(Debug, Clone, Copy)]
pub enum Reply<'a> {
    Registers(&'a [u16]),
    Bits(&'a [bool]),
}

impl Reply<'_> {
    fn len(&self) -> usize {
        match self {
            Reply::Registers(r) => r.len(),
            Reply::Bits(b) => b.len(),
        }
    }
}

/// Decode one block reply into the value of each tag, or why it has none.
pub fn decode_block(
    block: &ModbusBlock,
    data: Reply<'_>,
    p: &ModbusParams,
) -> IndexMap<String, Result<Value, DecodeError>> {
    let mut out = IndexMap::new();
    for item in &block.items {
        let value =
            decode_item(item, data, p).map_err(|e| e.at(format_args!("{} ({})", item.addr.text, item.addr.dtype)));
        for name in &item.names {
            out.insert(name.clone(), value.clone());
        }
    }
    out
}

fn decode_item(item: &ModbusItem, data: Reply<'_>, p: &ModbusParams) -> Result<Value, DecodeError> {
    let a = &item.addr;
    let (lo, hi) = (item.offset as usize, (item.offset + a.count) as usize);
    if data.len() < hi {
        let unit = if a.is_bits() { "bits" } else { "registers" };
        return Err(format!("short reply: need {unit} up to offset {}, got {}", hi - 1, data.len()).into());
    }
    let words = match data {
        Reply::Bits(bits) => return Ok(shape(bits[lo..hi].iter().map(|b| Value::Bool(*b)).collect(), &a.dims)),
        Reply::Registers(_) if a.is_bits() => return Err("register reply for a bit block".into()),
        Reply::Registers(regs) => &regs[lo..hi],
    };
    if let Some(len) = a.str_len {
        // byte order comes only from the H/L suffix
        return Ok(Value::Str(words_text(words, len as usize, a.str_order != Some("L"))));
    }
    let words: Vec<u16> = words.iter().map(|w| if p.byte_order_big { *w } else { w.swap_bytes() }).collect();
    if let Some(bit) = a.bit {
        return Ok(Value::Bool((words[0] >> bit) & 1 == 1));
    }
    let n = regs_per_dtype(a.dtype);
    let number = |w: &[u16]| element(bits_of(w, p), n * BITS_PER_REGISTER, a.dtype, p.nonnormal_float);
    Ok(shape(words.chunks(n as usize).map(number).collect::<Result<_, _>>()?, &a.dims))
}

/// The registers of one number in the device's word order, and its two double words in theirs.
fn bits_of(words: &[u16], p: &ModbusParams) -> u64 {
    match words {
        [a, b, c, d] => {
            let first = combine_words(&[*a, *b], p.first_word_low);
            let second = combine_words(&[*c, *d], p.first_word_low);
            if p.first_dword_low {
                (second << 32) | first
            } else {
                (first << 32) | second
            }
        }
        _ => combine_words(words, p.first_word_low),
    }
}
