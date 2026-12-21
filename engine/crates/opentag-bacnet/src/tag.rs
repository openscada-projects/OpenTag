//! The tag encoding of ASHRAE 135 clause 20: application and context tags, opening and closing tags, and the
//! primitive values. [`Reader`] never panics on any input.

use crate::value::{BacValue, BitString, ObjectId};
use crate::{DecodeError, Result};

/// Application tag numbers.
pub mod app {
    pub const NULL: u8 = 0;
    pub const BOOLEAN: u8 = 1;
    pub const UNSIGNED: u8 = 2;
    pub const SIGNED: u8 = 3;
    pub const REAL: u8 = 4;
    pub const DOUBLE: u8 = 5;
    pub const OCTETS: u8 = 6;
    pub const TEXT: u8 = 7;
    pub const BITS: u8 = 8;
    pub const ENUMERATED: u8 = 9;
    pub const DATE: u8 = 10;
    pub const TIME: u8 = 11;
    pub const OBJECT_ID: u8 = 12;
}

/// Constructed values nested deeper than this are refused.
const MAX_DEPTH: u32 = 16;
/// The most elements one property value may hold (an object list of a large device is some thousands).
pub const MAX_ELEMENTS: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Application,
    Context,
    Opening,
    Closing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub kind: Kind,
    pub number: u8,
    /// Content length; for an application Boolean it is the value itself.
    pub length: u32,
    /// Bytes of the header.
    pub size: usize,
}

#[derive(Debug, Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn rest(&self) -> &'a [u8] {
        &self.data[self.pos.min(self.data.len())..]
    }

    fn byte(&self, at: usize) -> Result<u8> {
        self.data.get(at).copied().ok_or_else(|| DecodeError::new("truncated tag"))
    }

    /// The next tag header without consuming it.
    pub fn peek(&self) -> Result<Header> {
        let mut at = self.pos;
        let first = self.byte(at)?;
        at += 1;
        let context = first & 0x08 != 0;
        let mut number = first >> 4;
        if number == 15 {
            number = self.byte(at)?;
            at += 1;
        }
        let lvt = first & 0x07;
        if context && lvt >= 6 {
            let kind = if lvt == 6 { Kind::Opening } else { Kind::Closing };
            return Ok(Header { kind, number, length: 0, size: at - self.pos });
        }
        let mut length = u32::from(lvt);
        if lvt == 5 && !(number == app::BOOLEAN && !context) {
            let n = self.byte(at)?;
            at += 1;
            length = match n {
                254 => {
                    let v = u16::from_be_bytes([self.byte(at)?, self.byte(at + 1)?]);
                    at += 2;
                    u32::from(v)
                }
                255 => {
                    let v = u32::from_be_bytes([
                        self.byte(at)?,
                        self.byte(at + 1)?,
                        self.byte(at + 2)?,
                        self.byte(at + 3)?,
                    ]);
                    at += 4;
                    v
                }
                n => u32::from(n),
            };
        }
        let kind = if context { Kind::Context } else { Kind::Application };
        Ok(Header { kind, number, length, size: at - self.pos })
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|e| *e <= self.data.len());
        let end = end.ok_or_else(|| DecodeError::new(format!("a value of {n} bytes runs past the end")))?;
        let out = &self.data[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    fn header(&mut self) -> Result<Header> {
        let h = self.peek()?;
        self.pos += h.size;
        Ok(h)
    }

    /// Is the next tag the opening tag `n`?
    pub fn at_opening(&self, n: u8) -> bool {
        self.peek().is_ok_and(|h| h.kind == Kind::Opening && h.number == n)
    }

    pub fn at_closing(&self, n: u8) -> bool {
        self.peek().is_ok_and(|h| h.kind == Kind::Closing && h.number == n)
    }

    pub fn at_context(&self, n: u8) -> bool {
        self.peek().is_ok_and(|h| h.kind == Kind::Context && h.number == n)
    }

    pub fn opening(&mut self, n: u8) -> Result<()> {
        let h = self.header()?;
        (h.kind == Kind::Opening && h.number == n)
            .then_some(())
            .ok_or_else(|| DecodeError::new(format!("expected the opening tag {n}")))
    }

    pub fn closing(&mut self, n: u8) -> Result<()> {
        let h = self.header()?;
        (h.kind == Kind::Closing && h.number == n)
            .then_some(())
            .ok_or_else(|| DecodeError::new(format!("expected the closing tag {n}")))
    }

    /// The content of the context tag `n`.
    pub fn context(&mut self, n: u8) -> Result<&'a [u8]> {
        let h = self.header()?;
        if h.kind != Kind::Context || h.number != n {
            return Err(DecodeError::new(format!("expected the context tag {n}")));
        }
        self.take(h.length as usize)
    }

    pub fn context_unsigned(&mut self, n: u8) -> Result<u64> {
        unsigned(self.context(n)?)
    }

    pub fn context_u32(&mut self, n: u8) -> Result<u32> {
        u32::try_from(self.context_unsigned(n)?).map_err(|_| DecodeError::new("number above 32 bits"))
    }

    pub fn context_object(&mut self, n: u8) -> Result<ObjectId> {
        object_id(self.context(n)?)
    }

    /// The next application tagged value.
    pub fn value(&mut self) -> Result<BacValue> {
        let h = self.header()?;
        if h.kind != Kind::Application {
            return Err(DecodeError::new("expected an application tag"));
        }
        if h.number == app::BOOLEAN {
            return Ok(BacValue::Boolean(h.length != 0));
        }
        let data = self.take(h.length as usize)?;
        decode_primitive(h.number, data)
    }

    pub fn app_unsigned(&mut self) -> Result<u64> {
        match self.value()? {
            BacValue::Unsigned(u) => Ok(u),
            v => Err(DecodeError::new(format!("expected an Unsigned, got {}", v.kind()))),
        }
    }

    pub fn app_enumerated(&mut self) -> Result<u32> {
        match self.value()? {
            BacValue::Enumerated(e) => Ok(e),
            v => Err(DecodeError::new(format!("expected an Enumerated, got {}", v.kind()))),
        }
    }

    pub fn app_object(&mut self) -> Result<ObjectId> {
        match self.value()? {
            BacValue::ObjectId(o) => Ok(o),
            v => Err(DecodeError::new(format!("expected an ObjectIdentifier, got {}", v.kind()))),
        }
    }

    /// Skip one element (a primitive, or a whole constructed one).
    fn skip(&mut self, depth: u32) -> Result<()> {
        let h = self.header()?;
        match h.kind {
            Kind::Application if h.number == app::BOOLEAN => Ok(()),
            Kind::Application | Kind::Context => self.take(h.length as usize).map(drop),
            Kind::Closing => Err(DecodeError::new("a closing tag without its opening tag")),
            Kind::Opening => {
                if depth >= MAX_DEPTH {
                    return Err(DecodeError::new("constructed values nested too deep"));
                }
                while !self.at_closing(h.number) {
                    self.skip(depth + 1)?;
                }
                self.closing(h.number)
            }
        }
    }

    /// The values between the opening tag `n` (consumed here) and its closing tag: application values as such,
    /// anything context tagged as [`BacValue::Constructed`].
    pub fn values(&mut self, n: u8) -> Result<Vec<BacValue>> {
        self.opening(n)?;
        let mut out = Vec::new();
        while !self.at_closing(n) {
            if out.len() >= MAX_ELEMENTS {
                return Err(DecodeError::new("too many elements in one value"));
            }
            if self.peek()?.kind == Kind::Application {
                out.push(self.value()?);
            } else {
                let from = self.pos;
                self.skip(0)?;
                out.push(BacValue::Constructed(self.data[from..self.pos].to_vec()));
            }
        }
        self.closing(n)?;
        Ok(out)
    }
}

pub fn unsigned(data: &[u8]) -> Result<u64> {
    if data.is_empty() || data.len() > 8 {
        return Err(DecodeError::new(format!("an unsigned of {} bytes", data.len())));
    }
    Ok(data.iter().fold(0u64, |v, b| (v << 8) | u64::from(*b)))
}

fn signed(data: &[u8]) -> Result<i64> {
    let u = unsigned(data)?;
    let shift = 64 - 8 * data.len() as u32;
    Ok(((u << shift) as i64) >> shift)
}

fn object_id(data: &[u8]) -> Result<ObjectId> {
    let b: [u8; 4] = data.try_into().map_err(|_| DecodeError::new("an object identifier is 4 bytes"))?;
    Ok(ObjectId::decode(u32::from_be_bytes(b)))
}

fn text(data: &[u8]) -> Result<String> {
    let (&charset, body) = data.split_first().ok_or_else(|| DecodeError::new("a string without a character set"))?;
    Ok(match charset {
        // UCS-4 and UCS-2, both big-endian
        3 => body
            .chunks(4)
            .map(|c| {
                let v = c.iter().fold(0u32, |v, b| (v << 8) | u32::from(*b));
                char::from_u32(v).unwrap_or('\u{FFFD}')
            })
            .collect(),
        4 => {
            let units = body.chunks(2).map(|c| c.iter().fold(0u16, |v, b| (v << 8) | u16::from(*b)));
            char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect()
        }
        5 => body.iter().map(|&b| char::from(b)).collect(),
        // 0 = UTF-8 (formerly ANSI X3.4); DBCS (1) and JIS (2) are read as far as they are ASCII
        _ => String::from_utf8_lossy(body).into_owned(),
    })
}

fn decode_primitive(number: u8, data: &[u8]) -> Result<BacValue> {
    let four = || -> Result<[u8; 4]> { data.try_into().map_err(|_| DecodeError::new("expected 4 bytes")) };
    Ok(match number {
        app::NULL => BacValue::Null,
        app::UNSIGNED => BacValue::Unsigned(unsigned(data)?),
        app::SIGNED => BacValue::Signed(signed(data)?),
        app::REAL => BacValue::Real(f32::from_be_bytes(four()?)),
        app::DOUBLE => {
            BacValue::Double(f64::from_be_bytes(data.try_into().map_err(|_| DecodeError::new("a double is 8 bytes"))?))
        }
        app::OCTETS => BacValue::Octets(data.to_vec()),
        app::TEXT => BacValue::Text(text(data)?),
        app::BITS => {
            let (&unused, body) = data.split_first().ok_or_else(|| DecodeError::new("an empty bit string"))?;
            if unused > 7 || (body.is_empty() && unused != 0) {
                return Err(DecodeError::new("a bit string with a wrong unused-bit count"));
            }
            BacValue::Bits(BitString { unused, data: body.to_vec() })
        }
        app::ENUMERATED => BacValue::Enumerated(
            u32::try_from(unsigned(data)?).map_err(|_| DecodeError::new("an enumeration above 32 bits"))?,
        ),
        app::DATE => BacValue::Date(four()?),
        app::TIME => BacValue::Time(four()?),
        app::OBJECT_ID => BacValue::ObjectId(object_id(data)?),
        n => return Err(DecodeError::new(format!("unknown application tag {n}"))),
    })
}

/// The shortest big-endian form of `v` (at least one byte).
fn unsigned_bytes(v: u64) -> Vec<u8> {
    let skip = (v.leading_zeros() / 8).min(7) as usize;
    v.to_be_bytes()[skip..].to_vec()
}

fn signed_bytes(v: i64) -> Vec<u8> {
    let b = v.to_be_bytes();
    let mut skip = 0;
    while skip < 7 && ((b[skip] == 0 && b[skip + 1] & 0x80 == 0) || (b[skip] == 0xFF && b[skip + 1] & 0x80 != 0)) {
        skip += 1;
    }
    b[skip..].to_vec()
}

#[derive(Debug, Default, Clone)]
pub struct Writer(pub Vec<u8>);

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    fn header(&mut self, number: u8, context: bool, length: usize) {
        let class = if context { 0x08 } else { 0 };
        let high = number.min(15) << 4;
        let low = if length < 5 { length as u8 } else { 5 };
        self.0.push(high | class | low);
        if number >= 15 {
            self.0.push(number);
        }
        if length >= 5 {
            if length < 254 {
                self.0.push(length as u8);
            } else if length <= usize::from(u16::MAX) {
                self.0.push(254);
                self.0.extend_from_slice(&(length as u16).to_be_bytes());
            } else {
                self.0.push(255);
                self.0.extend_from_slice(&(length as u32).to_be_bytes());
            }
        }
    }

    fn tagged(&mut self, number: u8, context: bool, data: &[u8]) {
        self.header(number, context, data.len());
        self.0.extend_from_slice(data);
    }

    pub fn opening(&mut self, n: u8) {
        if n < 15 {
            self.0.push((n << 4) | 0x0E);
        } else {
            self.0.extend_from_slice(&[0xFE, n]);
        }
    }

    pub fn closing(&mut self, n: u8) {
        if n < 15 {
            self.0.push((n << 4) | 0x0F);
        } else {
            self.0.extend_from_slice(&[0xFF, n]);
        }
    }

    pub fn context(&mut self, n: u8, data: &[u8]) {
        self.tagged(n, true, data);
    }

    pub fn context_unsigned(&mut self, n: u8, v: u64) {
        self.tagged(n, true, &unsigned_bytes(v));
    }

    pub fn context_object(&mut self, n: u8, o: ObjectId) {
        self.tagged(n, true, &o.encode().to_be_bytes());
    }

    pub fn context_bool(&mut self, n: u8, v: bool) {
        self.tagged(n, true, &[u8::from(v)]);
    }

    /// One application tagged value (a `Constructed` one is copied as it is).
    pub fn value(&mut self, v: &BacValue) {
        match v {
            BacValue::Null => self.header(app::NULL, false, 0),
            BacValue::Boolean(b) => self.0.push((app::BOOLEAN << 4) | u8::from(*b)),
            BacValue::Unsigned(u) => self.tagged(app::UNSIGNED, false, &unsigned_bytes(*u)),
            BacValue::Signed(i) => self.tagged(app::SIGNED, false, &signed_bytes(*i)),
            BacValue::Real(f) => self.tagged(app::REAL, false, &f.to_be_bytes()),
            BacValue::Double(f) => self.tagged(app::DOUBLE, false, &f.to_be_bytes()),
            BacValue::Octets(b) => self.tagged(app::OCTETS, false, b),
            BacValue::Text(s) => {
                let mut data = vec![0u8];
                data.extend_from_slice(s.as_bytes());
                self.tagged(app::TEXT, false, &data);
            }
            BacValue::Bits(b) => {
                let mut data = vec![b.unused];
                data.extend_from_slice(&b.data);
                self.tagged(app::BITS, false, &data);
            }
            BacValue::Enumerated(e) => self.tagged(app::ENUMERATED, false, &unsigned_bytes(u64::from(*e))),
            BacValue::Date(d) => self.tagged(app::DATE, false, d),
            BacValue::Time(t) => self.tagged(app::TIME, false, t),
            BacValue::ObjectId(o) => self.tagged(app::OBJECT_ID, false, &o.encode().to_be_bytes()),
            BacValue::Constructed(raw) => self.0.extend_from_slice(raw),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(v: BacValue) {
        let mut w = Writer::new();
        w.value(&v);
        let mut r = Reader::new(&w.0);
        assert_eq!(r.value().unwrap(), v, "{:02x?}", w.0);
        assert!(r.is_empty(), "{:02x?}", w.0);
    }

    #[test]
    fn every_application_value_survives_a_round_trip() {
        round(BacValue::Null);
        round(BacValue::Boolean(true));
        round(BacValue::Boolean(false));
        for u in [0, 1, 255, 256, 65_535, 65_536, u64::from(u32::MAX), u64::MAX] {
            round(BacValue::Unsigned(u));
        }
        for i in [0, 1, -1, 127, 128, -128, -129, 32_767, -32_768, i64::MAX, i64::MIN] {
            round(BacValue::Signed(i));
        }
        round(BacValue::Real(72.3));
        round(BacValue::Double(-1.5e300));
        round(BacValue::Octets(vec![1, 2, 3]));
        round(BacValue::Text("Zone 3 °C".into()));
        round(BacValue::Text(String::new()));
        round(BacValue::Text("x".repeat(300)));
        round(BacValue::Text("y".repeat(70_000)));
        round(BacValue::Bits(BitString::from_bools(&[false, true, false, true])));
        round(BacValue::Enumerated(95));
        round(BacValue::Date([124, 12, 3, 2]));
        round(BacValue::Time([13, 30, 59, 0]));
        round(BacValue::ObjectId(ObjectId::new(1023, 4_194_303)));
    }

    #[test]
    fn signed_numbers_take_the_shortest_form() {
        for (v, n) in [(0i64, 1), (127, 1), (128, 2), (-1, 1), (-128, 1), (-129, 2)] {
            assert_eq!(signed_bytes(v).len(), n, "{v}");
        }
    }

    #[test]
    fn character_sets_are_read() {
        let ucs2 = [0x75, 5, 4, 0x00, 0x41, 0x00, 0xB0];
        assert_eq!(Reader::new(&ucs2).value().unwrap(), BacValue::Text("A°".into()));
        let latin1 = [0x73, 5, 0xB0, 0x43];
        assert_eq!(Reader::new(&latin1).value().unwrap(), BacValue::Text("°C".into()));
    }

    #[test]
    fn constructed_values_are_kept_whole_and_nesting_is_bounded() {
        let mut w = Writer::new();
        w.opening(3);
        w.value(&BacValue::Unsigned(1));
        w.opening(0);
        w.context_unsigned(1, 7);
        w.closing(0);
        w.context_unsigned(2, 5);
        w.closing(3);
        let got = Reader::new(&w.0).values(3).unwrap();
        assert_eq!(got.len(), 3);
        assert!(matches!(&got[1], BacValue::Constructed(b) if b == &[0x0E, 0x19, 0x07, 0x0F]));
        let deep: Vec<u8> = std::iter::once(0x3E).chain(std::iter::repeat_n(0x0E, 100)).collect();
        assert!(Reader::new(&deep).values(3).is_err());
    }

    /// Random and truncated input never panics.
    #[test]
    fn garbage_never_panics() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..20_000 {
            let len = (next() % 40) as usize;
            let data: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            let mut r = Reader::new(&data);
            while !r.is_empty() && r.value().is_ok() {}
            let mut r = Reader::new(&data);
            if let Ok(h) = r.peek() {
                let _ = r.values(h.number);
                let _ = r.context(h.number);
            }
        }
    }
}
