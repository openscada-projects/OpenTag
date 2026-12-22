//! Decoder: one range's bytes to the value of each tag (docs/protocols/omron-fins.md §3.1).
//! Words are big-endian; 32/64-bit values take consecutive words, low word first unless
//! `first_word_low` is false; index registers are one 4-byte element, most significant byte
//! first; BCD as KEPServerEX (the `D` suffix: Word/DWord unsigned, Short/Long signed with the
//! most significant bit as sign; timer/counter present values when `tc_bcd`).

use opentag_core::config::DType;
use opentag_core::decode::{combine_words, element, latin1, shape, until_nul, words_text, DecodeError};
use opentag_core::dtypes::{bcd_decode, NonNormal};
use opentag_core::value::Value;

use crate::address::{words_of, Area, Kind, WORD};
use crate::params::FinsParams;
use crate::plan::{FinsItem, FinsRange};

pub fn decode_range(range: &FinsRange, data: &[u8], p: &FinsParams) -> Vec<(String, Result<Value, DecodeError>)> {
    let mut out = Vec::new();
    for item in &range.items {
        let value = decode_item(item, data, p).map_err(|e| e.at(format_args!("{} ({})", item.addr.text, item.dtype)));
        out.extend(item.names.iter().map(|name| (name.clone(), value.clone())));
    }
    out
}

fn decode_item(item: &FinsItem, data: &[u8], p: &FinsParams) -> Result<Value, DecodeError> {
    let a = &item.addr;
    let lo = item.offset as usize;
    let bytes = |n: usize| {
        data.get(lo..lo + n).ok_or_else(|| format!("short reply: need {n} bytes at {lo}, got {}", data.len()))
    };
    let words = |n: u32| -> Result<Vec<u16>, String> {
        Ok(bytes(n as usize * 2)?.chunks_exact(2).map(|w| u16::from_be_bytes([w[0], w[1]])).collect())
    };
    match a.kind {
        Kind::Flag => Ok(Value::Bool(bytes(1)?[0] != 0)),
        Kind::Bit => Ok(Value::Bool((words(1)?[0] >> a.bit.unwrap_or(0)) & 1 == 1)),
        Kind::String => {
            let words = words(a.words(None))?;
            // `D` and `E`: one character in each word, in its high or its low byte
            let single = |byte: fn(&u16) -> u8| latin1(until_nul(&words.iter().map(byte).collect::<Vec<_>>()));
            Ok(Value::Str(match a.str_order {
                Some('D') => single(|w| (w >> 8) as u8),
                Some('E') => single(|w| *w as u8),
                order => words_text(&words, a.str_len.unwrap_or(0) as usize, order != Some('L')),
            }))
        }
        Kind::Word => {
            let n = words_of(item.dtype);
            // an index register is one element of four bytes: its high word comes first whatever the CPU does elsewhere
            let first_word_low = p.first_word_low && a.area != Area::Ir;
            let numbers = words(n * a.rows() * a.cols())?;
            let numbers = numbers.chunks(n as usize).map(|w| number(combine_words(w, first_word_low), n, item, p));
            Ok(shape(numbers.collect::<Result<_, _>>()?, &a.dims))
        }
    }
}

/// The number in the bits of `words` words.
fn number(raw: u64, words: u32, item: &FinsItem, p: &FinsParams) -> Result<Value, String> {
    let (a, bits) = (&item.addr, words * WORD);
    let digits = bits / 4;
    if a.bcd && matches!(item.dtype, DType::Int16 | DType::Int32 | DType::Int64) {
        // signed BCD: the most significant bit is the sign
        let sign = 1u64 << (bits - 1);
        let n = bcd_decode(raw & !sign, digits)? as i64;
        return Ok(Value::Int(if raw & sign == 0 { n } else { -n }));
    }
    if a.bcd || (matches!(a.area, Area::T | Area::C) && p.tc_bcd) {
        return Ok(Value::from_u64(bcd_decode(raw, digits)?));
    }
    element(raw, bits, item.dtype, NonNormal::Unmodified)
}
