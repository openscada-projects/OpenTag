//! The register map: which tag sits at which address of which table, and how a tag value becomes 16-bit words.

use opentag_core::config::modbus_server::{ModbusMapEntry, ModbusQualityBlock, ModbusTable, ModbusType, WordOrder};
use opentag_core::config::Device;
use opentag_core::value::{Quality, TagValue, Value};

/// One mapped tag, resolved against the project: `device` is the tag store's device id.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub table: ModbusTable,
    pub address: u32,
    pub kind: ModbusType,
    pub word_order: WordOrder,
    pub device: String,
    pub tag: String,
}

impl Resolved {
    /// Addresses taken in the table (one for a bit).
    pub fn len(&self) -> u32 {
        self.kind.registers()
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn last(&self) -> u32 {
        self.address + self.len() - 1
    }
}

/// Where the tag `<channel>.<device>.<tag>` is: the device whose `<channel>.<name>.` is a prefix of it, and a tag that
/// device has. The longest device name wins (a channel may hold `A` and `A.B`).
pub fn resolve_tag<'d>(devices: &'d [Device], path: &str) -> Option<(&'d Device, String)> {
    let mut best: Option<(&Device, String)> = None;
    for d in devices {
        let base = format!("{}.{}.", d.channel, d.name);
        if let Some(rest) = path.strip_prefix(&base) {
            if d.tags.iter().any(|t| t.name == rest) && best.as_ref().is_none_or(|(b, _)| b.name.len() < d.name.len()) {
                best = Some((d, rest.to_string()));
            }
        }
    }
    best
}

/// The map of a table, sorted by address.
#[derive(Debug, Clone, Default)]
pub struct Tables {
    holding: Vec<Resolved>,
    input: Vec<Resolved>,
    coils: Vec<Resolved>,
    discrete: Vec<Resolved>,
    /// Every map entry in the order of the configuration (`None`: its tag is not in the project): the quality block's bit
    /// `n` is entry `n`.
    points: Vec<Option<Resolved>>,
    quality: Option<QualityBlock>,
}

/// The quality block of the map (D-680): where it is, and how many registers it takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QualityBlock {
    pub table: ModbusTable,
    pub address: u32,
    pub registers: u32,
}

impl QualityBlock {
    pub fn last(&self) -> u32 {
        self.address + self.registers - 1
    }
}

impl Tables {
    /// Entries whose tag the project has; the rest come back as `(index, path)` so the caller can say which were skipped.
    pub fn build(entries: &[ModbusMapEntry], devices: &[Device]) -> (Tables, Vec<(usize, String)>) {
        let mut t = Tables::default();
        let mut skipped = Vec::new();
        for (i, e) in entries.iter().enumerate() {
            let Some((dev, tag)) = resolve_tag(devices, &e.tag) else {
                skipped.push((i, e.tag.clone()));
                t.points.push(None);
                continue;
            };
            let r = Resolved {
                table: e.table,
                address: e.address as u32,
                kind: e.kind,
                word_order: e.word_order,
                device: dev.id.clone(),
                tag,
            };
            t.points.push(Some(r.clone()));
            t.table_mut(e.table).push(r);
        }
        for table in [&mut t.holding, &mut t.input, &mut t.coils, &mut t.discrete] {
            table.sort_by_key(|r| r.address);
        }
        (t, skipped)
    }

    /// Serve the quality block (a block that is not enabled, or a map with no entries, adds nothing).
    pub fn with_quality(mut self, q: &ModbusQualityBlock) -> Tables {
        let registers = ModbusQualityBlock::registers(self.points.len());
        if q.enabled && registers > 0 {
            self.quality = Some(QualityBlock { table: q.table, address: q.address as u32, registers });
        }
        self
    }

    pub fn quality(&self) -> Option<&QualityBlock> {
        self.quality.as_ref()
    }

    /// The registers of the quality block that fall in `first..=last` of its table, as `(address, word)`. A bit is set
    /// when `usable(entry)` is false or the entry has no tag.
    pub fn quality_words(&self, first: u32, last: u32, usable: &dyn Fn(&Resolved) -> bool) -> Vec<(u32, u16)> {
        let Some(q) = &self.quality else { return Vec::new() };
        let (from, to) = (first.max(q.address), last.min(q.last()));
        let mut out = Vec::new();
        for a in from..=to {
            let base = ((a - q.address) * 16) as usize;
            let mut word = 0u16;
            for bit in 0..16usize {
                let bad = match self.points.get(base + bit) {
                    Some(Some(r)) => !usable(r),
                    Some(None) => true,
                    None => false, // past the last entry: padding
                };
                if bad {
                    word |= 1 << bit;
                }
            }
            out.push((a, word));
        }
        out
    }

    fn table_mut(&mut self, t: ModbusTable) -> &mut Vec<Resolved> {
        match t {
            ModbusTable::Holding => &mut self.holding,
            ModbusTable::Input => &mut self.input,
            ModbusTable::Coils => &mut self.coils,
            ModbusTable::Discrete => &mut self.discrete,
        }
    }

    #[doc(hidden)]
    pub fn push_for_test(&mut self, r: Resolved) {
        self.table_mut(r.table).push(r);
    }

    pub fn table(&self, t: ModbusTable) -> &[Resolved] {
        match t {
            ModbusTable::Holding => &self.holding,
            ModbusTable::Input => &self.input,
            ModbusTable::Coils => &self.coils,
            ModbusTable::Discrete => &self.discrete,
        }
    }

    /// Mapped entries (the tags the project has).
    pub fn len(&self) -> usize {
        self.holding.len() + self.input.len() + self.coils.len() + self.discrete.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The entries of `table` that overlap `first..=last`, in address order.
pub fn overlapping(table: &[Resolved], first: u32, last: u32) -> impl Iterator<Item = &Resolved> {
    // sorted and non-overlapping: the first candidate is found by binary search, the rest follow
    let start = table.partition_point(|r| r.last() < first);
    table[start..].iter().take_while(move |r| r.address <= last)
}

/// A tag value as the words of its type, or `None` when it is not usable: not good, no value, not a number, or out of
/// range for the type (a float is rounded to the nearest integer for an integer type).
pub fn encode(kind: ModbusType, order: WordOrder, tv: &TagValue) -> Option<Vec<u16>> {
    if tv.quality != Quality::Good {
        return None;
    }
    let v = tv.value.as_ref()?;
    let bytes: Vec<u8> = match kind {
        ModbusType::Bool => return None, // bits are read with `encode_bit`
        ModbusType::Int16 => i16::try_from(as_i128(v)?).ok()?.to_be_bytes().to_vec(),
        ModbusType::Uint16 => u16::try_from(as_i128(v)?).ok()?.to_be_bytes().to_vec(),
        ModbusType::Int32 => i32::try_from(as_i128(v)?).ok()?.to_be_bytes().to_vec(),
        ModbusType::Uint32 => u32::try_from(as_i128(v)?).ok()?.to_be_bytes().to_vec(),
        ModbusType::Int64 => i64::try_from(as_i128(v)?).ok()?.to_be_bytes().to_vec(),
        ModbusType::Uint64 => u64::try_from(as_i128(v)?).ok()?.to_be_bytes().to_vec(),
        ModbusType::Float32 => {
            let f = as_f64(v)?;
            let g = f as f32;
            if f.is_finite() && !g.is_finite() {
                return None; // too large for a float32: not a value the client could be given
            }
            g.to_be_bytes().to_vec()
        }
        ModbusType::Float64 => as_f64(v)?.to_be_bytes().to_vec(),
    };
    let mut words: Vec<u16> = bytes.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
    if order == WordOrder::Little {
        words.reverse();
    }
    Some(words)
}

pub fn encode_bit(tv: &TagValue) -> Option<bool> {
    if tv.quality != Quality::Good {
        return None;
    }
    match tv.value.as_ref()? {
        Value::Bool(b) => Some(*b),
        Value::Int(i) => Some(*i != 0),
        Value::UInt(u) => Some(*u != 0),
        Value::Float(f) if !f.is_nan() => Some(*f != 0.0),
        _ => None,
    }
}

fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        other => other.as_f64(),
    }
}

fn as_i128(v: &Value) -> Option<i128> {
    match v {
        Value::Bool(b) => Some(i128::from(*b)),
        Value::Int(i) => Some(i128::from(*i)),
        Value::UInt(u) => Some(i128::from(*u)),
        Value::Float(f) if f.is_finite() && f.abs() < 1.0e30 => Some(f.round() as i128),
        _ => None,
    }
}
