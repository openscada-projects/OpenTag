//! Browse of the controller's tag list (DEV-12, API-29): the symbols the driver uploaded at connect,
//! shown as a tree of programs, tags, structure members and array elements. Pure: it reads the cached
//! [`TagList`] and sends nothing, so a browse costs the controller no request.
//!
//! A node's id is its address (`Tag`, `Tag.Member`, `Tag[3]`, `Program:Main.Count`), so the tree can be asked
//! for the children of any node a previous answer named.

use opentag_core::config::DType;
use opentag_core::driver::{BrowseNode, BrowseRequest, BrowseResult, BrowseSink, BROWSE_MAX_DEPTH};

use crate::tags::{Kind, Node, TagList, Template};

/// The most elements of one array a browse lists (the tree stays usable; a bigger array is noted).
const MAX_ELEMENTS: u64 = 1000;

/// The opentag dtype a Logix atomic type reads as. `None` = opentag cannot read it.
pub fn atomic_dtype(code: u8) -> Option<DType> {
    Some(match code {
        0xC1 => DType::Bool,
        0xC2 => DType::Int8,    // SINT
        0xC3 => DType::Int16,   // INT
        0xC4 => DType::Int32,   // DINT
        0xC5 => DType::Int64,   // LINT
        0xC6 => DType::Uint8,   // USINT
        0xC7 => DType::Uint16,  // UINT
        0xC8 => DType::Uint32,  // UDINT
        0xC9 => DType::Uint64,  // ULINT
        0xCA => DType::Float32, // REAL
        0xCB => DType::Float64, // LREAL
        0xDA => DType::String,  // Micro800 STRING
        _ => return None,
    })
}

/// What a node is: its type and the sizes of the array dimensions it still has.
#[derive(Debug, Clone)]
struct Shape {
    kind: Kind,
    sizes: Vec<u32>,
}

fn tag_shape(info: &crate::tags::TagInfo) -> Shape {
    Shape { kind: info.node.kind, sizes: info.dim_sizes.iter().take(info.node.dims as usize).copied().collect() }
}

fn member_shape(node: Node, info: u16) -> Shape {
    Shape { kind: node.kind, sizes: if node.dims > 0 { vec![u32::from(info.max(1))] } else { Vec::new() } }
}

fn sort_key(name: &str) -> (String, String) {
    (name.to_lowercase(), name.to_string())
}

/// The node for `id` with the display `name`.
fn node_of(list: &TagList, id: &str, parent: &str, name: &str, shape: &Shape) -> BrowseNode {
    let parent = if parent.is_empty() { None } else { Some(parent.to_string()) };
    if !shape.sizes.is_empty() {
        let dims: Vec<String> = shape.sizes.iter().map(u32::to_string).collect();
        let mut n = BrowseNode::folder(id, parent, name, true);
        n.note = Some(format!("array [{}]", dims.join(",")));
        return n;
    }
    match shape.kind {
        Kind::Atomic(code) => {
            let dtype = atomic_dtype(code);
            let mut n = BrowseNode::tag(id, parent, name, id, dtype);
            if dtype.is_none() {
                n.note = Some(format!("CIP type {code:#04x} is not readable by opentag"));
            }
            n
        }
        Kind::Struct(t) => match list.templates.get(&t) {
            Some(tpl) if tpl.is_string() => BrowseNode::tag(id, parent, name, id, Some(DType::String)),
            Some(tpl) => {
                let mut n = BrowseNode::folder(id, parent, name, !tpl.members.is_empty());
                n.note = Some(format!("structure {}", tpl.name));
                n
            }
            None => {
                let mut n = BrowseNode::folder(id, parent, name, false);
                n.note = Some(format!("structure {t:#06x}: its template was not uploaded"));
                n
            }
        },
    }
}

/// The shape of the node `id` names, walking tag, members and indexes. Array indexes consume dimensions.
fn shape_at(list: &TagList, id: &str) -> Result<Shape, String> {
    let mut rest = id;
    let mut base = String::new();
    if let Some(r) = rest.strip_prefix("Program:") {
        let (scope, tail) = r.split_once('.').ok_or_else(|| format!("{id}: a program name without a tag"))?;
        base = format!("Program:{scope}.");
        rest = tail;
    }
    let mut parts = split_path(rest);
    let first = parts.remove(0);
    let (ident, indexes) = split_index(&first);
    let key = format!("{base}{ident}");
    let info = list
        .tags
        .get(&key)
        .or_else(|| list.tags.iter().find(|(k, _)| k.eq_ignore_ascii_case(&key)).map(|(_, v)| v))
        .ok_or_else(|| format!("{id}: not in the controller's tag list"))?;
    let mut shape = tag_shape(info);
    consume(&mut shape, indexes, id)?;
    for part in parts {
        let (member, indexes) = split_index(&part);
        let Kind::Struct(t) = shape.kind else { return Err(format!("{id}: {member} is not a member of a structure")) };
        if !shape.sizes.is_empty() {
            return Err(format!("{id}: an array has no member {member}"));
        }
        let tpl = list.templates.get(&t).ok_or_else(|| format!("{id}: the structure's template was not uploaded"))?;
        let m = tpl
            .members
            .iter()
            .find(|m| m.name == member)
            .or_else(|| tpl.members.iter().find(|m| m.name.eq_ignore_ascii_case(member)))
            .ok_or_else(|| format!("{id}: structure {} has no member {member}", tpl.name))?;
        shape = member_shape(m.node, m.info);
        consume(&mut shape, indexes, id)?;
    }
    Ok(shape)
}

/// `A.B[1,2].C` -> ["A", "B[1,2]", "C"] (a dot inside brackets does not exist in a Logix address).
fn split_path(text: &str) -> Vec<String> {
    text.split('.').map(str::to_string).collect()
}

fn split_index(part: &str) -> (&str, Option<&str>) {
    match part.split_once('[') {
        Some((ident, tail)) => (ident, Some(tail.trim_end_matches(']'))),
        None => (part, None),
    }
}

fn consume(shape: &mut Shape, indexes: Option<&str>, id: &str) -> Result<(), String> {
    let Some(ix) = indexes else { return Ok(()) };
    let n = ix.split(',').count();
    if n > shape.sizes.len() {
        return Err(format!("{id}: more indexes than the array has dimensions"));
    }
    shape.sizes.drain(..n);
    Ok(())
}

/// The direct children of `parent` (`""` = the root).
fn children(list: &TagList, parent: &str, note: &mut Vec<String>) -> Result<Vec<BrowseNode>, String> {
    let mut out = Vec::new();
    if parent.is_empty() {
        let mut programs: Vec<&str> = Vec::new();
        let mut names: Vec<&String> = list.tags.keys().collect();
        names.sort_by_key(|n| sort_key(n));
        let mut hidden = 0;
        for name in names {
            let info = &list.tags[name];
            if let Some(r) = name.strip_prefix("Program:") {
                let scope = r.split('.').next().unwrap_or(r);
                if !programs.contains(&scope) {
                    programs.push(scope);
                }
            } else if info.no_access {
                hidden += 1;
            } else {
                out.push(node_of(list, name, "", name, &tag_shape(info)));
            }
        }
        for scope in programs {
            out.push(BrowseNode::folder(format!("Program:{scope}"), None, format!("Program:{scope}"), true));
        }
        out.sort_by_key(|n| (!n.id.starts_with("Program:"), sort_key(&n.name)));
        if hidden > 0 {
            note.push(format!("{hidden} controller tag(s) with External Access None are left out"));
        }
        return Ok(out);
    }
    if let Some(scope) = parent.strip_prefix("Program:").filter(|s| !s.contains('.')) {
        let prefix = format!("Program:{scope}.");
        let mut names: Vec<&String> = list.tags.keys().filter(|k| k.starts_with(&prefix)).collect();
        names.sort_by_key(|n| sort_key(n));
        let mut hidden = 0;
        for name in names {
            let info = &list.tags[name];
            if info.no_access {
                hidden += 1;
                continue;
            }
            out.push(node_of(list, name, parent, &name[prefix.len()..], &tag_shape(info)));
        }
        if hidden > 0 {
            note.push(format!("{hidden} tag(s) of {parent} with External Access None are left out"));
        }
        return Ok(out);
    }
    let shape = shape_at(list, parent)?;
    if !shape.sizes.is_empty() {
        // array elements, row-major, `Name[i]` or `Name[i,j]` for the dimensions it still has
        let total: u64 = shape.sizes.iter().map(|&s| u64::from(s.max(1))).product();
        let shown = total.min(MAX_ELEMENTS);
        if total > MAX_ELEMENTS {
            note.push(format!("{parent} has {total} elements; the first {MAX_ELEMENTS} are listed"));
        }
        let element = Shape { kind: shape.kind, sizes: Vec::new() };
        for flat in 0..shown {
            let mut rem = flat;
            let mut ix = vec![0u64; shape.sizes.len()];
            for d in (0..shape.sizes.len()).rev() {
                let size = u64::from(shape.sizes[d].max(1));
                ix[d] = rem % size;
                rem /= size;
            }
            let text: Vec<String> = ix.iter().map(u64::to_string).collect();
            let label = format!("[{}]", text.join(","));
            out.push(node_of(list, &format!("{parent}{label}"), parent, &label, &element));
        }
        return Ok(out);
    }
    if let Kind::Struct(t) = shape.kind {
        let tpl: &Template =
            list.templates.get(&t).ok_or_else(|| format!("{parent}: its template was not uploaded"))?;
        if tpl.is_string() {
            return Ok(out);
        }
        let mut members: Vec<_> = tpl.members.iter().collect();
        members.sort_by_key(|m| sort_key(&m.name));
        for m in members {
            let id = format!("{parent}.{}", m.name);
            out.push(node_of(list, &id, parent, &m.name, &member_shape(m.node, m.info)));
        }
    }
    Ok(out)
}

fn walk(
    list: &TagList,
    parent: &str,
    depth: u32,
    sink: &mut BrowseSink,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    for node in children(list, parent, notes)? {
        let id = node.id.clone();
        let more = node.has_children;
        if !sink.push(node) {
            return Ok(());
        }
        if more && depth > 1 && !sink.full() {
            walk(list, &id, depth - 1, sink, notes)?;
        }
    }
    Ok(())
}

/// The tree of `list` below `req.parent`, `req.depth` levels, at most `req.limit` nodes.
pub fn browse_tag_list(list: &TagList, req: &BrowseRequest) -> Result<BrowseResult, String> {
    let mut sink = BrowseSink::new(req.limit);
    let mut notes = Vec::new();
    let parent = req.parent.as_deref().unwrap_or("");
    walk(list, parent, req.depth.clamp(1, BROWSE_MAX_DEPTH), &mut sink, &mut notes)?;
    for n in notes {
        sink.note(n);
    }
    Ok(sink.result)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::tags::{Member, TagInfo};

    fn info(node: Node, sizes: [u32; 3]) -> TagInfo {
        TagInfo { node, dim_sizes: sizes, instance: 1, no_access: false }
    }

    fn atomic(code: u8) -> Node {
        Node { kind: Kind::Atomic(code), dims: 0 }
    }

    fn list() -> TagList {
        let mut tags = HashMap::new();
        tags.insert("Speed".to_string(), info(atomic(0xCA), [0; 3]));
        tags.insert("Count".to_string(), info(atomic(0xC4), [0; 3]));
        tags.insert("Weird".to_string(), info(atomic(0xD3), [0; 3]));
        tags.insert("Hidden".to_string(), TagInfo { no_access: true, ..info(atomic(0xC4), [0; 3]) });
        tags.insert("Levels".to_string(), info(Node { kind: Kind::Atomic(0xC3), dims: 1 }, [3, 0, 0]));
        tags.insert("Grid".to_string(), info(Node { kind: Kind::Atomic(0xC4), dims: 2 }, [2, 2, 0]));
        tags.insert("Pump".to_string(), info(Node { kind: Kind::Struct(0x10), dims: 0 }, [0; 3]));
        tags.insert("Name".to_string(), info(Node { kind: Kind::Struct(0x11), dims: 0 }, [0; 3]));
        tags.insert("Program:Main.Total".to_string(), info(atomic(0xCA), [0; 3]));
        tags.insert("Program:Main.Mode".to_string(), info(atomic(0xC4), [0; 3]));
        tags.insert("Program:Other.X".to_string(), info(atomic(0xC1), [0; 3]));
        let pump = Template {
            name: "PumpUdt".into(),
            handle: 1,
            size: 16,
            members: vec![
                Member { name: "Run".into(), node: atomic(0xC1), info: 0 },
                Member { name: "Setpoint".into(), node: atomic(0xCA), info: 0 },
                Member { name: "History".into(), node: Node { kind: Kind::Atomic(0xCA), dims: 1 }, info: 2 },
            ],
        };
        let string = Template {
            name: "STRING".into(),
            handle: 2,
            size: 88,
            members: vec![
                Member { name: "LEN".into(), node: atomic(0xC4), info: 0 },
                Member { name: "DATA".into(), node: Node { kind: Kind::Atomic(0xC2), dims: 1 }, info: 82 },
            ],
        };
        TagList::new(tags, [(0x10, pump), (0x11, string)].into_iter().collect())
    }

    fn browse(parent: Option<&str>, depth: u32) -> BrowseResult {
        browse_tag_list(&list(), &BrowseRequest { parent: parent.map(str::to_string), depth, limit: 5000 }).unwrap()
    }

    fn ids(r: &BrowseResult) -> Vec<&str> {
        r.nodes.iter().map(|n| n.id.as_str()).collect()
    }

    #[test]
    fn dtypes_follow_the_cip_types() {
        assert_eq!(atomic_dtype(0xC1), Some(DType::Bool));
        assert_eq!(atomic_dtype(0xC4), Some(DType::Int32));
        assert_eq!((atomic_dtype(0xC2), atomic_dtype(0xC6)), (Some(DType::Int8), Some(DType::Uint8)), "SINT and USINT");
        assert_eq!(atomic_dtype(0xC7), Some(DType::Uint16));
        assert_eq!(atomic_dtype(0xCA), Some(DType::Float32));
        assert_eq!(atomic_dtype(0xCB), Some(DType::Float64));
        assert_eq!(atomic_dtype(0xD3), None);
    }

    #[test]
    fn the_root_lists_programs_first_then_tags_and_leaves_out_no_access_tags() {
        let r = browse(None, 1);
        assert_eq!(
            ids(&r),
            ["Program:Main", "Program:Other", "Count", "Grid", "Levels", "Name", "Pump", "Speed", "Weird"]
        );
        assert!(r.notes.iter().any(|n| n.contains("External Access None")), "{:?}", r.notes);
        let count = r.nodes.iter().find(|n| n.id == "Count").unwrap();
        assert_eq!((count.address.as_deref(), count.dtype), (Some("Count"), Some(DType::Int32)));
        let weird = r.nodes.iter().find(|n| n.id == "Weird").unwrap();
        assert!(weird.dtype.is_none() && !weird.selectable() && weird.note.is_some());
        let name = r.nodes.iter().find(|n| n.id == "Name").unwrap();
        assert_eq!(name.dtype, Some(DType::String), "a Logix STRING reads as one string tag");
    }

    #[test]
    fn a_program_lists_its_tags_with_short_names() {
        let r = browse(Some("Program:Main"), 1);
        assert_eq!(ids(&r), ["Program:Main.Mode", "Program:Main.Total"]);
        assert_eq!(r.nodes[0].name, "Mode");
        assert_eq!(r.nodes[0].parent.as_deref(), Some("Program:Main"));
        assert_eq!(r.nodes[0].address.as_deref(), Some("Program:Main.Mode"));
    }

    #[test]
    fn a_structure_lists_its_members_and_an_array_member_its_elements() {
        let r = browse(Some("Pump"), 1);
        assert_eq!(ids(&r), ["Pump.History", "Pump.Run", "Pump.Setpoint"]);
        assert!(r.nodes[0].has_children && r.nodes[0].dtype.is_none());
        let r = browse(Some("Pump.History"), 1);
        assert_eq!(ids(&r), ["Pump.History[0]", "Pump.History[1]"]);
        assert_eq!(r.nodes[1].dtype, Some(DType::Float32));
    }

    #[test]
    fn arrays_list_their_elements_and_two_dimensions_use_one_bracket() {
        assert_eq!(ids(&browse(Some("Levels"), 1)), ["Levels[0]", "Levels[1]", "Levels[2]"]);
        assert_eq!(ids(&browse(Some("Grid"), 1)), ["Grid[0,0]", "Grid[0,1]", "Grid[1,0]", "Grid[1,1]"]);
    }

    #[test]
    fn depth_walks_down_and_the_limit_truncates() {
        let r = browse(Some("Pump"), 2);
        assert_eq!(ids(&r), ["Pump.History", "Pump.History[0]", "Pump.History[1]", "Pump.Run", "Pump.Setpoint"]);
        let r = browse_tag_list(&list(), &BrowseRequest { parent: None, depth: 1, limit: 3 }).unwrap();
        assert_eq!(r.nodes.len(), 3);
        assert!(r.truncated);
    }

    #[test]
    fn a_big_array_is_listed_up_to_the_cap_and_says_so() {
        let mut tags = HashMap::new();
        tags.insert("Big".to_string(), info(Node { kind: Kind::Atomic(0xC4), dims: 1 }, [5000, 0, 0]));
        let l = TagList::new(tags, HashMap::new());
        let r = browse_tag_list(&l, &BrowseRequest { parent: Some("Big".into()), depth: 1, limit: 5000 }).unwrap();
        assert_eq!(r.nodes.len(), 1000);
        assert!(r.notes.iter().any(|n| n.contains("5000")));
    }

    #[test]
    fn an_unknown_parent_is_an_error() {
        let e = browse_tag_list(&list(), &BrowseRequest { parent: Some("Nope".into()), depth: 1, limit: 10 });
        assert!(e.unwrap_err().contains("not in the controller's tag list"));
        let e = browse_tag_list(&list(), &BrowseRequest { parent: Some("Pump.Nope".into()), depth: 1, limit: 10 });
        assert!(e.unwrap_err().contains("no member"));
    }

    #[test]
    fn every_selectable_leaf_address_is_one_the_driver_accepts() {
        let r = browse(None, 4);
        let mut leaves = 0;
        for n in r.nodes.iter().filter(|n| n.selectable()) {
            crate::parse_logix_address(n.address.as_ref().unwrap(), false)
                .unwrap_or_else(|e| panic!("{}: {e}", n.address.as_ref().unwrap()));
            leaves += 1;
        }
        assert!(leaves >= 10, "{leaves}");
    }
}
