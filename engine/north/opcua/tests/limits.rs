//! IF-08: the configured limits are enforced with the OPC UA status codes, revised the way the specification allows,
//! and counted in the status the API and `/metrics` show.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use opcua::client::{DataChangeCallback, Session};
use opcua::types::{
    AttributeId, ExtensionObject, MonitoredItemCreateRequest, MonitoringMode, MonitoringParameters, NodeId, StatusCode,
    TimestampsToReturn,
};
use opentag_testkit::wait::eventually;

use common::*;

fn item(path: &str, handle: u32, queue: u32) -> MonitoredItemCreateRequest {
    MonitoredItemCreateRequest {
        item_to_monitor: rv(&nid(path), AttributeId::Value),
        monitoring_mode: MonitoringMode::Reporting,
        requested_parameters: MonitoringParameters {
            client_handle: handle,
            sampling_interval: 100.0,
            filter: ExtensionObject::null(),
            queue_size: queue,
            discard_oldest: true,
        },
    }
}

async fn subscribe(s: &Session, interval_ms: u64) -> Result<u32, StatusCode> {
    s.create_subscription(Duration::from_millis(interval_ms), 60, 10, 0, 0, true, DataChangeCallback::new(|_, _| {}))
        .await
        .map_err(|e| e.status())
}

#[tokio::test(flavor = "multi_thread")]
async fn session_number_n_plus_one_is_refused_with_bad_too_many_sessions_and_a_closed_one_frees_a_place() {
    let r = rig(3, |c| c.max_sessions = 2).await;
    let (a, _ha) = connect(r.port).await;
    let (b, _hb) = connect(r.port).await;
    let refused = try_connect(r.port).await.err().expect("the third session must be refused");
    assert_eq!(refused, StatusCode::BadTooManySessions);
    eventually("two sessions in the status", 20, || r.status.snapshot()["sessions"]["current"] == 2).await;
    let snap = r.status.snapshot();
    assert_eq!((snap["sessions"]["max"].as_i64(), snap["running"].as_bool()), (Some(2), Some(true)));
    // the numbers are the metrics too
    assert!(opentag_core::metrics::render().contains("opcua_sessions"));
    a.disconnect().await.unwrap();
    eventually("a place is free again", 20, || r.status.sessions() <= 1).await;
    let (c, _hc) = connect(r.port).await;
    assert!(read_attr(&c, &nid("SITE.PLC.Raw"), AttributeId::Value).await.status.unwrap().is_good());
    drop(b);
    r.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn subscription_n_plus_one_is_refused_with_bad_too_many_subscriptions() {
    let r = rig(3, |c| c.max_subscriptions_per_session = 2).await;
    let (s, _h) = connect(r.port).await;
    subscribe(&s, 200).await.unwrap();
    subscribe(&s, 200).await.unwrap();
    assert_eq!(subscribe(&s, 200).await.unwrap_err(), StatusCode::BadTooManySubscriptions);
    // the limit is per session: another session has its own two
    let (s2, _h2) = connect(r.port).await;
    subscribe(&s2, 200).await.unwrap();
    eventually("three subscriptions counted", 20, || r.status.snapshot()["subscriptions"]["current"] == 3).await;
    r.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_monitored_item_cap_is_server_wide_and_refuses_item_by_item() {
    let r = rig(8, |c| {
        c.max_monitored_items = 5;
        c.max_monitored_items_per_subscription = 4;
    })
    .await;
    let (s1, _h1) = connect(r.port).await;
    let (s2, _h2) = connect(r.port).await;
    let (sub1, sub2) = (subscribe(&s1, 200).await.unwrap(), subscribe(&s2, 200).await.unwrap());
    let req = |from: usize, n: usize| -> Vec<MonitoredItemCreateRequest> {
        (from..from + n).map(|i| item(&format!("SITE.PLC.G.T{i:04}"), i as u32 + 1, 1)).collect()
    };
    // 3 of 5 in the first session
    let a = s1.create_monitored_items(sub1, TimestampsToReturn::Both, req(0, 3)).await.unwrap();
    assert!(a.iter().all(|i| i.result.status_code.is_good()));
    // 2 left for the second session: the third item of three is refused alone
    let b = s2.create_monitored_items(sub2, TimestampsToReturn::Both, req(3, 3)).await.unwrap();
    let codes: Vec<StatusCode> = b.iter().map(|i| i.result.status_code).collect();
    assert_eq!(codes, [StatusCode::Good, StatusCode::Good, StatusCode::BadTooManyMonitoredItems]);
    let snap = r.status.snapshot();
    assert_eq!(
        (snap["monitored_items"]["current"].as_u64(), snap["monitored_items"]["refused"].as_u64()),
        (Some(5), Some(1))
    );
    // deleting items frees room
    let ids: Vec<u32> = a.iter().map(|i| i.result.monitored_item_id).collect();
    s1.delete_monitored_items(sub1, &ids[..2]).await.unwrap();
    let again = s2.create_monitored_items(sub2, TimestampsToReturn::Both, req(6, 2)).await.unwrap();
    assert!(
        again.iter().all(|i| i.result.status_code.is_good()),
        "{:?}",
        again.iter().map(|i| i.result.status_code).collect::<Vec<_>>()
    );
    // closing a session returns what it held
    s2.disconnect().await.unwrap();
    eventually("the closed session's items are gone", 20, || r.status.snapshot()["monitored_items"]["current"] == 1)
        .await;
    // the per-subscription cap refuses a whole request that would exceed it
    let sub = subscribe(&s1, 200).await.unwrap();
    let e = s1.create_monitored_items(sub, TimestampsToReturn::Both, req(0, 5)).await;
    assert_eq!(e.err().map(|e| e.status()), Some(StatusCode::BadTooManyMonitoredItems));
    r.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn queue_size_and_publishing_interval_are_revised_to_the_limits() {
    let r = rig(2, |c| {
        c.max_queue_size = 3;
        c.min_publishing_interval_ms = 500;
    })
    .await;
    let (s, _h) = connect(r.port).await;
    let sub = subscribe(&s, 50).await.unwrap();
    let revised = s.subscription_state().lock().get(sub).map(|x| x.publishing_interval());
    assert_eq!(revised, Some(Duration::from_millis(500)), "50 ms asked, the minimum is 500 ms");
    let res =
        s.create_monitored_items(sub, TimestampsToReturn::Both, vec![item("SITE.PLC.G.T0000", 1, 50)]).await.unwrap();
    assert_eq!(res[0].result.revised_queue_size, 3);
    r.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_node_cannot_be_monitored() {
    let r = rig(1, |_| {}).await;
    let (s, _h) = connect(r.port).await;
    let sub = subscribe(&s, 200).await.unwrap();
    let res = s.create_monitored_items(sub, TimestampsToReturn::Both, vec![item("SITE.PLC.Nope", 1, 1)]).await.unwrap();
    assert_eq!(res[0].result.status_code, StatusCode::BadNodeIdUnknown);
    assert_eq!(r.status.snapshot()["monitored_items"]["current"], 0);
    let _: NodeId = nid("x");
    let _ = (Arc::new(AtomicUsize::new(0)), Ordering::Relaxed);
    r.stop().await;
}
