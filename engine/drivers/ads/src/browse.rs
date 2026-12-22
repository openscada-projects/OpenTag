//! Browse (DEV-12, API-29): the PLC's variables from its symbol table. The table lists variables by name
//! (`MAIN.nCounter`, `GVL.stLine`), so the part before the first dot is a folder (a program or a global variable list);
//! a variable of a structure type is a folder of its members, an array a folder of its elements. Structures and arrays
//! are expanded from the data type table. Reads only: the uploads are plain Reads of the symbol index groups.
//!
//! The id of a node is the address that reads it (`MAIN.stPump.rSpeed`, `GVL.arr[2]`), so a later request for the
//! children of a node names it and the browse dialog marks a tag the device already has.

use opentag_core::config::DType;
use opentag_core::driver::{BrowseNode, BrowseRequest, BrowseResult, BrowseSink, DriverError, BROWSE_MAX_DEPTH};

use crate::address::{parse_ads_address, Target};
use crate::symbols::{adst, Kind, Place, SymbolTable};
use crate::AdsDriver;

const DESCRIPTION_COMMENT: usize = 80;

/// The dtype a PLC data type reads as.
pub fn dtype_of_base(base: u32) -> Option<DType> {
    Some(match base {
        adst::BIT => DType::Bool,
        adst::INT8 | adst::INT16 => DType::Int16,
        adst::UINT8 | adst::UINT16 => DType::Uint16,
        adst::INT32 => DType::Int32,
        adst::UINT32 => DType::Uint32,
        adst::INT64 => DType::Int64,
        adst::UINT64 => DType::Uint64,
        adst::REAL32 => DType::Float32,
        adst::REAL64 => DType::Float64,
        adst::STRING | adst::WSTRING => DType::String,
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Child {
    pub id: String,
    pub name: String,
    pub node: Shape,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Folder { has_children: bool, note: Option<String> },
    Tag { dtype: Option<DType>, description: String, note: Option<String> },
}

fn describe(place: &Place) -> String {
    let mut text = place.type_name.clone();
    let comment: String = place.comment.chars().filter(|c| !c.is_control()).take(DESCRIPTION_COMMENT).collect();
    if !comment.is_empty() {
        text.push_str(": ");
        text.push_str(&comment);
        if place.comment.chars().count() > DESCRIPTION_COMMENT {
            text.push_str("...");
        }
    }
    text
}

fn shape_of(table: &SymbolTable, place: &Place) -> Shape {
    match table.kind(place) {
        Kind::Value(base) => match dtype_of_base(base) {
            Some(d) => Shape::Tag { dtype: Some(d), description: describe(place), note: None },
            None => Shape::Tag {
                dtype: None,
                description: describe(place),
                note: Some(format!("{}: this data type is not read", place.type_name)),
            },
        },
        Kind::Structure => Shape::Folder {
            has_children: !table.members(place).is_empty(),
            note: Some(format!("structure {}", place.type_name)),
        },
        Kind::Array => Shape::Folder { has_children: true, note: Some(place.type_name.clone()) },
        Kind::Unreadable => Shape::Tag {
            dtype: None,
            description: describe(place),
            note: Some(format!("{}: a pointer, reference or interface is not read", place.type_name)),
        },
    }
}

fn index_text(ix: &[i64]) -> String {
    format!("[{}]", ix.iter().map(i64::to_string).collect::<Vec<_>>().join(","))
}

/// The children of `parent` (`None` = the root), at most `max_array` elements of an array. Pure.
pub fn list_children(table: &SymbolTable, parent: Option<&str>, max_array: usize) -> Result<Vec<Child>, String> {
    let prefix = parent.map(|p| format!("{p}."));
    // variables below a prefix: the next name segment is a folder, or the variable itself
    let lower_prefix = prefix.as_ref().map(|p| p.to_lowercase());
    let mut segments: Vec<(String, bool)> = Vec::new(); // (segment, the variable named so exists)
    let mut seen = std::collections::HashSet::new();
    for s in &table.symbols {
        let name = s.name.strip_prefix('.').unwrap_or(&s.name);
        let rest = match &lower_prefix {
            None => name,
            Some(lp) => {
                if name.len() > lp.len() && name.is_char_boundary(lp.len()) && name[..lp.len()].to_lowercase() == *lp {
                    &name[lp.len()..]
                } else {
                    continue;
                }
            }
        };
        let (segment, more) = match rest.split_once('.') {
            Some((seg, _)) => (seg, true),
            None => (rest, false),
        };
        if segment.is_empty() {
            continue;
        }
        let k = segment.to_lowercase();
        if seen.insert(k) {
            segments.push((segment.to_string(), !more));
        } else if !more {
            if let Some(e) = segments.iter_mut().find(|(s, _)| s.eq_ignore_ascii_case(segment)) {
                e.1 = true;
            }
        }
    }
    let is_symbol = parent.is_some_and(|p| table.symbol(p).is_some());
    let mut out = Vec::new();
    if !segments.is_empty() && !is_symbol {
        segments.sort_by_key(|(s, _)| (s.to_lowercase(), s.clone()));
        for (segment, is_var) in segments {
            let id = match parent {
                Some(p) => format!("{p}.{segment}"),
                None => segment.clone(),
            };
            if is_var {
                if let Some(sym) = table.symbol(&id) {
                    let place = table.place_of(sym);
                    out.push(Child { id, name: segment, node: shape_of(table, &place) });
                    continue;
                }
            }
            out.push(Child { id, name: segment, node: Shape::Folder { has_children: true, note: None } });
        }
        return Ok(out);
    }
    let Some(parent) = parent else { return Ok(out) };
    // a variable of a structure or an array type
    let address = parse_ads_address(parent).map_err(|e| e.message)?;
    let Target::Symbol { parts } = address.target else {
        return Err(format!("{parent} is not a variable of this device"));
    };
    let place = table.resolve(&parts).map_err(|e| {
        format!(
            "{parent}: {}",
            match e {
                crate::symbols::ResolveError::NotFound(n) => format!("no variable {n}"),
                crate::symbols::ResolveError::Invalid(m) => m,
                crate::symbols::ResolveError::NeedTypes => "the device has no data type table".to_string(),
            }
        )
    })?;
    match table.kind(&place) {
        Kind::Structure => {
            for (name, member) in table.members(&place) {
                out.push(Child { id: format!("{parent}.{name}"), name, node: shape_of(table, &member) });
            }
        }
        Kind::Array => {
            for (ix, element) in table.elements(&place, max_array) {
                let name = index_text(&ix);
                out.push(Child { id: format!("{parent}{name}"), name, node: shape_of(table, &element) });
            }
        }
        _ => {}
    }
    Ok(out)
}

impl AdsDriver {
    pub(crate) async fn browse_tree(&mut self, request: &BrowseRequest) -> Result<BrowseResult, DriverError> {
        if self.conn.is_none() {
            return Err(DriverError::ConnectionLost(format!("{}: not connected", self.where_())));
        }
        // a browse reads the tables afresh: the operator is looking for what the PLC has now
        self.table = None;
        match self.load_table(true).await {
            Ok(()) => {}
            Err(DriverError::BlockConfig(m)) => return Err(DriverError::NotImplemented(m)),
            Err(e) => return Err(e),
        }
        let table = self.table.as_ref().expect("loaded above");
        let max_array = self.params.max_array;
        let mut sink = BrowseSink::new(request.limit);
        let depth = request.depth.clamp(1, BROWSE_MAX_DEPTH);
        let root = request.parent.clone();
        let mut queue: Vec<(Option<String>, u32)> = vec![(root, depth)];
        let mut first = true;
        while let Some((id, levels)) = queue.pop() {
            let children = list_children(table, id.as_deref(), max_array)
                .map_err(|e| DriverError::Other(format!("{}: browse: {e}", self.where_())))?;
            if first && id.is_none() && children.is_empty() {
                sink.note(
                    "the device's symbol table is empty: the PLC has no program loaded, or it publishes no symbols",
                );
            }
            first = false;
            let mut folders = Vec::new();
            for child in children {
                let node = match &child.node {
                    Shape::Folder { has_children, note } => {
                        let mut n = BrowseNode::folder(child.id.clone(), id.clone(), child.name.clone(), *has_children);
                        n.note = note.clone();
                        if *has_children && levels > 1 {
                            folders.push((Some(child.id.clone()), levels - 1));
                        }
                        n
                    }
                    Shape::Tag { dtype, description, note } => {
                        let mut n =
                            BrowseNode::tag(child.id.clone(), id.clone(), child.name.clone(), child.id.clone(), *dtype);
                        n.description = Some(description.clone()).filter(|d| !d.is_empty());
                        n.note = note.clone();
                        n
                    }
                };
                if !sink.push(node) {
                    break;
                }
            }
            if sink.result.truncated {
                break;
            }
            queue.extend(folders.into_iter().rev());
        }
        Ok(sink.result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::symbols::tests_support::sample;

    #[test]
    fn the_root_lists_programs_and_the_programs_their_variables() {
        let t = sample();
        let root = list_children(&t, None, 100).unwrap();
        let names: Vec<&str> = root.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["GVL", "MAIN"]);
        assert!(root.iter().all(|c| matches!(c.node, Shape::Folder { has_children: true, .. })));
        let main = list_children(&t, Some("MAIN"), 100).unwrap();
        let shape: Vec<(&str, &str)> = main
            .iter()
            .map(|c| {
                (
                    c.id.as_str(),
                    match &c.node {
                        Shape::Tag { .. } => "tag",
                        Shape::Folder { .. } => "folder",
                    },
                )
            })
            .collect();
        assert_eq!(shape, [("MAIN.arr", "folder"), ("MAIN.nCount", "tag"), ("MAIN.stPump", "folder")]);
        let Shape::Tag { dtype, description, .. } = &main[1].node else { panic!() };
        assert_eq!((*dtype, description.as_str()), (Some(DType::Uint32), "UDINT: a counter"));
    }

    #[test]
    fn structures_and_arrays_expand() {
        let t = sample();
        let st = list_children(&t, Some("MAIN.stPump"), 100).unwrap();
        let ids: Vec<&str> = st.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["MAIN.stPump.rSpeed", "MAIN.stPump.bOn", "MAIN.stPump.aTemp"]);
        assert!(matches!(st[2].node, Shape::Folder { has_children: true, .. }), "an array member is a folder");
        let temps = list_children(&t, Some("MAIN.stPump.aTemp"), 100).unwrap();
        assert_eq!(
            temps.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["MAIN.stPump.aTemp[1]", "MAIN.stPump.aTemp[2]", "MAIN.stPump.aTemp[3]"]
        );
        assert!(matches!(&temps[0].node, Shape::Tag { dtype: Some(DType::Int16), .. }));
        let arr = list_children(&t, Some("MAIN.arr"), 2).unwrap();
        assert_eq!(arr.len(), 2, "at most max_array elements");
        // a name the PLC does not have
        assert!(list_children(&t, Some("MAIN.nope"), 10).is_err());
        assert!(list_children(&t, Some("0x4020:1"), 10).is_err());
    }
}
