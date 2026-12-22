//! Browse (DEV-12, API-29): the device's object list, shown as a folder per object type with one tag per object,
//! its present value, named by Object_Name. The description carries the object's Description and, for an analog
//! object, its unit. Reads only (ADR-0008).

use std::collections::BTreeMap;

use opentag_bacnet::names::{self, property};
use opentag_bacnet::service::{PropertyRef, ReadSpec};
use opentag_bacnet::{units, BacValue, ObjectId};
use opentag_core::config::DType;
use opentag_core::driver::{BrowseNode, BrowseRequest, BrowseResult, BrowseSink, DriverError};

use crate::conn::TxError;
use crate::{values_of, BacnetDriver, Outcome, Results};

/// The most objects an object list may name.
const MAX_OBJECTS: u64 = 100_000;
/// Indexes asked in one go when the list must be read element by element.
const INDEX_CHUNK: u32 = 500;
/// Objects whose names are asked in one go.
const NAME_CHUNK: usize = 100;

/// The dtype a present value reads as.
pub fn dtype_of(object_type: u16) -> DType {
    if names::is_binary(object_type) {
        DType::Bool
    } else if names::is_multistate(object_type) {
        DType::Uint32
    } else {
        DType::Float32
    }
}

fn objects_of(values: &[BacValue]) -> Result<Vec<ObjectId>, String> {
    values
        .iter()
        .map(|v| match v {
            BacValue::ObjectId(o) => Ok(*o),
            other => Err(format!("the object list holds a {}", other.kind())),
        })
        .collect()
}

/// `description [unit]` of an object, from what was read of it.
fn describe(results: &Results, object: ObjectId) -> Option<String> {
    let text = match values_of(results, object, property::DESCRIPTION) {
        Some([BacValue::Text(s)]) => s.trim().to_string(),
        _ => String::new(),
    };
    let unit = match values_of(results, object, property::UNITS) {
        Some([BacValue::Enumerated(u)]) => units::label(*u),
        _ => String::new(),
    };
    match (text.is_empty(), unit.is_empty()) {
        (true, true) => None,
        (false, true) => Some(text),
        (true, false) => Some(format!("[{unit}]")),
        (false, false) => Some(format!("{text} [{unit}]")),
    }
}

impl BacnetDriver {
    fn browse_error(&self, why: impl std::fmt::Display) -> DriverError {
        DriverError::Other(format!("{}: browse: {why}", self.where_()))
    }

    fn browse_failed(&self, e: &TxError) -> DriverError {
        DriverError::Comm(format!("{}: browse: {}", self.where_(), e.text(self.timeout())))
    }

    /// The device's Object_List: whole (in segments when need be), or element by element from a device that
    /// cannot send it whole.
    pub async fn object_list(&mut self) -> Result<Vec<ObjectId>, DriverError> {
        let session = self.session.as_ref().ok_or_else(|| self.not_connected())?;
        if let Some(list) = &session.object_list {
            return Ok(list.clone());
        }
        let device = ObjectId::device(session.info.instance);
        let whole = PropertyRef::new(property::OBJECT_LIST);
        let first = self.read_one(device, whole).await.map_err(|e| self.browse_failed(&e))?;
        let list = match first {
            Outcome::Values(v) => objects_of(&v).map_err(|e| self.browse_error(e))?,
            Outcome::Error { class, code } => {
                return Err(self.browse_error(format!("the object list: {}", names::error_text(class, code))))
            }
            Outcome::TooBig(_) => self.object_list_by_index(device).await?,
        };
        if let Some(s) = self.session.as_mut() {
            s.object_list = Some(list.clone());
        }
        Ok(list)
    }

    async fn object_list_by_index(&mut self, device: ObjectId) -> Result<Vec<ObjectId>, DriverError> {
        let length = PropertyRef::at(property::OBJECT_LIST, 0);
        let count = match self.read_one(device, length).await.map_err(|e| self.browse_failed(&e))? {
            Outcome::Values(v) => v.first().and_then(BacValue::as_unsigned).filter(|n| *n <= MAX_OBJECTS),
            _ => None,
        };
        let count = count.ok_or_else(|| self.browse_error("the length of the object list cannot be read"))? as u32;
        let mut out = Vec::with_capacity(count as usize);
        let mut from = 1;
        while from <= count {
            let to = count.min(from + INDEX_CHUNK - 1);
            let properties = (from..=to).map(|i| PropertyRef::at(property::OBJECT_LIST, i)).collect();
            let results = self
                .read_specs(&[ReadSpec { object: device, properties }])
                .await
                .map_err(|e| self.browse_failed(&e))?;
            for i in from..=to {
                match results.get(&(device, PropertyRef::at(property::OBJECT_LIST, i))) {
                    Some(Outcome::Values(v)) => out.extend(objects_of(v).map_err(|e| self.browse_error(e))?),
                    _ => return Err(self.browse_error(format!("element {i} of the object list cannot be read"))),
                }
            }
            from = to + 1;
        }
        Ok(out)
    }

    /// The tags of one folder: names read from the device, as many as the sink still takes.
    async fn tags_of(
        &mut self,
        folder: &str,
        objects: &[ObjectId],
        sink: &mut BrowseSink,
        room: usize,
    ) -> Result<(), DriverError> {
        let shown = &objects[..objects.len().min(room)];
        for chunk in shown.chunks(NAME_CHUNK) {
            let specs: Vec<ReadSpec> = chunk
                .iter()
                .map(|&object| {
                    let mut wanted = vec![property::OBJECT_NAME, property::DESCRIPTION];
                    if names::is_analog(object.object_type) {
                        wanted.push(property::UNITS);
                    }
                    ReadSpec { object, properties: wanted.into_iter().map(PropertyRef::new).collect() }
                })
                .collect();
            let results = self.read_specs(&specs).await.map_err(|e| self.browse_failed(&e))?;
            for &object in chunk {
                let name = match values_of(&results, object, property::OBJECT_NAME) {
                    Some([BacValue::Text(s)]) if !s.trim().is_empty() => s.trim().to_string(),
                    _ => object.label().replace(':', ""),
                };
                let mut node = BrowseNode::tag(
                    object.label(),
                    Some(folder.to_string()),
                    name,
                    object.label(),
                    Some(dtype_of(object.object_type)),
                );
                node.description = describe(&results, object);
                if !sink.push(node) {
                    return Ok(());
                }
            }
        }
        if shown.len() < objects.len() {
            sink.result.truncated = true;
        }
        Ok(())
    }

    pub(crate) async fn browse_objects(&mut self, request: &BrowseRequest) -> Result<BrowseResult, DriverError> {
        let list = self.object_list().await?;
        let mut folders: BTreeMap<u16, Vec<ObjectId>> = BTreeMap::new();
        let mut others: BTreeMap<u16, usize> = BTreeMap::new();
        for o in list {
            if names::is_point(o.object_type) {
                folders.entry(o.object_type).or_default().push(o);
            } else if o.object_type != names::DEVICE {
                *others.entry(o.object_type).or_default() += 1;
            }
        }
        for objects in folders.values_mut() {
            objects.sort();
        }
        let folder_name = |t: u16| names::object_long(t).unwrap_or("Object").to_string();
        let mut sink = BrowseSink::new(request.limit);
        match &request.parent {
            None => {
                if !others.is_empty() {
                    let kinds: Vec<String> = others
                        .iter()
                        .map(|(t, n)| {
                            let name = names::object_long(*t).map_or_else(|| format!("type {t}"), str::to_string);
                            format!("{n} {name}")
                        })
                        .collect();
                    sink.note(format!("objects without a present value tag are not listed: {}", kinds.join(", ")));
                }
                for (&t, objects) in &folders {
                    let name = folder_name(t);
                    let mut node = BrowseNode::folder(name.clone(), None, name, true);
                    node.note = Some(format!("{} objects", objects.len()));
                    sink.push(node);
                }
                if request.depth >= 2 {
                    for (&t, objects) in &folders {
                        let room = request.limit.saturating_sub(sink.result.nodes.len());
                        if room == 0 {
                            sink.result.truncated = true;
                            break;
                        }
                        self.tags_of(&folder_name(t), objects, &mut sink, room).await?;
                    }
                }
            }
            Some(parent) => {
                let Some(t) = names::object_type_of(parent).filter(|t| names::is_point(*t)) else {
                    return Err(self.browse_error(format!("{parent:?} is not a folder of this device")));
                };
                let objects = folders.get(&t).cloned().unwrap_or_default();
                self.tags_of(&folder_name(t), &objects, &mut sink, request.limit).await?;
            }
        }
        Ok(sink.result)
    }
}
