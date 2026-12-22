//! What the tests of this folder share.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opentag_core::config::streams::StreamSpec;
use opentag_north::plugin::Outbox;
use opentag_north::saf::StoreAndForward;
use opentag_testkit::wait::eventually;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::dead::DeadLetters;
use super::out::{Envelope, Item, Sender, StreamOut};
use super::route::DeliveryStats;

/// A part of the configuration.
pub fn read<T: DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).unwrap()
}

/// A new empty folder.
pub fn folder(tag: &str) -> PathBuf {
    let name = format!("opentag-out-{tag}-{}-{}", std::process::id(), rand::random::<u32>());
    let dir = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The stream `s` that sends to `sink`.
pub fn stream(sink: Value) -> StreamSpec {
    read(json!({"id": "s", "select": {"include": ["P/**"]}, "trigger": {"kind": "interval", "every_ms": 1000},
                "shape": {"kind": "template", "content_type": "text", "template": "x"}, "sink": sink}))
}

/// The outbox of the connection `erp`, over which the stream `s` sends.
pub struct Drain {
    pub out: Arc<StreamOut>,
    pub outbox: Outbox,
    pub dead: Arc<DeadLetters>,
    pub stats: Arc<DeliveryStats>,
}

impl Drain {
    pub fn new(kind: &'static str, sink: Value) -> Drain {
        let file = folder(kind).join("o.sqlite");
        let outbox = Arc::new(Mutex::new(StoreAndForward::open_unmetered(file, 1 << 24).unwrap()));
        let out = StreamOut::new("erp", kind, outbox.clone(), "inst");
        let (dead, stats) = (Arc::new(DeadLetters::in_memory()), Arc::new(DeliveryStats::default()));
        out.attach(&[stream(sink)], &[("s".to_string(), stats.clone())].into(), &dead);
        Drain { out, outbox, dead, stats }
    }

    pub fn put(&self, env: &Envelope, payload: &str) {
        self.out.put("p", env, payload.as_bytes()).unwrap();
    }

    /// Queue a message for each of `payloads`.
    pub fn queue(&self, payloads: &[&str]) {
        for payload in payloads {
            self.put(&Item::sample("p", b"").env, payload);
        }
    }

    /// Drain with `sender` until the outbox is empty.
    pub async fn empty(&self, sender: Arc<dyn Sender>) {
        let stop = CancellationToken::new();
        let pauses = (Duration::from_millis(20), Duration::from_millis(40));
        let task = tokio::spawn(self.out.clone().run(sender, pauses, stop.clone()));
        eventually("the outbox drains", 10, || self.outbox.lock().unwrap().count() == 0).await;
        stop.cancel();
        task.await.unwrap();
    }
}
