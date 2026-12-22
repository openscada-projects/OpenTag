//! Browse: the information objects the station reported in its general interrogation, grouped by common address, so
//! that tags can be generated from them. Pure over the [`Station`].

use opentag_core::config::DType;
use opentag_core::driver::{BrowseNode, BrowseRequest, BrowseResult, BrowseSink, BROWSE_MAX_DEPTH};
use opentag_iec104::asdu::{self, Family};

use crate::station::{quality_of, Point, PointValue, Station};

/// The data type a new tag for this object starts with.
pub fn dtype_of(family: Family) -> DType {
    match family {
        Family::SinglePoint => DType::Bool,
        Family::DoublePoint => DType::Uint16,
        Family::StepPosition => DType::Int16,
        Family::Bitstring => DType::Uint32,
        Family::Normalized | Family::Float => DType::Float32,
        Family::Scaled => DType::Int16,
        Family::IntegratedTotals => DType::Int32,
    }
}

fn type_name(point: &Point) -> &'static str {
    asdu::type_info(point.type_id).map_or("?", |t| t.name)
}

fn node(ca: u16, ioa: u32, point: &Point) -> BrowseNode {
    let address = format!("{ca}.{ioa}");
    let mut n =
        BrowseNode::tag(address.clone(), Some(ca.to_string()), ioa.to_string(), address, Some(dtype_of(point.family)));
    let now = match point.value {
        PointValue::Bool(b) => b.to_string(),
        PointValue::Double(s) => format!("state {s}"),
        PointValue::Int(i) => i.to_string(),
        PointValue::Float(x) => x.to_string(),
    };
    n.description = Some(format!("{}, now {now} ({})", type_name(point), quality_of(point)));
    n
}

pub fn browse(station: &Station, request: &BrowseRequest) -> Result<BrowseResult, String> {
    let mut sink = BrowseSink::new(request.limit);
    let depth = request.depth.clamp(1, BROWSE_MAX_DEPTH);
    let mut cas: Vec<u16> = station.points().map(|(c, _, _)| c).collect();
    cas.dedup();
    match request.parent.as_deref() {
        None => {
            'cas: for ca in &cas {
                let count = station.points().filter(|(c, _, _)| c == ca).count();
                let mut folder = BrowseNode::folder(ca.to_string(), None, format!("Common address {ca}"), true);
                folder.description = Some(format!("{count} object{}", if count == 1 { "" } else { "s" }));
                if !sink.push(folder) {
                    break;
                }
                if depth > 1 {
                    for (c, ioa, point) in station.points().filter(|(c, _, _)| c == ca) {
                        if !sink.push(node(c, ioa, point)) {
                            break 'cas;
                        }
                    }
                }
            }
            if station.is_empty() {
                sink.note("the station reported no objects in its general interrogation");
            }
        }
        Some(parent) => {
            let Some(ca) = parent.parse::<u16>().ok().filter(|c| cas.contains(c)) else {
                return Err(format!(
                    "no node {parent:?}: the folders are the common addresses of the station ({cas:?})"
                ));
            };
            for (c, ioa, point) in station.points().filter(|(c, _, _)| *c == ca) {
                if !sink.push(node(c, ioa, point)) {
                    break;
                }
            }
        }
    }
    Ok(sink.result)
}
