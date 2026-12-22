//! Turn tags into requests: the tags that read an OID with GET go, deduplicated and sorted, into requests of at most
//! `max_per_request` OIDs (what the agent turns down as too big is split further at run time); each `next:` tag is a
//! GETNEXT of its own. Pure (no I/O): `check` and the tests plan without an agent.

use std::collections::BTreeMap;

use opentag_core::config::DType;

use crate::address::SnmpAddress;
use crate::names;

/// One OID and the tags that read it.
#[derive(Debug, Clone, PartialEq)]
pub struct OidRead {
    pub oid: Vec<u32>,
    /// `(tag name, dtype)`, sorted by name.
    pub tags: Vec<(String, DType)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// GET of these OIDs, in one message while the agent accepts it.
    Get(Vec<OidRead>),
    /// GETNEXT of one OID: the tags read the object after it.
    Next(OidRead),
}

impl Request {
    pub fn reads(&self) -> &[OidRead] {
        match self {
            Request::Get(r) => r,
            Request::Next(r) => std::slice::from_ref(r),
        }
    }

    pub fn tag_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.reads().iter().flat_map(|r| r.tags.iter().map(|t| t.0.clone())).collect();
        v.sort();
        v
    }

    pub fn describe(&self) -> String {
        match self {
            Request::Next(r) => format!("GETNEXT {}", names::dotted(&r.oid)),
            Request::Get(reads) => match reads.as_slice() {
                [one] => format!("GET {}", names::dotted(&one.oid)),
                [first, .., last] => {
                    format!("GET {} .. {} ({} OIDs)", names::dotted(&first.oid), names::dotted(&last.oid), reads.len())
                }
                [] => "GET (nothing)".into(),
            },
        }
    }
}

/// `(tag name, address, dtype)` of the tags that parsed.
pub fn plan_requests(parsed: &[(String, SnmpAddress, DType)], max_per_request: usize) -> Vec<Request> {
    let mut get: BTreeMap<Vec<u32>, Vec<(String, DType)>> = BTreeMap::new();
    let mut next: BTreeMap<Vec<u32>, Vec<(String, DType)>> = BTreeMap::new();
    for (name, address, dtype) in parsed {
        let group = if address.next { &mut next } else { &mut get };
        group.entry(address.oid.clone()).or_default().push((name.clone(), *dtype));
    }
    let sorted = |(oid, mut tags): (Vec<u32>, Vec<(String, DType)>)| {
        tags.sort_by(|a, b| a.0.cmp(&b.0));
        OidRead { oid, tags }
    };
    let reads: Vec<OidRead> = get.into_iter().map(sorted).collect();
    let mut out: Vec<Request> = reads.chunks(max_per_request.max(1)).map(|c| Request::Get(c.to_vec())).collect();
    out.extend(next.into_iter().map(|e| Request::Next(sorted(e))));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::parse_snmp_address;

    fn tags(list: &[(&str, &str)]) -> Vec<(String, SnmpAddress, DType)> {
        list.iter().map(|(n, a)| (n.to_string(), parse_snmp_address(a).unwrap(), DType::Int32)).collect()
    }

    #[test]
    fn get_requests_are_sorted_deduplicated_and_split() {
        let parsed = tags(&[
            ("c", "1.3.6.1.2.1.1.5.0"),
            ("a", "1.3.6.1.2.1.1.3.0"),
            ("b", "sysUpTime.0"),
            ("d", "1.3.6.1.2.1.2.1.0"),
        ]);
        let plan = plan_requests(&parsed, 2);
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].tag_names(), ["a", "b", "c"].map(String::from), "sysUpTime is read once for a and b");
        assert_eq!(plan[0].reads().len(), 2);
        assert_eq!(plan[1].tag_names(), ["d"]);
        assert_eq!(plan[0].describe(), "GET 1.3.6.1.2.1.1.3.0 .. 1.3.6.1.2.1.1.5.0 (2 OIDs)");
        assert_eq!(plan[1].describe(), "GET 1.3.6.1.2.1.2.1.0");
    }

    #[test]
    fn next_tags_are_a_request_each() {
        let plan = plan_requests(
            &tags(&[("x", "next:ifDescr"), ("y", "next:ifDescr"), ("z", "next:ifName"), ("g", "sysName.0")]),
            10,
        );
        assert_eq!(plan.len(), 3);
        assert!(matches!(plan[0], Request::Get(_)));
        assert_eq!(plan[1].tag_names(), ["x", "y"]);
        assert_eq!(plan[1].describe(), "GETNEXT 1.3.6.1.2.1.2.2.1.2");
        assert_eq!(plan[2].tag_names(), ["z"]);
    }

    #[test]
    fn no_tags_no_requests() {
        assert!(plan_requests(&[], 10).is_empty());
    }
}
