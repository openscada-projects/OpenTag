//! A monitored item with a sampling interval above 0 (D-462, D-490): a change that arrives inside the interval is not
//! lost. The stack parks it and looks at it once, too early, and never again; the node manager has to give it a
//! second look at the next sample. A client that asks for 500 ms must still not get changes faster than that, the
//! newest value must arrive, and the queue and the deadband still apply.

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opcua::client::{DataChangeCallback, Session};
use opcua::types::{
    AttributeId, DataChangeFilter, DataChangeTrigger, DateTime, DeadbandType, ExtensionObject,
    MonitoredItemCreateRequest, MonitoringMode, MonitoringParameters, TimestampsToReturn, Variant,
};

use common::*;
use opentag_core::value::Value;
use opentag_testkit::wait::eventually;

const SAMPLING_MS: f64 = 500.0;
type Seen = Arc<Mutex<Vec<Report>>>;

/// One report as the client got it.
#[derive(Clone, Copy)]
struct Report {
    at: Instant,
    /// Source timestamp (none before the first poll) and time of arrival, by the wall clock that server and client share,
    /// in units of 100 ns.
    sampled: Option<i64>,
    arrived: i64,
    value: u16,
}

struct Item {
    seen: Seen,
}

impl Item {
    fn values(&self) -> Vec<u16> {
        self.reports().iter().map(|r| r.value).collect()
    }
    fn last(&self) -> Option<u16> {
        self.seen.lock().unwrap().last().map(|r| r.value)
    }
    fn reports(&self) -> Vec<Report> {
        self.seen.lock().unwrap().clone()
    }
}

/// No two samples are closer than the interval, and none is sent before its time (D-824). The time between two arrivals
/// says neither: a busy machine delivers one report late and the next on time.
fn assert_paced(reports: &[Report]) {
    let interval = (SAMPLING_MS * 10_000.0) as i64;
    let sampled = |r: &Report| r.sampled.unwrap_or_else(|| panic!("{} has no source timestamp", r.value));
    for w in reports.windows(2) {
        let apart = sampled(&w[1]) - sampled(&w[0]);
        assert!(apart >= interval, "{} and {} were sampled {} ms apart", w[0].value, w[1].value, apart / 10_000);
    }
    for r in reports {
        let early = sampled(r) - r.arrived;
        assert!(early <= 0, "{} came {} ms before its sample", r.value, early / 10_000);
    }
}

/// One monitored item on `node` with the given sampling interval, queue size and filter.
async fn watch(s: &Arc<Session>, node: &str, sampling: f64, queue: u32, filter: ExtensionObject) -> Item {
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
            DataChangeCallback::new(move |dv, _| {
                if let Some(Variant::UInt16(v)) = dv.value {
                    let sampled = dv.source_timestamp.map(|t| t.ticks());
                    let arrived = DateTime::now().ticks();
                    sink.lock().unwrap().push(Report { at: Instant::now(), sampled, arrived, value: v });
                }
            }),
        )
        .await
        .unwrap();
    let res = s
        .create_monitored_items(
            sub,
            TimestampsToReturn::Both,
            vec![MonitoredItemCreateRequest {
                item_to_monitor: rv(&nid(&format!("SITE.PLC.{node}")), AttributeId::Value),
                monitoring_mode: MonitoringMode::Reporting,
                requested_parameters: MonitoringParameters {
                    client_handle: 1,
                    sampling_interval: sampling,
                    filter,
                    queue_size: queue,
                    discard_oldest: true,
                },
            }],
        )
        .await
        .unwrap();
    assert!(res[0].result.status_code.is_good());
    Item { seen }
}

fn set(r: &Rig, name: &str, v: i64) {
    let tv = good(Value::Int(v));
    assert!(r.writers[0].update([(name, &tv)]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_second_of_two_quick_changes_arrives_within_a_few_sampling_intervals() {
    let r = rig(1, |_| {}).await;
    let (s, _h) = connect(r.port).await;
    let item = watch(&s, "G.T0000", SAMPLING_MS, 1, ExtensionObject::null()).await;
    eventually("initial value", 5, || item.last().is_some()).await;
    set(&r, "G.T0000", 1);
    eventually("first change", 5, || item.last() == Some(1)).await;
    // inside the sampling interval of the value just reported
    set(&r, "G.T0000", 2);
    let took = eventually("second change", 3, || item.last() == Some(2)).await;
    // the next sample, plus one scan: not more than two intervals
    assert!(took <= Duration::from_millis(1100), "the second change took {took:?}");
    r.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_single_change_just_after_a_sample_arrives_at_the_next_sample_and_not_before() {
    let r = rig(1, |_| {}).await;
    let (s, _h) = connect(r.port).await;
    let item = watch(&s, "G.T0000", SAMPLING_MS, 1, ExtensionObject::null()).await;
    eventually("initial value", 5, || item.last().is_some()).await;
    set(&r, "G.T0000", 1);
    eventually("first change", 5, || item.last() == Some(1)).await;
    let reported = item.reports()[1];
    // a short while after that sample, one change only
    tokio::time::sleep(Duration::from_millis(100)).await;
    set(&r, "G.T0000", 2);
    eventually("the change", 3, || item.last() == Some(2)).await;
    let next = item.reports()[2];
    assert_paced(&[reported, next]);
    let took = next.at.duration_since(reported.at);
    assert!(took <= Duration::from_millis(1300), "late: {took:?}");
    r.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_burst_ends_on_its_last_value_and_never_runs_faster_than_the_interval() {
    let r = rig(1, |_| {}).await;
    let (s, _h) = connect(r.port).await;
    let item = watch(&s, "G.T0000", SAMPLING_MS, 10, ExtensionObject::null()).await;
    eventually("initial value", 5, || item.last().is_some()).await;
    for v in 1..=30 {
        set(&r, "G.T0000", v);
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    eventually("the last value", 4, || item.last() == Some(30)).await;
    // (the initial value is from before the burst; a server that ignored the interval would report every 40 ms)
    assert_paced(&item.reports()[1..]);
    // values never go back
    let vals = item.values();
    assert!(vals.windows(2).all(|w| w[0] <= w[1]), "out of order: {vals:?}");
    r.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_newest_value_wins_when_several_changes_arrive_inside_one_interval() {
    let r = rig(1, |_| {}).await;
    let (s, _h) = connect(r.port).await;
    let item = watch(&s, "G.T0000", SAMPLING_MS, 1, ExtensionObject::null()).await;
    eventually("initial value", 5, || item.last().is_some()).await;
    set(&r, "G.T0000", 1);
    eventually("first change", 5, || item.last() == Some(1)).await;
    for v in 2..=6 {
        set(&r, "G.T0000", v);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    eventually("the newest value", 3, || item.last() == Some(6)).await;
    // values 2..=5 were superseded inside the interval and, with a queue of one, are not reported
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(item.values().iter().filter(|v| **v > 1 && **v < 6).count(), 0, "{:?}", item.values());
    r.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_value_inside_the_deadband_is_not_reported_and_one_outside_it_is() {
    let r = rig(1, |_| {}).await;
    let (s, _h) = connect(r.port).await;
    let filter = ExtensionObject::from_message(DataChangeFilter {
        trigger: DataChangeTrigger::StatusValue,
        deadband_type: DeadbandType::Absolute as u32,
        deadband_value: 10.0,
    });
    let item = watch(&s, "G.T0000", SAMPLING_MS, 5, filter).await;
    eventually("initial value", 5, || item.last().is_some()).await;
    set(&r, "G.T0000", 100);
    eventually("a change beyond the deadband", 5, || item.last() == Some(100)).await;
    // inside the deadband, then beyond it, both inside the sampling interval
    set(&r, "G.T0000", 105);
    set(&r, "G.T0000", 150);
    eventually("the change beyond the deadband", 3, || item.last() == Some(150)).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(!item.values().contains(&105), "{:?}", item.values());
    // a change inside the deadband of 150 is never reported
    set(&r, "G.T0000", 155);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(item.last(), Some(150), "{:?}", item.values());
    r.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sampling_interval_zero_still_reports_every_change() {
    let r = rig(1, |c| c.min_sampling_interval_ms = 0).await;
    let (s, _h) = connect(r.port).await;
    let item = watch(&s, "G.T0000", 0.0, 10, ExtensionObject::null()).await;
    eventually("initial value", 5, || item.last().is_some()).await;
    for v in 1..=3 {
        set(&r, "G.T0000", v);
        eventually("the change", 3, || item.last() == Some(v as u16)).await;
    }
    assert_eq!(item.values().len(), 4);
    r.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn items_of_one_node_with_different_intervals_each_get_the_newest_value() {
    let r = rig(1, |_| {}).await;
    let (s, _h) = connect(r.port).await;
    let slow = watch(&s, "G.T0000", 1500.0, 1, ExtensionObject::null()).await;
    let fast = watch(&s, "G.T0000", 200.0, 1, ExtensionObject::null()).await;
    eventually("initial values", 5, || slow.last().is_some() && fast.last().is_some()).await;
    set(&r, "G.T0000", 1);
    eventually("first change", 5, || slow.last() == Some(1) && fast.last() == Some(1)).await;
    set(&r, "G.T0000", 2);
    eventually("fast item", 2, || fast.last() == Some(2)).await;
    eventually("slow item", 5, || slow.last() == Some(2)).await;
    r.stop().await;
}
