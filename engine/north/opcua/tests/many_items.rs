//! Many monitored items at the sampling rate: one subscription on every tag of a device while the device changes
//! all of them every cycle. Every item must report every change it can at the configured intervals and end with the
//! last value; the status counts the items and nothing is refused below the cap.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opcua::client::DataChangeCallback;
use opcua::types::{
    AttributeId, ExtensionObject, MonitoredItemCreateRequest, MonitoringMode, MonitoringParameters, TimestampsToReturn,
    Variant,
};

use common::*;
use opentag_core::value::Value;

/// client handle -> (values seen, last value)
type Seen = Arc<Mutex<HashMap<u32, (u32, Option<u16>)>>>;

const ITEMS: usize = 3000;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_thousand_items_follow_a_device_that_changes_all_of_them_every_cycle() {
    let r = rig(ITEMS, |c| {
        c.update_ms = 20;
        c.min_publishing_interval_ms = 100;
        c.min_sampling_interval_ms = 100;
    })
    .await;
    let (s, _h) = connect(r.port).await;
    // client handle -> (values seen, last value)
    let seen: Seen = Arc::default();
    let sink = seen.clone();
    let sub = s
        .create_subscription(
            Duration::from_millis(100),
            100,
            10,
            0,
            0,
            true,
            DataChangeCallback::new(move |dv, item| {
                if let Some(Variant::UInt16(v)) = dv.value {
                    let mut m = sink.lock().unwrap();
                    let e = m.entry(item.client_handle()).or_insert((0, None));
                    e.0 += 1;
                    e.1 = Some(v);
                }
            }),
        )
        .await
        .unwrap();
    let make = |i: usize| MonitoredItemCreateRequest {
        item_to_monitor: rv(&nid(&format!("SITE.PLC.G.T{i:04}")), AttributeId::Value),
        monitoring_mode: MonitoringMode::Reporting,
        requested_parameters: MonitoringParameters {
            client_handle: i as u32 + 1,
            sampling_interval: 100.0,
            filter: ExtensionObject::null(),
            queue_size: 2,
            discard_oldest: true,
        },
    };
    let started = Instant::now();
    for chunk in (0..ITEMS).collect::<Vec<_>>().chunks(500) {
        let res = s
            .create_monitored_items(sub, TimestampsToReturn::Both, chunk.iter().map(|&i| make(i)).collect())
            .await
            .unwrap();
        assert!(res.iter().all(|x| x.result.status_code.is_good()));
    }
    let snap = r.status.snapshot();
    assert_eq!(
        (snap["monitored_items"]["current"].as_u64(), snap["monitored_items"]["refused"].as_u64()),
        (Some(ITEMS as u64), Some(0))
    );
    // the device changes every tag each cycle (250 ms) for 12 cycles
    let names: Vec<String> = (0..ITEMS).map(|i| format!("G.T{i:04}")).collect();
    let cycles = 12u16;
    for cycle in 1..=cycles {
        let tv = good(Value::Int(i64::from(cycle)));
        let batch: Vec<(&str, &_)> = names.iter().map(|n| (n.as_str(), &tv)).collect();
        assert!(r.writers[0].update(batch));
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    // every item ended on the last value, and was told about changes along the way
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let done = {
            let m = seen.lock().unwrap();
            m.len() == ITEMS && m.values().all(|(_, last)| *last == Some(cycles))
        };
        if done {
            break;
        }
        assert!(Instant::now() < deadline, "items did not reach the last value: {} seen", seen.lock().unwrap().len());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (total, per_item_min) = {
        let m = seen.lock().unwrap();
        (m.values().map(|(n, _)| *n).sum::<u32>(), m.values().map(|(n, _)| *n).min().unwrap())
    };
    // 12 cycles at 4 per second sampled every 100 ms: an item sees most of them (initial value + changes)
    assert!(per_item_min >= 6, "the slowest item saw only {per_item_min} values");
    assert!(total as usize >= ITEMS * 6);
    eprintln!("{ITEMS} items: {total} notifications in {:?}, the slowest item saw {per_item_min}", started.elapsed());
    // one Read of every node: the request is bigger than the stack's default decoding limit (1000 elements)
    let ids: Vec<_> = (0..ITEMS).map(|i| rv(&nid(&format!("SITE.PLC.G.T{i:04}")), AttributeId::Value)).collect();
    let values = s.read(&ids, TimestampsToReturn::Neither, 0.0).await.unwrap();
    assert_eq!(values.len(), ITEMS);
    assert!(values.iter().all(|v| v.value == Some(Variant::from(cycles))));
    r.stop().await;
}
