//! Typed view of `Device.params` for melsec_mc (docs/driver_params.md). The error texts of the names and the numbers are its
//! own, not the shared ones: the conformance vectors have them.

use std::ops::RangeInclusive;

use serde_json::{Map, Value as Json};

use opentag_core::dtypes::NonNormal;
use opentag_core::params::Params;

pub const PLC_TYPES: [&str; 5] = ["Q", "L", "QnA", "iQ-L", "iQ-R"];
pub const PROTOCOLS: [&str; 2] = ["tcp", "udp"];
pub const FRAMES: [&str; 1] = ["3E"];

/// MC 3E per-request limit: batch read in word units.
pub const MAX_WORDS: usize = 960;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McParams {
    pub plc_type: &'static str,
    pub protocol: &'static str,
    pub first_word_low: bool,
    pub frame: &'static str,
    pub max_words: usize,
    pub max_gap: usize,
    pub nonnormal_float: NonNormal,
    pub network: u8,
    pub pc: u8,
    pub dest_moduleio: u16,
    pub dest_modulesta: u8,
}

impl Default for McParams {
    fn default() -> Self {
        Self {
            plc_type: "Q",
            protocol: "tcp",
            first_word_low: true,
            frame: "3E",
            max_words: MAX_WORDS,
            max_gap: 16,
            nonnormal_float: NonNormal::Zero,
            network: 0,
            pc: 0xFF,
            dest_moduleio: 0x3FF,
            dest_modulesta: 0,
        }
    }
}

/// One of `names`, spelled as there.
fn name(p: &Params, key: &str, names: &[&'static str]) -> Result<Option<&'static str>, String> {
    let Some(v) = p.get(key) else { return Ok(None) };
    let found = names.iter().find(|n| v.as_str() == Some(n));
    found.map(|n| Some(*n)).ok_or_else(|| {
        let comma = if names.len() == 1 { "," } else { "" };
        p.bad(key, format!("expected one of ('{}'{comma})", names.join("', '")))
    })
}

fn number<T: TryFrom<i64>>(p: &Params, key: &str, range: RangeInclusive<i64>) -> Result<Option<T>, String> {
    let Some(v) = p.get(key) else { return Ok(None) };
    let found = v.as_i64().filter(|n| range.contains(n)).and_then(|n| T::try_from(n).ok());
    found.map(Some).ok_or_else(|| p.bad(key, format!("expected an integer {}..{}", range.start(), range.end())))
}

impl McParams {
    pub fn from_map(params: &Map<String, Json>) -> Result<Self, String> {
        let p = Params::new("melsec_mc", params);
        let d = Self::default();
        Ok(Self {
            plc_type: name(&p, "plc_type", &PLC_TYPES)?.unwrap_or(d.plc_type),
            protocol: name(&p, "protocol", &PROTOCOLS)?.unwrap_or(d.protocol),
            first_word_low: p.flag("first_word_low", d.first_word_low)?,
            frame: name(&p, "frame", &FRAMES)?.unwrap_or(d.frame),
            max_words: number(&p, "max_words", 1..=MAX_WORDS as i64)?.unwrap_or(d.max_words),
            max_gap: number(&p, "max_gap", 0..=1_000_000)?.unwrap_or(d.max_gap),
            nonnormal_float: p.nonnormal_float()?,
            network: number(&p, "network", 0..=0xFF)?.unwrap_or(d.network),
            pc: number(&p, "pc", 0..=0xFF)?.unwrap_or(d.pc),
            dest_moduleio: number(&p, "dest_moduleio", 0..=0xFFFF)?.unwrap_or(d.dest_moduleio),
            dest_modulesta: number(&p, "dest_modulesta", 0..=0xFF)?.unwrap_or(d.dest_modulesta),
        })
    }

    /// iQ-R: 4-byte device numbers, 2-byte device codes, subcommand 0002.
    pub fn iqr(&self) -> bool {
        self.plc_type == "iQ-R"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(v: Json) -> Result<McParams, String> {
        McParams::from_map(v.as_object().unwrap())
    }

    #[test]
    fn defaults_and_lenient_forms() {
        assert_eq!(p(json!({})).unwrap(), McParams::default());
        assert!(!p(json!({"first_word_low": 0})).unwrap().first_word_low);
        assert_eq!(p(json!({"unknown_key": 1, "plc_type": null})).unwrap().plc_type, "Q");
    }

    #[test]
    fn refused_with_the_python_text() {
        assert_eq!(
            p(json!({"plc_type": "A"})).unwrap_err(),
            "melsec_mc param plc_type='A': expected one of ('Q', 'L', 'QnA', 'iQ-L', 'iQ-R')"
        );
        assert_eq!(p(json!({"frame": "4E"})).unwrap_err(), "melsec_mc param frame='4E': expected one of ('3E',)");
        assert_eq!(
            p(json!({"max_words": 961})).unwrap_err(),
            "melsec_mc param max_words=961: expected an integer 1..960"
        );
        assert_eq!(
            p(json!({"max_words": true})).unwrap_err(),
            "melsec_mc param max_words=True: expected an integer 1..960"
        );
        assert_eq!(
            p(json!({"first_word_low": "yes"})).unwrap_err(),
            "melsec_mc param first_word_low='yes': expected true or false"
        );
    }
}
