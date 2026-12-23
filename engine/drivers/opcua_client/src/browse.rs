//! Browse of an OPC UA server (DEV-12, API-29): the Browse service over hierarchical references, and one Read of
//! each variable's DataType and ValueRank per level so a node says what opentag can read it as. Read and list
//! services only (ADR-0008, `tests/read_only.rs`).

use std::time::Duration;

use opcua::client::Session;
use opcua::types::{
    AttributeId, BrowseDescription, BrowseDirection, BrowseResultMask, ByteString, NodeClass, NodeClassMask, NodeId,
    ObjectId, ReadValueId, ReferenceTypeId, TimestampsToReturn, Variant,
};

use opentag_core::config::DType;
use opentag_core::driver::{
    BrowseKind, BrowseNode, BrowseRequest, BrowseResult, BrowseSink, DriverError, BROWSE_MAX_DEPTH,
};

/// Variables whose DataType is read in one request.
const READ_CHUNK: usize = 400;

/// The dtype of a built-in data type (namespace 0 numeric id). `None` = opentag cannot read it as a tag.
pub fn dtype_of_data_type(id: &NodeId) -> Option<DType> {
    if id.namespace != 0 {
        return None;
    }
    let opcua::types::Identifier::Numeric(n) = &id.identifier else { return None };
    Some(match n {
        1 => DType::Bool,
        2 | 4 => DType::Int16,  // SByte, Int16
        3 | 5 => DType::Uint16, // Byte, UInt16
        6 | 29 => DType::Int32, // Int32, Enumeration
        7 => DType::Uint32,
        8 => DType::Int64,
        9 => DType::Uint64,
        10 => DType::Float32,
        11 => DType::Float64,
        12 => DType::String,
        _ => return None,
    })
}

fn lost(where_: &str, e: impl std::fmt::Display) -> DriverError {
    DriverError::Comm(format!("{where_}: browse: {e}"))
}

/// The references of one node (every continuation point followed), the variables and objects only.
async fn references(
    session: &Session,
    node: &NodeId,
    per_call: Duration,
    where_: &str,
) -> Result<Vec<opcua::types::ReferenceDescription>, DriverError> {
    let desc = BrowseDescription {
        node_id: node.clone(),
        browse_direction: BrowseDirection::Forward,
        reference_type_id: ReferenceTypeId::HierarchicalReferences.into(),
        include_subtypes: true,
        node_class_mask: (NodeClassMask::OBJECT | NodeClassMask::VARIABLE).bits(),
        result_mask: BrowseResultMask::All as u32,
    };
    let first = tokio::time::timeout(per_call, session.browse(&[desc], 1000, None))
        .await
        .map_err(|_| {
            DriverError::Comm(format!("{where_}: browse of {node}: no reply within {} s", per_call.as_secs()))
        })?
        .map_err(|e| lost(where_, e))?;
    let Some(result) = first.into_iter().next() else { return Ok(Vec::new()) };
    if result.status_code.is_bad() {
        return Err(DriverError::Other(format!("{where_}: browse of {node}: {}", result.status_code)));
    }
    let mut out = result.references.unwrap_or_default();
    let mut point: ByteString = result.continuation_point;
    let mut rounds = 0;
    while !point.is_null() && rounds < 200 {
        rounds += 1;
        let next = tokio::time::timeout(per_call, session.browse_next(false, std::slice::from_ref(&point)))
            .await
            .map_err(|_| {
                DriverError::Comm(format!("{where_}: browse of {node}: no reply within {} s", per_call.as_secs()))
            })?
            .map_err(|e| lost(where_, e))?;
        let Some(r) = next.into_iter().next() else { break };
        out.extend(r.references.unwrap_or_default());
        point = r.continuation_point;
    }
    Ok(out)
}

/// DataType and ValueRank of each variable: `(dtype, array)` in the order of `nodes`.
async fn variable_types(
    session: &Session,
    nodes: &[NodeId],
    per_call: Duration,
    where_: &str,
) -> Result<Vec<(Option<DType>, bool)>, DriverError> {
    let mut out = Vec::with_capacity(nodes.len());
    for chunk in nodes.chunks(READ_CHUNK) {
        let mut items = Vec::with_capacity(chunk.len() * 2);
        for n in chunk {
            for attr in [AttributeId::DataType, AttributeId::ValueRank] {
                items.push(ReadValueId { node_id: n.clone(), attribute_id: attr as u32, ..Default::default() });
            }
        }
        let values = tokio::time::timeout(per_call, session.read(&items, TimestampsToReturn::Neither, 0.0))
            .await
            .map_err(|_| {
                DriverError::Comm(format!(
                    "{where_}: browse: no reply to the type read within {} s",
                    per_call.as_secs()
                ))
            })?
            .map_err(|e| lost(where_, e))?;
        for pair in values.chunks(2) {
            let dtype = match pair.first().and_then(|v| v.value.as_ref()) {
                Some(Variant::NodeId(id)) => dtype_of_data_type(id),
                _ => None,
            };
            let array = match pair.get(1).and_then(|v| v.value.as_ref()) {
                Some(Variant::Int32(rank)) => *rank >= 0,
                _ => false,
            };
            out.push((dtype, array));
        }
    }
    Ok(out)
}

fn text(t: &opcua::types::LocalizedText) -> String {
    t.text.value().clone().unwrap_or_default()
}

async fn walk(
    session: &Session,
    parent: &NodeId,
    depth: u32,
    sink: &mut BrowseSink,
    per_call: Duration,
    where_: &str,
) -> Result<(), DriverError> {
    let refs = references(session, parent, per_call, where_).await?;
    let mut entries: Vec<(NodeId, String, NodeClass)> = Vec::new();
    for r in refs {
        if r.node_id.server_index != 0 {
            sink.note("nodes on other servers are left out");
            continue;
        }
        let name = match text(&r.display_name) {
            t if t.is_empty() => r.browse_name.name.value().clone().unwrap_or_default(),
            t => t,
        };
        entries.push((r.node_id.node_id.clone(), name, r.node_class));
    }
    entries.sort_by_key(|(id, name, _)| (name.to_lowercase(), id.to_string()));
    entries.dedup_by(|a, b| a.0 == b.0);
    let vars: Vec<NodeId> = entries.iter().filter(|e| e.2 == NodeClass::Variable).map(|e| e.0.clone()).collect();
    let types = variable_types(session, &vars, per_call, where_).await?;
    let mut typed = types.into_iter();
    let parent_id = parent.to_string();
    let parent_ref = if *parent == ObjectId::ObjectsFolder { None } else { Some(parent_id) };
    let mut descend: Vec<NodeId> = Vec::new();
    for (id, name, class) in entries {
        let id_text = id.to_string();
        let node = if class == NodeClass::Variable {
            let (dtype, array) = typed.next().unwrap_or((None, false));
            let mut n = BrowseNode::tag(&id_text, parent_ref.clone(), name, &id_text, if array { None } else { dtype });
            if array {
                n.note = Some("an array: add it by hand as an array tag".into());
            } else if dtype.is_none() {
                n.note = Some("its data type is not one opentag reads (bool, integers, floats, string)".into());
            }
            n
        } else {
            descend.push(id.clone());
            BrowseNode::folder(&id_text, parent_ref.clone(), name, true)
        };
        debug_assert!(matches!(node.kind, BrowseKind::Folder | BrowseKind::Tag));
        if !sink.push(node) {
            return Ok(());
        }
    }
    if depth > 1 {
        for child in descend {
            if sink.full() {
                break;
            }
            Box::pin(walk(session, &child, depth - 1, sink, per_call, where_)).await?;
        }
    }
    Ok(())
}

/// The nodes below `request.parent` (default: the Objects folder).
pub async fn browse_session(
    session: &Session,
    request: &BrowseRequest,
    per_call: Duration,
    where_: &str,
) -> Result<BrowseResult, DriverError> {
    let parent = match request.parent.as_deref() {
        None => NodeId::from(ObjectId::ObjectsFolder),
        Some(text) => crate::parse_node_id(text).map_err(|e| DriverError::Other(format!("{where_}: {e}")))?,
    };
    let mut sink = BrowseSink::new(request.limit);
    walk(session, &parent, request.depth.clamp(1, BROWSE_MAX_DEPTH), &mut sink, per_call, where_).await?;
    Ok(sink.result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_data_types_map_to_dtypes() {
        let id = |n: u32| NodeId::new(0, n);
        assert_eq!(dtype_of_data_type(&id(1)), Some(DType::Bool));
        assert_eq!(dtype_of_data_type(&id(6)), Some(DType::Int32));
        assert_eq!(dtype_of_data_type(&id(10)), Some(DType::Float32));
        assert_eq!(dtype_of_data_type(&id(11)), Some(DType::Float64));
        assert_eq!(dtype_of_data_type(&id(12)), Some(DType::String));
        assert_eq!(dtype_of_data_type(&id(13)), None, "DateTime");
        assert_eq!(dtype_of_data_type(&id(24)), None, "BaseDataType");
        assert_eq!(dtype_of_data_type(&NodeId::new(2, 6u32)), None, "a type of another namespace");
    }
}
