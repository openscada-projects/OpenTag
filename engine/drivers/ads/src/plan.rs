//! Turn tags into Reads. Pure (no I/O): `check` and the tests plan without a PLC.
//!
//! - A tag addressed by index group and offset (`0x4020:16`, `%MW10`) is a place in memory known now: the places of one
//!   index group that lie within `max_gap` bytes of each other are read together, up to `max_read_bytes`.
//! - A tag addressed by symbol name has a place only once the PLC's symbol table is known, so the symbols go in groups
//!   of [`SYMBOLS_PER_BLOCK`] (in name order, which keeps neighbours together) and are merged the same way when read.
//!
//! ADS has a sum command that reads many places in one request, but it is a ReadWrite and the driver never sends one
//! (ADR-0020); merging neighbours is what is left.

use std::collections::BTreeMap;

use opentag_core::config::DType;

use crate::address::{AdsAddress, Part, Target};
use crate::params::AdsParams;
use crate::symbols::Place;

/// Symbols resolved and read together.
pub const SYMBOLS_PER_BLOCK: usize = 50;
/// A string read by index group and offset without `#length`.
pub const DEFAULT_STRING_BYTES: u32 = 80;

/// What a tag reads from a block's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slice {
    pub tag: String,
    pub dtype: DType,
    /// Where its bytes start in the Read.
    pub at: usize,
    pub len: usize,
    pub bit: Option<u8>,
    /// The shape of an array tag: the bytes are that many elements one after another (D-472).
    pub dims: Option<Vec<u32>>,
}

/// One Read of the device's memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub group: u32,
    pub offset: u32,
    pub length: u32,
    pub slices: Vec<Slice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolTag {
    pub tag: String,
    pub dtype: DType,
    pub parts: Vec<Part>,
    pub bit: Option<u8>,
    /// The address as written, for messages.
    pub text: String,
    /// The shape of an array tag: the whole array variable is read (D-472).
    pub dims: Option<Vec<u32>>,
}

impl SymbolTag {
    /// The Read of the variable, all of its bytes, once the symbol table says where it is.
    pub fn want(&self, place: &Place) -> Want {
        Want {
            group: place.group,
            offset: place.offset,
            len: place.size.max(1),
            slice: Slice {
                tag: self.tag.clone(),
                dtype: self.dtype,
                at: 0,
                len: place.size as usize,
                bit: self.bit,
                dims: self.dims.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Work {
    /// Reads of known places.
    Spans(Vec<Span>),
    /// Variables to look up and read.
    Symbols(Vec<SymbolTag>),
}

impl Work {
    pub fn tag_names(&self) -> Vec<String> {
        let mut v: Vec<String> = match self {
            Work::Spans(spans) => spans.iter().flat_map(|s| s.slices.iter().map(|x| x.tag.clone())).collect(),
            Work::Symbols(syms) => syms.iter().map(|s| s.tag.clone()).collect(),
        };
        v.sort();
        v
    }

    pub fn describe(&self) -> String {
        match self {
            Work::Spans(spans) => match spans.as_slice() {
                [one] => {
                    format!("Read {:#x}:{}..{} ({} bytes)", one.group, one.offset, one.offset + one.length, one.length)
                }
                [first, .., last] => format!(
                    "Read {:#x}:{} .. {:#x}:{} ({} reads)",
                    first.group,
                    first.offset,
                    last.group,
                    last.offset,
                    spans.len()
                ),
                [] => "Read (nothing)".into(),
            },
            Work::Symbols(syms) => match syms.as_slice() {
                [one] => format!("Read symbol {}", one.text),
                [first, .., last] => format!("Read symbols {} .. {} ({} symbols)", first.text, last.text, syms.len()),
                [] => "Read symbols (nothing)".into(),
            },
        }
    }

    /// How many Reads this costs at most.
    pub fn wire_requests(&self) -> usize {
        match self {
            Work::Spans(spans) => spans.len(),
            Work::Symbols(syms) => syms.len(),
        }
    }
}

/// A place wanted by one tag, before merging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Want {
    pub group: u32,
    pub offset: u32,
    pub len: u32,
    pub slice: Slice,
}

/// Group the wanted places into Reads. `slice.at` of the result is relative to the start of its Read.
pub fn merge(mut wants: Vec<Want>, max_gap: usize, max_read: usize) -> Vec<Span> {
    wants.sort_by_key(|w| (w.group, w.offset, w.len));
    let mut out: Vec<Span> = Vec::new();
    for w in wants {
        let end = u64::from(w.offset) + u64::from(w.len);
        if let Some(cur) = out.last_mut() {
            let cur_end = u64::from(cur.offset) + u64::from(cur.length);
            let new_end = end.max(cur_end);
            if cur.group == w.group
                && u64::from(w.offset) <= cur_end + max_gap as u64
                && new_end - u64::from(cur.offset) <= max_read as u64
            {
                let mut slice = w.slice;
                slice.at = (w.offset - cur.offset) as usize;
                cur.length = (new_end - u64::from(cur.offset)) as u32;
                cur.slices.push(slice);
                continue;
            }
        }
        let mut slice = w.slice;
        slice.at = 0;
        out.push(Span { group: w.group, offset: w.offset, length: w.len, slices: vec![slice] });
    }
    out
}

/// The place a location address names for a tag of `dtype`, or why it cannot be read.
pub fn want_of_location(tag: &str, dtype: DType, address: &AdsAddress, max_read: usize) -> Result<Want, String> {
    let Target::Location { group, offset, width, length } = &address.target else {
        return Err("not an index group address".into());
    };
    let (mut offset, mut bit) = (*offset, address.bit);
    let len = if dtype == DType::String {
        if width.is_some() {
            return Err(
                "an absolute address (%M...) reads a number: a string needs an index group address with #length".into(),
            );
        }
        if bit.is_some() {
            return Err("a bit address does not read a string".into());
        }
        length.unwrap_or(DEFAULT_STRING_BYTES)
    } else {
        if length.is_some() {
            return Err("#length is for strings".into());
        }
        let want = dtype.bytes().ok_or_else(|| format!("dtype {dtype} is read by symbol name only"))? as u32;
        match (width, dtype) {
            // %MX1.3 and the like: one bit
            (Some(1), DType::Bool) => {}
            (Some(w), _) if *w != want => {
                return Err(format!("the address reads {w} byte(s) and dtype {dtype} is {want}"));
            }
            _ => {}
        }
        if dtype == DType::Bool {
            // a bit of a bool: the byte that holds it
            if let Some(b) = bit {
                offset = offset.checked_add(u32::from(b / 8)).ok_or("the offset is out of range")?;
                bit = Some(b % 8);
            }
            1
        } else {
            if let Some(b) = bit {
                if u32::from(b) >= want * 8 {
                    return Err(format!("bit {b} is outside the {want} bytes of {dtype}"));
                }
            }
            want
        }
    };
    if len as usize > max_read {
        return Err(format!("{len} bytes are more than params.max_read_bytes ({max_read})"));
    }
    if offset.checked_add(len).is_none() {
        return Err("the offset is out of range".into());
    }
    Ok(Want {
        group: *group,
        offset,
        len,
        slice: Slice { tag: tag.to_string(), dtype, at: 0, len: len as usize, bit, dims: None },
    })
}

/// `(tag name, address, dtype)` of the tags that parsed. Returns the work and the tags that cannot be read.
pub fn plan_work(parsed: &[(String, AdsAddress, DType)], p: &AdsParams) -> (Vec<Work>, BTreeMap<String, String>) {
    let mut wants = Vec::new();
    let mut symbols = Vec::new();
    let mut invalid = BTreeMap::new();
    for (name, address, dtype) in parsed {
        let dtype = *dtype;
        if let Some(why) = crate::value::no_ads_form(dtype) {
            invalid.insert(name.clone(), format!("{}: {why}", address.text()));
            continue;
        }
        if dtype == DType::Date && (address.bit.is_some() || !matches!(address.target, Target::Symbol { .. })) {
            invalid.insert(
                name.clone(),
                format!(
                    "{}: a date is read from a DT, DATE, LDT or LDATE variable by its symbol name, not from an index group, an offset or a bit",
                    address.text()
                ),
            );
            continue;
        }
        match &address.target {
            Target::Symbol { parts } => symbols.push(SymbolTag {
                tag: name.clone(),
                dtype,
                parts: parts.clone(),
                bit: address.bit,
                text: address.text(),
                dims: None,
            }),
            Target::Location { .. } => match want_of_location(name, dtype, address, p.max_read_bytes) {
                Ok(w) => wants.push(w),
                Err(why) => {
                    invalid.insert(name.clone(), format!("{}: {why}", address.text()));
                }
            },
        }
    }
    let mut work = Vec::new();
    // the spans of one device go in one block, in groups that keep the planner's estimate honest
    let spans = merge(wants, p.max_gap, p.max_read_bytes);
    for chunk in spans.chunks(SYMBOLS_PER_BLOCK) {
        work.push(Work::Spans(chunk.to_vec()));
    }
    symbols.sort_by(|a, b| (a.text.to_lowercase(), &a.tag).cmp(&(b.text.to_lowercase(), &b.tag)));
    for chunk in symbols.chunks(SYMBOLS_PER_BLOCK) {
        work.push(Work::Symbols(chunk.to_vec()));
    }
    (work, invalid)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::address::parse_ads_address;
    use opentag_core::config::Device;

    fn params(extra: serde_json::Value) -> AdsParams {
        let mut d = Device::new("S/D", "S", "D", "ads", "192.0.2.10", 48898, vec![]);
        d.params = extra.as_object().unwrap().clone();
        AdsParams::from_device(&d).unwrap()
    }

    fn parsed(list: &[(&str, &str, DType)]) -> Vec<(String, AdsAddress, DType)> {
        list.iter().map(|(n, a, d)| (n.to_string(), parse_ads_address(a).unwrap(), *d)).collect()
    }

    #[test]
    fn neighbours_share_a_read() {
        let (work, invalid) = plan_work(
            &parsed(&[
                ("a", "0x4020:0", DType::Uint16),
                ("b", "0x4020:4", DType::Uint32),
                ("c", "0x4020:100", DType::Uint16),
                ("d", "%IW0", DType::Uint16),
                ("e", "0x4020:2", DType::Bool),
            ]),
            &params(json!({"max_gap": 8})),
        );
        assert!(invalid.is_empty());
        let [Work::Spans(spans)] = work.as_slice() else { panic!("{work:?}") };
        let shape: Vec<(u32, u32, u32, usize)> =
            spans.iter().map(|s| (s.group, s.offset, s.length, s.slices.len())).collect();
        assert_eq!(shape, [(0x4020, 0, 8, 3), (0x4020, 100, 2, 1), (0xF020, 0, 2, 1)]);
        let at: Vec<(&str, usize)> = spans[0].slices.iter().map(|s| (s.tag.as_str(), s.at)).collect();
        assert_eq!(at, [("a", 0), ("e", 2), ("b", 4)]);
    }

    #[test]
    fn a_gap_or_the_size_limit_splits() {
        let tags = parsed(&[
            ("a", "0x4020:0", DType::Uint32),
            ("b", "0x4020:20", DType::Uint32),
            ("c", "0x4020:24", DType::Uint32),
        ]);
        let (work, _) = plan_work(&tags, &params(json!({"max_gap": 4})));
        let [Work::Spans(spans)] = work.as_slice() else { panic!() };
        assert_eq!(spans.len(), 2, "a gap of 16 bytes is more than 4");
        let (work, _) = plan_work(&tags, &params(json!({"max_gap": 1024, "max_read_bytes": 16})));
        let [Work::Spans(spans)] = work.as_slice() else { panic!() };
        assert_eq!(spans.len(), 2, "28 bytes do not fit 16");
        assert_eq!(spans[1].slices.len(), 2);
    }

    #[test]
    fn bits_strings_and_widths() {
        let (work, invalid) = plan_work(
            &parsed(&[
                ("bit", "0x4020:10.3", DType::Bool),
                ("far", "0x4020:10.9", DType::Bool),
                ("w", "0x4020:20.5", DType::Uint16),
                ("s", "0x4020:30#12", DType::String),
                ("s80", "0x4020:50", DType::String),
                ("mx", "%MX64.2", DType::Bool),
                ("mw", "%MW8", DType::Uint16),
            ]),
            &params(json!({"max_gap": 0})),
        );
        assert!(invalid.is_empty(), "{invalid:?}");
        let [Work::Spans(spans)] = work.as_slice() else { panic!() };
        let by = |tag: &str| {
            spans
                .iter()
                .flat_map(|s| s.slices.iter().map(move |x| (s.offset + x.at as u32, x.len, x.bit)))
                .zip(spans.iter().flat_map(|s| s.slices.iter()))
                .find(|(_, x)| x.tag == tag)
                .unwrap()
                .0
        };
        assert_eq!(by("bit"), (10, 1, Some(3)));
        assert_eq!(by("far"), (11, 1, Some(1)), "bit 9 is bit 1 of the next byte");
        assert_eq!(by("w"), (20, 2, Some(5)));
        assert_eq!(by("s"), (30, 12, None));
        assert_eq!(by("s80"), (50, 80, None));
        assert_eq!(by("mx"), (64, 1, Some(2)));
        assert_eq!(by("mw"), (8, 2, None));
    }

    #[test]
    fn what_cannot_be_read_is_said() {
        let (work, invalid) = plan_work(
            &parsed(&[
                ("w32", "%MW8", DType::Uint32),
                ("sx", "%MW8", DType::String),
                ("len", "0x4020:1#4", DType::Uint16),
                ("bitstr", "0x4020:1.2", DType::String),
                ("bigbit", "0x4020:1.20", DType::Uint16),
                ("huge", "0x4020:0#5000", DType::String),
                ("ok", "0x4020:0", DType::Uint16),
            ]),
            &params(json!({})),
        );
        for (tag, why) in [
            ("w32", "reads 2 byte(s) and dtype uint32 is 4"),
            ("sx", "a string needs an index group address"),
            ("len", "#length is for strings"),
            ("bitstr", "does not read a string"),
            ("bigbit", "outside the 2 bytes"),
            ("huge", "more than params.max_read_bytes"),
        ] {
            assert!(invalid[tag].contains(why), "{tag}: {}", invalid[tag]);
        }
        assert_eq!(work.len(), 1);
    }

    #[test]
    fn symbols_go_in_blocks_by_name() {
        let list: Vec<(String, String, DType)> =
            (0..120).map(|i| (format!("t{i:03}"), format!("MAIN.v{i:03}"), DType::Int16)).collect();
        let refs: Vec<(&str, &str, DType)> = list.iter().map(|(a, b, c)| (a.as_str(), b.as_str(), *c)).collect();
        let (work, _) = plan_work(&parsed(&refs), &params(json!({})));
        assert_eq!(work.len(), 3);
        assert_eq!(work[0].describe(), "Read symbols MAIN.v000 .. MAIN.v049 (50 symbols)");
        assert_eq!(work[2].tag_names().len(), 20);
        assert_eq!(work[0].wire_requests(), 50);
        let one = plan_work(&parsed(&[("x", "MAIN.x", DType::Bool)]), &params(json!({}))).0;
        assert_eq!(one[0].describe(), "Read symbol MAIN.x");
        let span = plan_work(&parsed(&[("x", "0x4020:8", DType::Uint32)]), &params(json!({}))).0;
        assert_eq!(span[0].describe(), "Read 0x4020:8..12 (4 bytes)");
    }
}
