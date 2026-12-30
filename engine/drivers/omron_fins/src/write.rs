//! The Omron FINS write path (RFC 0002 phase 3, `writes` feature only): MEMORY AREA WRITE, command 0102. The frame is built
//! from a [`WriteFrame`] the pipeline approved, from the address it carries (parsed again here), and the connection lets
//! only these frames through its write door (`Conn::request_write`).
//!
//! | Tag | Request |
//! |---|---|
//! | `W`, `H0` to `H511`, `D`, `E<bank>:<word>`, dtype int16, uint16 | 0102 with the word code of the area, 1 item |
//! | the same, dtype int32, uint32, float32 | 0102 with the word code, 2 items, in the tag's word order (`first_word_low`) |
//! | a bit of one of these (`W10.05`), dtype bool | 0102 with the **bit** code of the area, 1 item: the CPU sets that bit, there is no read-modify-write |
//! | `CIO` | refused: the inputs and outputs of the I/O units are in it |
//! | `E<word>` (current bank) | refused: the program selects the bank, so the value could land in another one than the one that was read |
//! | `H512` and above, `D20000` to `D32099` | refused: function block memory, and the settings of the units |
//! | `A`, `T`, `C`, `TS`, `CS`, `TK`, `IR`, `DR` | refused: system words, timers, counters, flags and registers |
//! | 64-bit types, BCD, strings, arrays | refused |
//!
//! One attempt, never retried. No answer, a lost connection or an unusable reply after the request went out is `Unknown`:
//! the socket is closed and the read-back decides. An end code with which the CPU says that it did not take the write is
//! `Rejected`; one that comes from the network in between ([`end_code_is_refusal`]) says nothing about the CPU and is
//! `Unknown` too.

use std::time::Instant;

use async_trait::async_trait;
use opentag_core::config::{DType, Tag};
use opentag_core::value::Value;
use opentag_core::writes::{WriteFrame, WriteOutcome, Writer};
use tracing::debug;

use crate::address::{parse_fins_address, Area, FinsAddress, Kind};
use crate::conn::ConnError;
use crate::params::FinsParams;
use crate::wire::{end_code_text, header, Route, HEADER_LEN};
use crate::FinsDriver;

/// MEMORY AREA WRITE, the only command of the write door.
pub const CMD_WRITE: u16 = 0x0102;
/// The word and the bit codes a write may name: W, H, D and the numbered EM banks (0 to F, 10 to 18 hex).
const WORD_CODES: [std::ops::RangeInclusive<u8>; 4] = [0xB1..=0xB2, 0x82..=0x82, 0xA0..=0xAF, 0x60..=0x68];
const BIT_CODES: [std::ops::RangeInclusive<u8>; 4] = [0x31..=0x32, 0x02..=0x02, 0x20..=0x2F, 0xE0..=0xE8];
/// From here on the holding area belongs to the function blocks.
const FIRST_FUNCTION_BLOCK_WORD: u32 = 512;
/// The settings of the special I/O units, the CPU bus units and the inner boards.
const UNIT_SETTINGS: std::ops::RangeInclusive<u32> = 20_000..=32_099;

/// What goes on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinsWrite {
    /// `words` from this word of the area with this word code.
    Words { code: u8, address: u16, words: Vec<u16> },
    /// One bit, with the bit code of the area.
    Bit { code: u8, address: u16, bit: u8, on: bool },
}

fn check(a: &FinsAddress, dtype: DType) -> Result<(), String> {
    match a.area {
        Area::W | Area::H | Area::D | Area::Em(_) => {}
        Area::Cio => return Err("CIO is read-only: the inputs and outputs of the I/O units are in it; a write may name W, H, D or a numbered EM bank (E00:100)".into()),
        Area::E => return Err("E without a bank is read-only: the program selects the bank, so the write could land in another one than the one that was read; name the bank (E00:100)".into()),
        other => return Err(format!("{} is read-only: a write may name W, H, D or a numbered EM bank only", other.name())),
    }
    if !a.dims.is_empty() {
        return Err("an array is not writable (RFC 0002 §4)".into());
    }
    if a.bcd || matches!(dtype, DType::Bcd16 | DType::Bcd32) {
        return Err("BCD is not writable over FINS in phase 3".into());
    }
    match (a.kind, dtype) {
        (Kind::Bit, DType::Bool) => {}
        (Kind::Bit, other) => return Err(format!("one bit is written with dtype bool, not {}", other.as_str())),
        (Kind::Word, DType::Int16 | DType::Uint16 | DType::Int32 | DType::Uint32 | DType::Float32) => {}
        (Kind::String, _) => return Err("a string is not writable over FINS in phase 3".into()),
        (_, other) => return Err(format!("{} is not writable over FINS in phase 3", other.as_str())),
    }
    let last = a.word + a.words(Some(dtype)) - 1;
    if a.area == Area::H && last >= FIRST_FUNCTION_BLOCK_WORD {
        return Err(format!("H{last} is read-only: from H{FIRST_FUNCTION_BLOCK_WORD} on the holding area is the memory of the function blocks"));
    }
    if a.area == Area::D && a.word <= *UNIT_SETTINGS.end() && last >= *UNIT_SETTINGS.start() {
        return Err(format!(
            "D{last} is read-only: D{} to D{} are the settings of the special I/O units, CPU bus units and inner boards",
            UNIT_SETTINGS.start(),
            UNIT_SETTINGS.end()
        ));
    }
    Ok(())
}

/// Why this tag's address cannot be written, or `None`. Pure; the pipeline asks it before anything else.
pub fn address_refusal(address: &str, dtype: DType, model: &str) -> Option<String> {
    match parse_fins_address(address, Some(dtype), model) {
        Ok(a) => check(&a, dtype).err(),
        Err(e) => Some(e.message),
    }
}

/// The request for one approved value. Pure: the inverse of `decode_range` for the scalar types that are written.
pub fn plan_write(address: &str, dtype: DType, raw: &Value, p: &FinsParams) -> Result<FinsWrite, String> {
    let a = parse_fins_address(address, Some(dtype), p.model).map_err(|e| e.message)?;
    check(&a, dtype)?;
    let (code, address) = a.codes();
    if let Some(bit) = a.bit {
        let Value::Bool(on) = raw else { return Err("a bit takes true or false".into()) };
        return Ok(FinsWrite::Bit { code, address, bit, on: *on });
    }
    let n = raw.as_f64().ok_or("a word takes a number")?;
    if dtype != DType::Float32 && !(n.is_finite() && n.fract() == 0.0) {
        return Err(format!("{n} is not a whole number"));
    }
    let too_big = |_| format!("{n} does not fit {}", dtype.as_str());
    let double = |u: u32| {
        let (high, low) = ((u >> 16) as u16, u as u16);
        if p.first_word_low {
            vec![low, high]
        } else {
            vec![high, low]
        }
    };
    let words = match dtype {
        DType::Int16 => vec![i16::try_from(n as i64).map_err(too_big)? as u16],
        DType::Uint16 => vec![u16::try_from(n as i64).map_err(too_big)?],
        DType::Int32 => double(i32::try_from(n as i64).map_err(too_big)? as u32),
        DType::Uint32 => double(u32::try_from(n as i64).map_err(too_big)?),
        DType::Float32 if (n as f32).is_finite() => double((n as f32).to_bits()),
        DType::Float32 => return Err(format!("{n} does not fit float32")),
        other => return Err(format!("{} is not writable over FINS in phase 3", other.as_str())),
    };
    Ok(FinsWrite::Words { code, address, words })
}

/// The FINS command frame of a planned write.
pub fn build_frame(route: &Route, sid: u8, w: &FinsWrite) -> Vec<u8> {
    let mut out = header(route, sid, CMD_WRITE);
    let (code, address, bit, items, data) = match w {
        FinsWrite::Words { code, address, words } => {
            (*code, *address, 0, words.len() as u16, words.iter().flat_map(|w| w.to_be_bytes()).collect())
        }
        FinsWrite::Bit { code, address, bit, on } => (*code, *address, *bit, 1, vec![u8::from(*on)]),
    };
    out.push(code);
    out.extend_from_slice(&address.to_be_bytes());
    out.push(bit);
    out.extend_from_slice(&items.to_be_bytes());
    out.extend(data);
    out
}

/// `None` when `frame` is a write the driver may send, else why it is refused: a command that wants a response, 0102, a code
/// of an area that may be written, and one or two words, or one bit, with the data length that matches. This is the
/// allow-list of the write door; the read door refuses all of it.
pub fn check_write_frame(frame: &[u8]) -> Option<String> {
    // the header, the command code, then area code, word (2), bit, items (2)
    let Some((head, data)) = frame.split_at_checked(HEADER_LEN + 8) else {
        return Some("too short for a FINS write".into());
    };
    if head[0] != 0x80 {
        return Some(format!("ICF {:#04x} is not that of a command that wants a response", head[0]));
    }
    let command = u16::from_be_bytes([head[10], head[11]]);
    if command != CMD_WRITE {
        return Some(format!("FINS command {command:04X} is not the one the driver writes with (0102)"));
    }
    let (code, bit, items) = (head[12], head[15], usize::from(u16::from_be_bytes([head[16], head[17]])));
    let ok = if BIT_CODES.iter().any(|r| r.contains(&code)) {
        bit <= 15 && items == 1 && matches!(data, [0 | 1])
    } else if WORD_CODES.iter().any(|r| r.contains(&code)) {
        bit == 0 && (1..=2).contains(&items) && data.len() == items * 2
    } else {
        return Some(format!("area code {code:#04x} is not one the driver writes to"));
    };
    (!ok).then(|| {
        format!(
            "a write of {items} items with {} data bytes is not one the driver sends (one or two words, or one bit)",
            data.len()
        )
    })
}

/// Whether a masked end code says that the CPU did not take the write. The others (the network, a relay, a unit that is
/// busy or did not answer, an aborted service) may come after the CPU had the command.
pub fn end_code_is_refusal(end: u16) -> bool {
    matches!(end >> 8, 0x04 | 0x10 | 0x11 | 0x20..=0x23 | 0x26 | 0x30)
}

#[async_trait]
impl Writer for FinsDriver {
    fn refusal(&self, tag: &Tag) -> Option<String> {
        address_refusal(&tag.address, tag.dtype, self.params.model)
    }

    async fn write(&mut self, frame: &WriteFrame) -> WriteOutcome {
        let plan = match plan_write(frame.address(), frame.dtype(), frame.raw(), &self.params) {
            Ok(p) => p,
            Err(reason) => return WriteOutcome::NotSent { reason },
        };
        let (where_, timeout, ms) = (self.where_(), self.timeout(), self.device.timeout_ms);
        let Some(conn) = self.conn.as_mut() else {
            return WriteOutcome::NotSent { reason: format!("{where_}: not connected") };
        };
        let started = Instant::now();
        let result = conn.request_write(&plan, timeout).await;
        let took = (started.elapsed().as_secs_f64() * 10_000.0).round() / 10.0;
        // From here the request may be on the wire: what is not an answer of the CPU is "unknown". The socket is closed
        // then, so that an answer that comes late reaches nobody.
        let why = match result {
            Err(ConnError::ReadOnly(why)) => {
                // not reachable: the frame is built here, and the door refused it before the socket
                return WriteOutcome::NotSent { reason: format!("{where_}: refused by the write guard: {why}") };
            }
            Ok((0, _, data)) if data.is_empty() => {
                debug!(device = %self.device.id, result = "ok", ms = took, "omron_fins.write");
                return WriteOutcome::Written { wire: "FINS 0102 ok".into() };
            }
            Ok((end, _, _)) if end_code_is_refusal(end) => {
                debug!(device = %self.device.id, result = "end_code", code = end, ms = took, "omron_fins.write");
                return WriteOutcome::Rejected { wire: end_code_text(end) };
            }
            Ok((0, _, data)) => format!("the write was answered with {} unexpected data bytes", data.len()),
            Ok((end, _, _)) => {
                format!(
                    "{}: this is not an answer of the CPU, the write may or may not have happened",
                    end_code_text(end)
                )
            }
            Err(ConnError::Timeout) => format!("no reply within {ms} ms; the write may or may not have happened"),
            Err(ConnError::Lost(e)) => format!("connection lost after sending ({e})"),
            Err(ConnError::Bad(e)) => format!("unusable reply ({e})"),
        };
        debug!(device = %self.device.id, result = "unknown", reason = %why, ms = took, "omron_fins.write");
        self.disconnect();
        WriteOutcome::Unknown { reason: format!("{where_}: {why}; the socket was closed") }
    }
}
