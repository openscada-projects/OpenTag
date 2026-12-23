//! Browse: the points the outstation reported in its integrity poll, grouped by point type, so that tags can be
//! generated from them. Pure over the [`Station`].

use opentag_core::config::DType;
use opentag_core::driver::{BrowseNode, BrowseRequest, BrowseResult, BrowseSink, BROWSE_MAX_DEPTH};
use opentag_dnp3::response::{PointKind, PointValue};

use crate::address::{prefix, title, KINDS};
use crate::station::{quality_of, Point, Station};

/// The data type a new tag for this point starts with: what the outstation's static variation holds.
pub fn dtype_of(kind: PointKind, point: &Point) -> DType {
    match kind {
        PointKind::BinaryInput | PointKind::BinaryOutput => DType::Bool,
        PointKind::DoubleBitInput => DType::Uint16,
        PointKind::Counter | PointKind::FrozenCounter => DType::Uint32,
        PointKind::AnalogInput | PointKind::AnalogOutput => match (point.group, point.variation) {
            (30, 1 | 3) | (40, 1) => DType::Int32,
            (30, 2 | 4) | (40, 2) => DType::Int16,
            (30, 6) | (40, 4) => DType::Float64,
            (30, 5) | (40, 3) => DType::Float32,
            // known from events only
            _ => match point.value {
                PointValue::Float(_) => DType::Float64,
                _ => DType::Int32,
            },
        },
    }
}

fn node(kind: PointKind, index: u16, point: &Point) -> BrowseNode {
    let address = format!("{}:{index}", prefix(kind));
    let mut n = BrowseNode::tag(
        address.clone(),
        Some(prefix(kind).to_string()),
        format!("{}{index}", prefix(kind)),
        address,
        Some(dtype_of(kind, point)),
    );
    let now = match point.value {
        PointValue::Binary(b) => b.to_string(),
        PointValue::DoubleBit(s) => format!("state {s}"),
        PointValue::Count(c) => c.to_string(),
        PointValue::Int(i) => i.to_string(),
        PointValue::Float(x) => x.to_string(),
    };
    n.description =
        Some(format!("g{}v{}, now {now} ({})", point.group, point.variation, quality_of(kind, point.flags)));
    n
}

pub fn browse(station: &Station, request: &BrowseRequest) -> Result<BrowseResult, String> {
    let mut sink = BrowseSink::new(request.limit);
    let depth = request.depth.clamp(1, BROWSE_MAX_DEPTH);
    let of = |kind: PointKind| station.points().filter(move |(k, _, _)| *k == kind);
    match request.parent.as_deref() {
        None => {
            'kinds: for kind in KINDS {
                let count = of(kind).count();
                if count == 0 {
                    continue;
                }
                let mut folder = BrowseNode::folder(prefix(kind), None, title(kind), true);
                folder.description = Some(format!("{count} point{}", if count == 1 { "" } else { "s" }));
                if !sink.push(folder) {
                    break;
                }
                if depth > 1 {
                    for (_, index, point) in of(kind) {
                        if !sink.push(node(kind, index, point)) {
                            break 'kinds;
                        }
                    }
                }
            }
            if station.is_empty() {
                sink.note("the outstation reported no points in its integrity poll");
            }
        }
        Some(parent) => {
            let Some(kind) = KINDS.into_iter().find(|k| prefix(*k) == parent) else {
                return Err(format!("no node {parent:?}: the folders are the point types (BI, AI, ...)"));
            };
            for (_, index, point) in of(kind) {
                if !sink.push(node(kind, index, point)) {
                    break;
                }
            }
        }
    }
    Ok(sink.result)
}
