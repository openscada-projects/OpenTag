//! The primitive (application tagged) values of BACnet, and the object identifier.

/// An object identifier: a 10-bit object type and a 22-bit instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectId {
    pub object_type: u16,
    pub instance: u32,
}

/// The largest object type number (10 bits).
pub const MAX_OBJECT_TYPE: u16 = 1023;
/// The largest instance number (22 bits). In a ReadProperty of the Device object it means "yourself".
pub const MAX_INSTANCE: u32 = 4_194_303;

impl ObjectId {
    pub fn new(object_type: u16, instance: u32) -> Self {
        Self { object_type, instance }
    }

    pub fn device(instance: u32) -> Self {
        Self::new(crate::names::DEVICE, instance)
    }

    pub fn encode(self) -> u32 {
        (u32::from(self.object_type & MAX_OBJECT_TYPE) << 22) | (self.instance & MAX_INSTANCE)
    }

    pub fn decode(raw: u32) -> Self {
        Self { object_type: (raw >> 22) as u16, instance: raw & MAX_INSTANCE }
    }

    /// `AI:1`, or `300:7` for a type without a short name.
    pub fn label(self) -> String {
        match crate::names::object_short(self.object_type) {
            Some(s) => format!("{s}:{}", self.instance),
            None => format!("{}:{}", self.object_type, self.instance),
        }
    }
}

/// A bit string: bit 0 is the most significant bit of the first octet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitString {
    /// Unused bits at the end of the last octet (0..7).
    pub unused: u8,
    pub data: Vec<u8>,
}

impl BitString {
    pub fn from_bools(bits: &[bool]) -> Self {
        let mut data = vec![0u8; bits.len().div_ceil(8)];
        for (i, b) in bits.iter().enumerate() {
            if *b {
                data[i / 8] |= 0x80 >> (i % 8);
            }
        }
        Self { unused: (data.len() * 8 - bits.len()) as u8, data }
    }

    pub fn len(&self) -> usize {
        (self.data.len() * 8).saturating_sub(usize::from(self.unused))
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, bit: usize) -> bool {
        bit < self.len() && self.data[bit / 8] & (0x80 >> (bit % 8)) != 0
    }

    /// Bit `i` of the string at bit `i` of the number; `None` when the string has more than 64 bits.
    pub fn mask(&self) -> Option<u64> {
        (self.len() <= 64).then(|| (0..self.len()).filter(|&i| self.get(i)).fold(0u64, |m, i| m | (1 << i)))
    }

    /// `1010`, bit 0 first.
    pub fn text(&self) -> String {
        (0..self.len()).map(|i| if self.get(i) { '1' } else { '0' }).collect()
    }
}

/// One application tagged value, or the raw bytes of something constructed.
#[derive(Debug, Clone, PartialEq)]
pub enum BacValue {
    Null,
    Boolean(bool),
    Unsigned(u64),
    Signed(i64),
    Real(f32),
    Double(f64),
    Octets(Vec<u8>),
    Text(String),
    Bits(BitString),
    Enumerated(u32),
    /// year-1900, month, day, weekday; 255 = unspecified
    Date([u8; 4]),
    /// hour, minute, second, hundredths; 255 = unspecified
    Time([u8; 4]),
    ObjectId(ObjectId),
    /// A context tagged (constructed) element: its encoded bytes. The read subset does not interpret it.
    Constructed(Vec<u8>),
}

impl BacValue {
    /// The name of the kind, for error texts.
    pub fn kind(&self) -> &'static str {
        match self {
            BacValue::Null => "Null",
            BacValue::Boolean(_) => "Boolean",
            BacValue::Unsigned(_) => "Unsigned",
            BacValue::Signed(_) => "Signed",
            BacValue::Real(_) => "Real",
            BacValue::Double(_) => "Double",
            BacValue::Octets(_) => "OctetString",
            BacValue::Text(_) => "CharacterString",
            BacValue::Bits(_) => "BitString",
            BacValue::Enumerated(_) => "Enumerated",
            BacValue::Date(_) => "Date",
            BacValue::Time(_) => "Time",
            BacValue::ObjectId(_) => "ObjectIdentifier",
            BacValue::Constructed(_) => "a constructed value",
        }
    }

    pub fn as_unsigned(&self) -> Option<u64> {
        match self {
            BacValue::Unsigned(u) => Some(*u),
            BacValue::Enumerated(e) => Some(u64::from(*e)),
            BacValue::Signed(i) => u64::try_from(*i).ok(),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            BacValue::Text(s) => Some(s),
            _ => None,
        }
    }
}
