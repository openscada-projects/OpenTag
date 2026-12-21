//! The push side of the driver (D-495): what a point's measurement means for the tags that read it.
//!
//! A [`Listener`] sits in the [`Station`](crate::station::Station) while the device subscribes. Every measurement
//! of every response (a solicited one, an unsolicited one, an event or static data) comes out of the station as a
//! [`Change`](crate::station::Change); the listener turns it into one update for each tag of that point, with the
//! quality, value and `source_ts` the polled path would give the tag for the same point state, and hands them to
//! the sink in the order the measurements arrived. Several events of one point are several updates, each with its
//! own time.

use std::collections::HashMap;

use opentag_core::config::DType;
use opentag_core::push::{PushSink, PushUpdate};
use opentag_dnp3::response::PointKind;

use crate::address::PointAddress;
use crate::station::{tag_value, Change, Station};
use crate::DnpTag;

#[derive(Debug, Clone)]
struct TagRef {
    name: String,
    address: PointAddress,
    dtype: DType,
}

/// The tags of a subscribed device by the point they read, and the sink they are delivered to.
#[derive(Debug, Clone)]
pub struct Listener {
    sink: PushSink,
    tags: HashMap<(PointKind, u16), Vec<TagRef>>,
    all: Vec<TagRef>,
}

impl Listener {
    pub fn new(sink: PushSink, points: &[DnpTag]) -> Self {
        let mut tags: HashMap<(PointKind, u16), Vec<TagRef>> = HashMap::new();
        let mut all = Vec::with_capacity(points.len());
        for p in points {
            let r = TagRef { name: p.name.clone(), address: p.address, dtype: p.dtype };
            tags.entry((p.address.kind, p.address.index)).or_default().push(r.clone());
            all.push(r);
        }
        Self { sink, tags, all }
    }

    /// One update per tag of each changed point, in the order of the changes. Never blocks.
    pub fn deliver(&self, changes: &[Change]) {
        let updates = changes.iter().flat_map(|c| {
            self.tags
                .get(&(c.kind, c.index))
                .into_iter()
                .flatten()
                .map(move |t| PushUpdate { tag: t.name.clone(), value: tag_value(&c.point, &t.address, t.dtype) })
        });
        self.sink.push_all(updates);
    }

    /// The current value of every tag, as the station has it: what a new subscription starts from. A point the
    /// outstation has not reported is `bad_config` once an integrity poll was answered (as a scan says).
    pub fn initial(&self, station: &Station) {
        let updates =
            self.all.iter().map(|t| PushUpdate { tag: t.name.clone(), value: station.read(&t.address, t.dtype) });
        self.sink.push_all(updates);
    }

    /// The receive task found something that needs the wire (an integrity poll, ENABLE_UNSOLICITED again).
    pub fn wake(&self) {
        self.sink.request_service();
    }
}
