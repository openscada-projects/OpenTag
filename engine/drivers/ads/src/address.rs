//! Tag addresses of the `ads` driver. Three forms, all of them reads:
//!
//! - a **symbol**: the PLC variable's name as TwinCAT writes it, `MAIN.nCounter`, `GVL.Pumps[2].rSpeed`, `.gGlobal`
//!   (a leading dot is allowed), `MAIN.wStatus.3` (bit 3 of an integer). Matching is not case sensitive, like IEC 61131-3.
//! - an **index group and offset**: `0x4020:16` (the group as a number, hexadecimal with `0x`, or `M`, `I`, `Q`), a bit
//!   after a dot (`0x4020:16.3`), a string's length after `#` (`0x4020:100#40`).
//! - an **absolute address** of the PLC: `%MB10`, `%MW10`, `%MD10`, `%ML10`, `%MX10.3`, and `%I` and `%Q` the same way.
//!
//! A leading `write:`, `set:`, `notify:` and similar is refused: the driver only reads (ADR-0008).
//!
//! Vectors: tests/conformance/ads/addresses.

use crate::codec::index;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// A name: `MAIN`, `nCounter`.
    Name(String),
    /// One index per dimension: `[2]`, `[1,3]`.
    Index(Vec<i64>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A PLC variable, resolved from the symbol table when the driver reads.
    Symbol { parts: Vec<Part> },
    /// A place in the device's memory.
    Location {
        group: u32,
        offset: u32,
        /// The width the address itself says (`%MW10` is 2 bytes); `None` = the tag's dtype decides.
        width: Option<u32>,
        /// The length of a string in bytes (`#40`).
        length: Option<u32>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdsAddress {
    pub target: Target,
    /// A bit of the integer that is read.
    pub bit: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Empty,
    BadSymbol,
    BadGroup,
    BadOffset,
    BadBit,
    BadLength,
    BadIndex,
    Write,
}

impl Reason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Reason::Empty => "empty",
            Reason::BadSymbol => "bad_symbol",
            Reason::BadGroup => "bad_group",
            Reason::BadOffset => "bad_offset",
            Reason::BadBit => "bad_bit",
            Reason::BadLength => "bad_length",
            Reason::BadIndex => "bad_index",
            Reason::Write => "write",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressError {
    pub reason: Reason,
    pub message: String,
}

fn err(reason: Reason, message: impl Into<String>) -> AddressError {
    AddressError { reason, message: message.into() }
}

/// The longest symbol name TwinCAT accepts is far shorter; this stops a runaway address.
const MAX_ADDRESS: usize = 512;

impl AdsAddress {
    /// The form opentag writes. It parses back to the same address.
    pub fn text(&self) -> String {
        match &self.target {
            Target::Symbol { parts } => {
                let mut out = String::new();
                for part in parts {
                    match part {
                        Part::Name(n) => {
                            if !out.is_empty() {
                                out.push('.');
                            }
                            out.push_str(n);
                        }
                        Part::Index(ix) => {
                            out.push('[');
                            out.push_str(&ix.iter().map(i64::to_string).collect::<Vec<_>>().join(","));
                            out.push(']');
                        }
                    }
                }
                if let Some(b) = self.bit {
                    out.push_str(&format!(".{b}"));
                }
                out
            }
            Target::Location { group, offset, length, .. } => {
                let mut out = format!("{group:#x}:{offset}");
                if let Some(b) = self.bit {
                    out.push_str(&format!(".{b}"));
                }
                if let Some(l) = length {
                    out.push_str(&format!("#{l}"));
                }
                out
            }
        }
    }
}

fn number(s: &str) -> Option<u64> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        (!hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| u64::from_str_radix(hex, 16).ok())
            .flatten()
    } else {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
    }
}

fn group_of(s: &str) -> Option<u32> {
    match s.trim().to_ascii_uppercase().as_str() {
        "M" => Some(index::MEMORY),
        "I" => Some(index::INPUT),
        "Q" => Some(index::OUTPUT),
        other => number(other).and_then(|n| u32::try_from(n).ok()),
    }
}

/// `%MW10`, `%IX0.1`.
fn absolute(t: &str) -> Result<AdsAddress, AddressError> {
    let body = &t[1..];
    let mut chars = body.chars();
    let area = chars.next().map(|c| c.to_ascii_uppercase());
    let group = match area {
        Some('M') => index::MEMORY,
        Some('I') => index::INPUT,
        Some('Q') => index::OUTPUT,
        _ => {
            return Err(err(
                Reason::BadGroup,
                format!("{t}: an absolute address starts %M, %I or %Q (memory, inputs, outputs)"),
            ))
        }
    };
    let width = match chars.next().map(|c| c.to_ascii_uppercase()) {
        Some('X') => 1,
        Some('B') => 1,
        Some('W') => 2,
        Some('D') => 4,
        Some('L') => 8,
        _ => {
            return Err(err(
                Reason::BadGroup,
                format!(
                    "{t}: after %{} comes X, B, W, D or L (bit, byte, word, double word, long word)",
                    area.unwrap_or('M')
                ),
            ))
        }
    };
    let is_bit = body[1..].starts_with(['X', 'x']);
    let rest = &body[2..];
    let (offset_text, bit_text) = match rest.split_once('.') {
        Some((o, b)) => (o, Some(b)),
        None => (rest, None),
    };
    let offset = number(offset_text)
        .filter(|_| !offset_text.starts_with("0x") && !offset_text.starts_with("0X"))
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| err(Reason::BadOffset, format!("{t}: the offset is a decimal number of bytes")))?;
    let bit = match (is_bit, bit_text) {
        (true, Some(b)) => Some(bit_of(b, t)?),
        (true, None) => {
            return Err(err(Reason::BadBit, format!("{t}: a bit address needs the bit after a dot, like {t}.3")))
        }
        (false, Some(_)) => return Err(err(Reason::BadBit, format!("{t}: only %MX, %IX and %QX have a bit"))),
        (false, None) => None,
    };
    Ok(AdsAddress { target: Target::Location { group, offset, width: Some(width), length: None }, bit })
}

fn bit_of(s: &str, whole: &str) -> Result<u8, AddressError> {
    match number(s) {
        Some(b) if b <= 63 => Ok(b as u8),
        _ => Err(err(Reason::BadBit, format!("{whole}: the bit must be a number from 0 to 63"))),
    }
}

/// `0x4020:16.3#20`.
fn location(t: &str) -> Result<AdsAddress, AddressError> {
    let (g, rest) = t.split_once(':').expect("checked by the caller");
    let group = group_of(g).ok_or_else(|| {
        err(
            Reason::BadGroup,
            format!("{t}: the index group {g:?} is not a number (decimal, or hexadecimal with 0x) or M, I, Q"),
        )
    })?;
    let (rest, length) = match rest.split_once('#') {
        Some((r, l)) => {
            let n = number(l)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| (1..=65_535).contains(n))
                .ok_or_else(|| err(Reason::BadLength, format!("{t}: the length after # is 1 to 65535 bytes")))?;
            (r, Some(n))
        }
        None => (rest, None),
    };
    let (offset_text, bit) = match rest.split_once('.') {
        Some((o, b)) => (o, Some(bit_of(b, t)?)),
        None => (rest, None),
    };
    let offset = number(offset_text)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| err(Reason::BadOffset, format!("{t}: the offset {offset_text:?} is not a number")))?;
    Ok(AdsAddress { target: Target::Location { group, offset, width: None, length }, bit })
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `MAIN.arr[2].x`, a leading dot, a numeric last segment is a bit.
fn symbol(t: &str) -> Result<AdsAddress, AddressError> {
    let bad = |why: &str| err(Reason::BadSymbol, format!("{t}: {why}"));
    let chars: Vec<char> = t.chars().collect();
    let mut i = 0;
    let mut parts: Vec<Part> = Vec::new();
    let mut bit = None;
    if chars.first() == Some(&'.') {
        i = 1;
    }
    loop {
        // a name
        let start = i;
        while i < chars.len() && is_name_char(chars[i]) {
            i += 1;
        }
        if i == start {
            return Err(bad("expected a name (letters, digits and underscores, not starting with a digit)"));
        }
        let name: String = chars[start..i].iter().collect();
        if name.chars().all(|c| c.is_ascii_digit()) {
            // `.3` after a variable: a bit
            if parts.is_empty() {
                return Err(bad("a name cannot start with a digit"));
            }
            if i != chars.len() {
                return Err(bad("a bit number must be the last part"));
            }
            bit = Some(bit_of(&name, t)?);
            break;
        }
        if name.starts_with(|c: char| c.is_ascii_digit()) {
            return Err(bad("a name cannot start with a digit"));
        }
        parts.push(Part::Name(name));
        // indexes
        while i < chars.len() && chars[i] == '[' {
            let close = chars[i..]
                .iter()
                .position(|c| *c == ']')
                .ok_or_else(|| err(Reason::BadIndex, format!("{t}: a [ without its ]")))?;
            let inner: String = chars[i + 1..i + close].iter().collect();
            let mut ix = Vec::new();
            for piece in inner.split(',') {
                let piece = piece.trim();
                let n = piece
                    .parse::<i64>()
                    .map_err(|_| err(Reason::BadIndex, format!("{t}: the index {piece:?} is not a whole number")))?;
                ix.push(n);
            }
            if ix.len() > 3 {
                return Err(err(Reason::BadIndex, format!("{t}: TwinCAT arrays have at most three dimensions")));
            }
            parts.push(Part::Index(ix));
            i += close + 1;
        }
        if i == chars.len() {
            break;
        }
        if chars[i] != '.' {
            return Err(bad(&format!("unexpected {:?}", chars[i])));
        }
        i += 1;
        if i == chars.len() {
            return Err(bad("ends with a dot"));
        }
    }
    // a leading dot names a global variable: the PLC's own spelling keeps it (`.gData`)
    let mut address = AdsAddress { target: Target::Symbol { parts }, bit };
    if t.starts_with('.') {
        if let Target::Symbol { parts } = &mut address.target {
            if let Some(Part::Name(first)) = parts.first_mut() {
                first.insert(0, '.');
            }
        }
    }
    Ok(address)
}

pub fn parse_ads_address(text: &str) -> Result<AdsAddress, AddressError> {
    let t = text.trim();
    if t.is_empty() {
        return Err(err(Reason::Empty, "the address is empty: give a symbol such as MAIN.nCounter, or 0x4020:16"));
    }
    if t.len() > MAX_ADDRESS {
        return Err(err(Reason::BadSymbol, "the address is too long"));
    }
    let lower = t.to_ascii_lowercase();
    for word in ["write:", "set:", "writecontrol:", "readwrite:", "notify:", "subscribe:", "sum:"] {
        if lower.starts_with(word) {
            return Err(err(
                Reason::Write,
                format!("{word} is not a read: this driver only reads (ADS Read, ReadState, ReadDeviceInfo)"),
            ));
        }
    }
    if t.starts_with('%') {
        return absolute(t);
    }
    if t.contains(':') {
        return location(t);
    }
    symbol(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(a: &str) -> String {
        parse_ads_address(a).unwrap().text()
    }

    #[test]
    fn symbols() {
        assert_eq!(text("MAIN.nCounter"), "MAIN.nCounter");
        assert_eq!(text("  GVL.Pumps[2].rSpeed "), "GVL.Pumps[2].rSpeed");
        assert_eq!(text(".gGlobal"), ".gGlobal");
        assert_eq!(text("MAIN.m[1, 2]"), "MAIN.m[1,2]");
        let a = parse_ads_address("MAIN.wStatus.3").unwrap();
        assert_eq!(a.bit, Some(3));
        assert_eq!(a.text(), "MAIN.wStatus.3");
        let Target::Symbol { parts } = parse_ads_address("A.b[1].c").unwrap().target else { panic!() };
        assert_eq!(
            parts,
            vec![Part::Name("A".into()), Part::Name("b".into()), Part::Index(vec![1]), Part::Name("c".into())]
        );
    }

    #[test]
    fn locations() {
        let a = parse_ads_address("0x4020:16").unwrap();
        assert_eq!(a.target, Target::Location { group: 0x4020, offset: 16, width: None, length: None });
        assert_eq!(a.text(), "0x4020:16");
        assert_eq!(text("16416:16"), "0x4020:16");
        assert_eq!(text("M:16"), "0x4020:16");
        assert_eq!(text("i:4.2"), "0xf020:4.2");
        assert_eq!(text("0x4020:100#40"), "0x4020:100#40");
        assert_eq!(
            parse_ads_address("Q:0x10").unwrap().target,
            Target::Location { group: 0xF030, offset: 16, width: None, length: None }
        );
    }

    #[test]
    fn absolute_addresses() {
        let a = parse_ads_address("%MW10").unwrap();
        assert_eq!(a.target, Target::Location { group: 0x4020, offset: 10, width: Some(2), length: None });
        let a = parse_ads_address("%IX0.5").unwrap();
        assert_eq!(
            (a.target, a.bit),
            (Target::Location { group: 0xF020, offset: 0, width: Some(1), length: None }, Some(5))
        );
        assert_eq!(
            parse_ads_address("%QD8").unwrap().target,
            Target::Location { group: 0xF030, offset: 8, width: Some(4), length: None }
        );
        assert_eq!(
            parse_ads_address("%ml16").unwrap().target,
            Target::Location { group: 0x4020, offset: 16, width: Some(8), length: None }
        );
    }

    #[test]
    fn refused() {
        for (a, why) in [
            ("", Reason::Empty),
            ("write:MAIN.x", Reason::Write),
            ("Set:MAIN.x", Reason::Write),
            ("notify:MAIN.x", Reason::Write),
            ("MAIN.", Reason::BadSymbol),
            ("1abc", Reason::BadSymbol),
            ("MAIN..x", Reason::BadSymbol),
            ("MAIN.x y", Reason::BadSymbol),
            ("MAIN.x^", Reason::BadSymbol),
            ("MAIN.arr[", Reason::BadIndex),
            ("MAIN.arr[a]", Reason::BadIndex),
            ("MAIN.arr[1,2,3,4]", Reason::BadIndex),
            ("MAIN.x.64", Reason::BadBit),
            ("0xZZ:1", Reason::BadGroup),
            ("X:1", Reason::BadGroup),
            ("0x4020:abc", Reason::BadOffset),
            ("0x4020:", Reason::BadOffset),
            ("0x4020:1.64", Reason::BadBit),
            ("0x4020:1#0", Reason::BadLength),
            ("0x4020:1#70000", Reason::BadLength),
            ("%Z1", Reason::BadGroup),
            ("%MQ1", Reason::BadGroup),
            ("%MWx", Reason::BadOffset),
            ("%MX1", Reason::BadBit),
            ("%MW1.2", Reason::BadBit),
        ] {
            let e = parse_ads_address(a).unwrap_err();
            assert_eq!(e.reason, why, "{a}: {}", e.message);
        }
    }
}
