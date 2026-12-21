//! CP24Time2a (3 octets) and CP56Time2a (7 octets).

/// CP56Time2a. `year` is 0..=99 (2000..=2099). Local time of the station unless it says otherwise: the standard does
/// not say, so the driver has a `time_zone` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cp56 {
    /// Milliseconds within the minute, 0..=59999.
    pub millis: u16,
    pub minute: u8,
    /// IV: the time is invalid.
    pub invalid: bool,
    pub hour: u8,
    /// SU: summer time.
    pub summer: bool,
    pub day: u8,
    /// 0 = not used, 1 = Monday .. 7 = Sunday.
    pub weekday: u8,
    pub month: u8,
    pub year: u8,
}

/// CP24Time2a: minute and milliseconds only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cp24 {
    pub millis: u16,
    pub minute: u8,
    pub invalid: bool,
}

impl Cp24 {
    pub const LEN: usize = 3;

    pub fn decode(b: &[u8]) -> Option<Self> {
        let b = b.get(..Self::LEN)?;
        Some(Self { millis: u16::from_le_bytes([b[0], b[1]]), minute: b[2] & 0x3F, invalid: b[2] & 0x80 != 0 })
    }

    pub fn encode(&self) -> [u8; 3] {
        let ms = self.millis.to_le_bytes();
        [ms[0], ms[1], (self.minute & 0x3F) | if self.invalid { 0x80 } else { 0 }]
    }
}

impl Cp56 {
    pub const LEN: usize = 7;

    pub fn decode(b: &[u8]) -> Option<Self> {
        let b = b.get(..Self::LEN)?;
        Some(Self {
            millis: u16::from_le_bytes([b[0], b[1]]),
            minute: b[2] & 0x3F,
            invalid: b[2] & 0x80 != 0,
            hour: b[3] & 0x1F,
            summer: b[3] & 0x80 != 0,
            day: b[4] & 0x1F,
            weekday: b[4] >> 5,
            month: b[5] & 0x0F,
            year: b[6] & 0x7F,
        })
    }

    pub fn encode(&self) -> [u8; 7] {
        let ms = self.millis.to_le_bytes();
        [
            ms[0],
            ms[1],
            (self.minute & 0x3F) | if self.invalid { 0x80 } else { 0 },
            (self.hour & 0x1F) | if self.summer { 0x80 } else { 0 },
            (self.day & 0x1F) | (self.weekday << 5),
            self.month & 0x0F,
            self.year & 0x7F,
        ]
    }

    /// The fields are inside their calendar ranges (a decoder cannot tell a valid time from a garbled one otherwise).
    pub fn is_plausible(&self) -> bool {
        self.millis < 60_000
            && self.minute < 60
            && self.hour < 24
            && (1..=31).contains(&self.day)
            && (1..=12).contains(&self.month)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cp56_round_trip() {
        let t = Cp56 {
            millis: 59_999,
            minute: 59,
            invalid: true,
            hour: 23,
            summer: true,
            day: 31,
            weekday: 7,
            month: 12,
            year: 99,
        };
        assert_eq!(Cp56::decode(&t.encode()), Some(t));
        assert!(t.is_plausible());
    }

    #[test]
    fn cp24_round_trip_and_short_input() {
        let t = Cp24 { millis: 1234, minute: 7, invalid: false };
        assert_eq!(Cp24::decode(&t.encode()), Some(t));
        assert_eq!(Cp24::decode(&[1, 2]), None);
        assert_eq!(Cp56::decode(&[0; 6]), None);
    }

    #[test]
    fn implausible_fields() {
        let mut t = Cp56::decode(&[0, 0, 0, 0, 1, 1, 0]).unwrap();
        assert!(t.is_plausible());
        t.month = 13;
        assert!(!t.is_plausible());
    }
}
