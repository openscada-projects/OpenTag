//! Planner. Polled tags become ReadPropertyMultiple requests: the properties of each object together (a
//! present value with the object's StatusFlags, which give it its quality), objects packed until the request or
//! its expected reply would pass the APDU size, or `max_per_request` properties. A `COV` tag's object is a block
//! of its own. The plan uses `params.max_apdu`; a device that turns out to accept less is given smaller requests
//! by the same [`split`] at read time.

use std::collections::BTreeMap;

use opentag_bacnet::names::{self, property};
use opentag_bacnet::service::{PropertyRef, ReadSpec};
use opentag_bacnet::ObjectId;

use crate::address::BacnetAddress;
use crate::params::BacnetParams;

/// One tag served by a property: its name, dtype and, for an array tag (D-506), how many elements it declares.
#[derive(Debug, Clone, PartialEq)]
pub struct TagRead {
    pub name: String,
    pub dtype: String,
    pub elements: Option<u32>,
}

/// One property of one object, served to every tag that names it.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub property: PropertyRef,
    pub tags: Vec<TagRead>,
}

/// What is read of one object.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectRead {
    pub object: ObjectId,
    pub items: Vec<Item>,
    /// read for the quality of the present value: StatusFlags, and Reliability when configured
    pub extra: Vec<PropertyRef>,
}

impl ObjectRead {
    pub fn spec(&self) -> ReadSpec {
        let properties = self.items.iter().map(|i| i.property).chain(self.extra.iter().copied()).collect();
        ReadSpec { object: self.object, properties }
    }

    pub fn tags(&self) -> impl Iterator<Item = &String> {
        self.items.iter().flat_map(|i| i.tags.iter().map(|t| &t.name))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// One ReadPropertyMultiple.
    Read(Vec<ObjectRead>),
    /// An object subscribed to with SubscribeCOV.
    Cov(ObjectRead),
}

impl Request {
    pub fn objects(&self) -> &[ObjectRead] {
        match self {
            Request::Read(o) => o,
            Request::Cov(o) => std::slice::from_ref(o),
        }
    }

    /// `RPM AI:1..2, BV:4 (3 objects, 6 properties)`, `COV AV:3`.
    pub fn describe(&self) -> String {
        let objects = match self {
            Request::Cov(o) => return format!("COV {}", o.object.label()),
            Request::Read(objects) => objects,
        };
        let mut runs: Vec<(ObjectId, ObjectId)> = Vec::new();
        for o in objects {
            match runs.last_mut() {
                Some((_, to)) if to.object_type == o.object.object_type && to.instance + 1 == o.object.instance => {
                    *to = o.object;
                }
                _ => runs.push((o.object, o.object)),
            }
        }
        let shown: Vec<String> = runs
            .iter()
            .take(4)
            .map(|(a, b)| if a == b { a.label() } else { format!("{}..{}", a.label(), b.instance) })
            .collect();
        let more = if runs.len() > 4 { ", ..." } else { "" };
        let n: usize = objects.iter().map(|o| o.items.len() + o.extra.len()).sum();
        format!(
            "RPM {}{more} ({} object{}, {n} propert{})",
            shown.join(", "),
            objects.len(),
            if objects.len() == 1 { "" } else { "s" },
            if n == 1 { "y" } else { "ies" }
        )
    }
}

/// Bytes a property takes in the request.
fn request_bytes(p: &PropertyRef) -> usize {
    let id = if p.property > 255 { 4 } else { 2 };
    id + p.index.map_or(0, |_| 3)
}

/// Bytes a property is expected to take in the reply. Texts and whole arrays are guesses; a reply that is longer
/// comes in segments, or the device aborts and the request is halved.
fn reply_bytes(object_type: u16, p: &PropertyRef) -> usize {
    let tags = if p.property > 255 { 6 } else { 4 } + p.index.map_or(0, |_| 3);
    let value = match p.property {
        property::PRESENT_VALUE | property::RELINQUISH_DEFAULT if names::is_analog(object_type) => 5,
        property::PRESENT_VALUE
        | property::STATUS_FLAGS
        | property::OUT_OF_SERVICE
        | property::UNITS
        | property::RELIABILITY
        | property::EVENT_STATE
        | property::NUMBER_OF_STATES => 4,
        property::OBJECT_LIST | property::PRIORITY_ARRAY | property::STATE_TEXT if p.index.is_none() => 200,
        property::OBJECT_NAME
        | property::DESCRIPTION
        | property::STATE_TEXT
        | property::ACTIVE_TEXT
        | property::INACTIVE_TEXT
        | property::MODEL_NAME
        | property::VENDOR_NAME => 48,
        _ => 10,
    };
    tags + value
}

/// Object identifier and the tags around its property list.
const SPEC_BYTES: usize = 7;
/// The APDU header of a request or a reply.
const HEADER_BYTES: usize = 4;

/// Pack read specifications into requests that fit `apdu` bytes both ways and hold at most `max_properties`
/// properties. An object with more properties than fit is read in several requests. Each request holds at least
/// one property.
pub fn split(specs: &[ReadSpec], apdu: u16, max_properties: usize) -> Vec<Vec<ReadSpec>> {
    let limit = usize::from(apdu);
    let mut out: Vec<Vec<ReadSpec>> = Vec::new();
    let mut batch: Vec<ReadSpec> = Vec::new();
    let (mut sent, mut back, mut count) = (HEADER_BYTES, HEADER_BYTES, 0);
    for spec in specs {
        let mut open = false;
        for p in &spec.properties {
            let head = if open { 0 } else { SPEC_BYTES };
            let (s, b) = (head + request_bytes(p), head + reply_bytes(spec.object.object_type, p));
            if count > 0 && (count >= max_properties || sent + s > limit || back + b > limit) {
                out.push(std::mem::take(&mut batch));
                (sent, back, count) = (HEADER_BYTES, HEADER_BYTES, 0);
                open = false;
            }
            if !open {
                batch.push(ReadSpec { object: spec.object, properties: Vec::new() });
                sent += SPEC_BYTES;
                back += SPEC_BYTES;
                open = true;
            }
            batch.last_mut().expect("opened").properties.push(*p);
            sent += request_bytes(p);
            back += reply_bytes(spec.object.object_type, p);
            count += 1;
        }
    }
    if !batch.is_empty() {
        out.push(batch);
    }
    out
}

type Items = BTreeMap<PropertyRef, Vec<TagRead>>;

fn object_read(object: ObjectId, items: Items, p: &BacnetParams) -> ObjectRead {
    let items: Vec<Item> = items.into_iter().map(|(property, tags)| Item { property, tags }).collect();
    let mut extra = Vec::new();
    let has = |id: u32| items.iter().any(|i| i.property == PropertyRef::new(id));
    if names::is_point(object.object_type) && has(property::PRESENT_VALUE) {
        if !has(property::STATUS_FLAGS) {
            extra.push(PropertyRef::new(property::STATUS_FLAGS));
        }
        if p.read_reliability && !has(property::RELIABILITY) {
            extra.push(PropertyRef::new(property::RELIABILITY));
        }
    }
    ObjectRead { object, items, extra }
}

/// The requests for parsed tags `(name, address, dtype)`.
/// `(name, address, dtype, declared elements)` of each tag.
pub fn plan_requests(tags: &[(String, BacnetAddress, String, Option<u32>)], p: &BacnetParams) -> Vec<Request> {
    let mut polled: BTreeMap<ObjectId, Items> = BTreeMap::new();
    let mut cov: BTreeMap<ObjectId, Items> = BTreeMap::new();
    for (name, a, dtype, elements) in tags {
        let map = if a.cov { &mut cov } else { &mut polled };
        let property = PropertyRef { property: a.property, index: a.index };
        map.entry(a.object).or_default().entry(property).or_default().push(TagRead {
            name: name.clone(),
            dtype: dtype.clone(),
            elements: *elements,
        });
    }
    let reads: BTreeMap<ObjectId, ObjectRead> =
        polled.into_iter().map(|(object, items)| (object, object_read(object, items, p))).collect();
    let specs: Vec<ReadSpec> = reads.values().map(ObjectRead::spec).collect();
    let mut out: Vec<Request> = split(&specs, p.max_apdu, p.max_per_request)
        .into_iter()
        .map(|batch| Request::Read(batch.iter().filter_map(|spec| part_of(&reads[&spec.object], spec)).collect()))
        .filter(|r| !r.objects().is_empty())
        .collect();
    out.extend(cov.into_iter().map(|(object, items)| Request::Cov(object_read(object, items, p))));
    out
}

/// The part of `all` that one request reads. A present value that was split from its object's quality
/// properties gets them again; a part that serves no tag (only quality properties) is left out.
fn part_of(all: &ObjectRead, spec: &ReadSpec) -> Option<ObjectRead> {
    let items: Vec<Item> = all.items.iter().filter(|i| spec.properties.contains(&i.property)).cloned().collect();
    if items.is_empty() {
        return None;
    }
    let present = items.iter().any(|i| i.property == PropertyRef::new(property::PRESENT_VALUE));
    let extra = all.extra.iter().filter(|e| present || spec.properties.contains(e)).copied().collect();
    Some(ObjectRead { object: all.object, items, extra })
}
