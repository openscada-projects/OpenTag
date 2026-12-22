//! Browse (DEV-12, API-29): the agent's tree, found by walking it. A folder is an arc of the OID with objects below it
//! (`system`, `ifDescr`, a vendor's number), a tag is an object. A scalar's instance `.0` is folded into it
//! (`sysDescr`, not `sysDescr` then `0`); a table's rows are the tags of its column's folder (`ifDescr_1`, `ifDescr_2`).
//! The names come from the small table of `names.rs`, the rest are numbers. Reads only (GETBULK or GETNEXT).
//!
//! The children of a folder are found without reading what is below them: after the first object of a child that has
//! more below it, the walk jumps past that whole subtree (a request for `folder.child.4294967295`), so listing
//! `mib-2` costs a few requests, not one per object in the routing table. At most `max_walk` objects are read per
//! listing (the answer says when that left something out).

use opentag_core::driver::{BrowseNode, BrowseRequest, BrowseResult, BrowseSink, DriverError, BROWSE_MAX_DEPTH};

use crate::names;
use crate::value::{self, Raw};
use crate::SnmpDriver;

/// A text longer than this is cut in a description.
const DESCRIPTION_TEXT: usize = 60;

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    /// An object at `parent.arc`.
    Leaf(Vec<u32>, Raw),
    /// A scalar: the only object below `parent.arc` is its instance `.0`.
    Scalar(Vec<u32>, Raw),
    /// More than one object below.
    Folder,
}

#[derive(Debug, Clone, PartialEq)]
struct Child {
    arc: u32,
    kind: Kind,
}

/// The tag name of an object: `sysDescr`, `ifDescr_3`, `enterprises_8072_1_1`, `oid_1_3_6_...` (no dots: a dot would
/// make a tag group of it).
pub fn tag_name(oid: &[u32]) -> String {
    match names::name_of(oid) {
        Some((name, rest)) if rest.is_empty() || rest == [0] => name.to_string(),
        Some((name, rest)) => format!("{name}_{}", rest.iter().map(u32::to_string).collect::<Vec<_>>().join("_")),
        None => format!("oid_{}", names::dotted(oid).replace('.', "_")),
    }
}

fn folder_name(oid: &[u32]) -> String {
    match names::name_of(oid) {
        Some((name, rest)) if rest.is_empty() => name.to_string(),
        _ => oid.last().map_or_else(String::new, u32::to_string),
    }
}

fn describe(raw: &Raw) -> String {
    let ticks = if matches!(raw, Raw::TimeTicks(_)) { " (hundredths of a second)" } else { "" };
    let text = match raw {
        Raw::Octets(_) => value::as_text(raw).filter(|t| !t.is_empty()),
        _ => None,
    };
    match text {
        Some(t) => {
            let mut shown: String = t.chars().filter(|c| !c.is_control()).take(DESCRIPTION_TEXT).collect();
            if t.chars().count() > DESCRIPTION_TEXT {
                shown.push_str("...");
            }
            format!("{}: {shown}", raw.type_name())
        }
        None => format!("{}{ticks}", raw.type_name()),
    }
}

impl SnmpDriver {
    /// The children of `parent`, at most `room` of them; and whether more exist.
    async fn children_of(&mut self, parent: &[u32], room: usize) -> Result<(Vec<Child>, bool), DriverError> {
        let (n, max_walk) = (parent.len(), self.params.max_walk);
        let mut children: Vec<Child> = Vec::new();
        let mut cursor = parent.to_vec();
        let (mut read, mut truncated) = (0usize, false);
        'walk: loop {
            let batch = self.next_batch(&cursor, "browse").await?;
            if batch.is_empty() {
                break;
            }
            for (oid, raw) in batch {
                if !oid.starts_with(parent) || oid.len() == n {
                    break 'walk;
                }
                if oid <= cursor {
                    return Err(DriverError::Comm(format!(
                        "{}: browse: the agent's object identifiers do not increase ({} after {})",
                        self.where_(),
                        names::dotted(&oid),
                        names::dotted(&cursor)
                    )));
                }
                read += 1;
                if read > max_walk {
                    truncated = true;
                    break 'walk;
                }
                let arc = oid[n];
                cursor = oid.clone();
                match children.last_mut() {
                    Some(last) if last.arc == arc => last.kind = Kind::Folder,
                    _ => {
                        if children.len() >= room {
                            truncated = true;
                            break 'walk;
                        }
                        let kind = match oid.len() - n {
                            1 => Kind::Leaf(oid, raw),
                            2 if oid[n + 1] == 0 => Kind::Scalar(oid, raw),
                            _ => Kind::Folder,
                        };
                        children.push(Child { arc, kind });
                    }
                }
            }
            // what is below a folder is not read: jump past it
            if let Some(Child { arc, kind: Kind::Folder }) = children.last() {
                cursor = parent.iter().copied().chain([*arc, u32::MAX]).collect();
            }
        }
        Ok((children, truncated))
    }

    fn node_of(&self, parent: &[u32], child: &Child, under: Option<String>) -> BrowseNode {
        let mut at = parent.to_vec();
        at.push(child.arc);
        match &child.kind {
            Kind::Folder => BrowseNode::folder(names::dotted(&at), under, folder_name(&at), true),
            Kind::Leaf(oid, raw) | Kind::Scalar(oid, raw) => {
                let dtype = value::dtype_of(raw);
                // a scalar is named without its instance `.0`
                let named = if matches!(child.kind, Kind::Scalar(..)) { &oid[..oid.len() - 1] } else { &oid[..] };
                let mut node = BrowseNode::tag(names::dotted(oid), under, tag_name(named), names::dotted(oid), dtype);
                node.description = Some(describe(raw));
                if dtype.is_none() {
                    node.note = Some(format!("the agent reports {}: nothing to read", raw.type_name()));
                }
                node
            }
        }
    }

    pub(crate) async fn browse_tree(&mut self, request: &BrowseRequest) -> Result<BrowseResult, DriverError> {
        if self.conn.is_none() {
            return Err(DriverError::ConnectionLost(format!("{}: not connected", self.where_())));
        }
        let (root, under) = match &request.parent {
            None => (self.params.browse_root.clone(), None),
            Some(id) => match names::arcs_of(id) {
                Some(oid) if oid.len() >= 2 => (oid, Some(id.clone())),
                _ => {
                    return Err(DriverError::Other(format!(
                        "{}: browse: {id:?} is not a folder of this agent (an OID)",
                        self.where_()
                    )))
                }
            },
        };
        let mut sink = BrowseSink::new(request.limit);
        let depth = request.depth.clamp(1, BROWSE_MAX_DEPTH);
        // (folder, its OID, levels still to list)
        let mut queue: Vec<(Option<String>, Vec<u32>, u32)> = vec![(under, root.clone(), depth)];
        while let Some((id, oid, levels)) = queue.pop() {
            let room = request.limit.saturating_sub(sink.result.nodes.len());
            if room == 0 {
                sink.result.truncated = true;
                break;
            }
            let (children, truncated) = self.children_of(&oid, room).await?;
            if truncated {
                sink.result.truncated = true;
                sink.note(format!(
                    "{} lists only part of what is below: at most {} objects are read per folder (params.max_walk)",
                    names::dotted(&oid),
                    self.params.max_walk
                ));
            }
            if children.is_empty() && id.is_none() {
                sink.note(format!(
                    "the agent has nothing below {}: the community or user may not see it (params.browse_root names another start)",
                    names::dotted(&oid)
                ));
            }
            let mut folders = Vec::new();
            for child in &children {
                let node = self.node_of(&oid, child, id.clone());
                if child.kind == Kind::Folder && levels > 1 {
                    folders.push((Some(node.id.clone()), names::arcs_of(&node.id).expect("an OID"), levels - 1));
                }
                if !sink.push(node) {
                    break;
                }
            }
            // the first folder is listed first
            queue.extend(folders.into_iter().rev());
        }
        Ok(sink.result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_names_have_no_dots() {
        assert_eq!(tag_name(&[1, 3, 6, 1, 2, 1, 1, 1, 0]), "sysDescr");
        assert_eq!(tag_name(&[1, 3, 6, 1, 2, 1, 2, 2, 1, 2, 3]), "ifDescr_3");
        assert_eq!(tag_name(&[1, 3, 6, 1, 4, 1, 8072, 1, 1]), "enterprises_8072_1_1");
        assert_eq!(tag_name(&[1, 3, 6, 1, 3, 9]), "oid_1_3_6_1_3_9");
        assert_eq!(tag_name(&[1, 3, 6, 1, 2, 1, 1, 3]), "sysUpTime");
    }

    #[test]
    fn folder_names_and_descriptions() {
        assert_eq!(folder_name(&[1, 3, 6, 1, 2, 1, 1]), "system");
        assert_eq!(folder_name(&[1, 3, 6, 1, 2, 1, 99]), "99");
        assert_eq!(describe(&Raw::TimeTicks(5)), "TimeTicks (hundredths of a second)");
        assert_eq!(describe(&Raw::Counter32(5)), "Counter32");
        assert_eq!(describe(&Raw::Octets(b"Linux box".to_vec())), "OCTET STRING: Linux box");
        let long = Raw::Octets(vec![b'x'; 100]);
        assert!(describe(&long).ends_with("..."));
        assert_eq!(describe(&Raw::Octets(Vec::new())), "OCTET STRING");
    }
}
