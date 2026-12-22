//! Transport function: one header byte per segment (FIN 0x80, FIR 0x40, a six-bit sequence) and at most 249 bytes
//! of application data, so that a segment fits one link frame.

use std::fmt;

use crate::link::MAX_USER_DATA;

pub const FIN: u8 = 0x80;
pub const FIR: u8 = 0x40;
const SEQ: u8 = 0x3F;
pub const MAX_SEGMENT_DATA: usize = MAX_USER_DATA - 1;

/// Cut one application fragment into segments, numbering them from `*seq` (which moves on).
pub fn segment(fragment: &[u8], seq: &mut u8) -> Vec<Vec<u8>> {
    let chunks: Vec<&[u8]> =
        if fragment.is_empty() { vec![&[][..]] } else { fragment.chunks(MAX_SEGMENT_DATA).collect() };
    let last = chunks.len() - 1;
    chunks
        .into_iter()
        .enumerate()
        .map(|(i, chunk)| {
            let mut header = *seq & SEQ;
            *seq = (*seq + 1) & SEQ;
            if i == 0 {
                header |= FIR;
            }
            if i == last {
                header |= FIN;
            }
            let mut out = Vec::with_capacity(1 + chunk.len());
            out.push(header);
            out.extend_from_slice(chunk);
            out
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportError {
    Empty,
    /// A segment is missing: the fragment being built is dropped.
    Sequence {
        expected: u8,
        got: u8,
    },
    /// The fragment is larger than the receiver accepts.
    TooBig {
        limit: usize,
    },
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportError::Empty => write!(f, "an empty transport segment"),
            TransportError::Sequence { expected, got } => {
                write!(f, "transport sequence {got} where {expected} was due: a segment is missing")
            }
            TransportError::TooBig { limit } => write!(f, "an application fragment larger than {limit} bytes"),
        }
    }
}

impl std::error::Error for TransportError {}

/// Puts fragments back together. One per source address.
#[derive(Debug)]
pub struct Reassembler {
    limit: usize,
    data: Vec<u8>,
    /// Sequence of the last accepted segment while a fragment is open.
    last: Option<u8>,
}

impl Reassembler {
    pub fn new(limit: usize) -> Self {
        Self { limit, data: Vec::new(), last: None }
    }

    pub fn reset(&mut self) {
        self.data.clear();
        self.last = None;
    }

    /// Add one segment; `Some` when it completes a fragment. A first segment always starts afresh, a repeated
    /// segment is dropped, and a segment without a first one is ignored.
    pub fn push(&mut self, segment: &[u8]) -> Result<Option<Vec<u8>>, TransportError> {
        let Some((&header, data)) = segment.split_first() else { return Err(TransportError::Empty) };
        let seq = header & SEQ;
        if header & FIR != 0 {
            self.data.clear();
        } else {
            let Some(last) = self.last else { return Ok(None) };
            if seq == last {
                return Ok(None);
            }
            let expected = (last + 1) & SEQ;
            if seq != expected {
                self.reset();
                return Err(TransportError::Sequence { expected, got: seq });
            }
        }
        if self.data.len() + data.len() > self.limit {
            self.reset();
            return Err(TransportError::TooBig { limit: self.limit });
        }
        self.data.extend_from_slice(data);
        if header & FIN != 0 {
            self.last = None;
            Ok(Some(std::mem::take(&mut self.data)))
        } else {
            self.last = Some(seq);
            Ok(None)
        }
    }
}
