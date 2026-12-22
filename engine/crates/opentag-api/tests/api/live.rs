//! The live feed (`/api/v1/ws`) over a real socket: auth, origin, snapshots, conflated changes,
//! tag filters, devices that are not polled, resync of a slow reader (#164).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use opentag_api::{router, ApiOptions, Auth, EngineView, LiveCfg};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::Message;

/// The values of the devices, with the counter that says when they changed.
#[derive(Default)]
struct Devices(Mutex<HashMap<String, (u64, Value)>>);

impl Devices {
    fn set(&self, device: &str, values: Value) {
        let mut devices = self.0.lock().unwrap();
        let version = devices.get(device).map_or(0, |(version, _)| *version) + 1;
        devices.insert(device.into(), (version, values));
    }

    fn remove(&self, device: &str) {
        self.0.lock().unwrap().remove(device);
    }
}

impl EngineView for Devices {
    fn device_values(&self, device: &str) -> Option<Value> {
        self.0.lock().unwrap().get(device).map(|(_, values)| values.clone())
    }

    fn live_version(&self, device: &str) -> Option<u64> {
        self.0.lock().unwrap().get(device).map(|(version, _)| *version)
    }
}

fn tv(v: i64) -> Value {
    json!({"value": v, "quality": "good", "source_ts": "2026-01-01T00:00:00Z"})
}

async fn start(devices: Arc<Devices>, auth: Auth, cors: &[&str], live: LiveCfg) -> SocketAddr {
    let cors_origins = cors.iter().map(|s| s.to_string()).collect();
    let app = router(devices, auth, ApiOptions { cors_origins, live, ..Default::default() });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    addr
}

fn quick() -> LiveCfg {
    LiveCfg { conflate: Duration::from_millis(60), tick: Duration::from_millis(10), ..LiveCfg::default() }
}

/// A connection of the token "tok" to a server with these devices.
async fn connected(devices: &Arc<Devices>, live: LiveCfg) -> Ws {
    let addr = start(devices.clone(), Auth::single("tok"), &[], live).await;
    connect(addr, TOK, &[]).await.unwrap()
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(addr: SocketAddr, protocols: &str, extra: &[(&str, &str)]) -> Result<Ws, u16> {
    let mut req = format!("ws://{addr}/api/v1/ws").into_client_request().unwrap();
    req.headers_mut().insert("Sec-WebSocket-Protocol", HeaderValue::from_str(protocols).unwrap());
    for (k, v) in extra {
        req.headers_mut().insert(HeaderName::from_bytes(k.as_bytes()).unwrap(), HeaderValue::from_str(v).unwrap());
    }
    match tokio_tungstenite::connect_async(req).await {
        Ok((ws, _)) => Ok(ws),
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => Err(r.status().as_u16()),
        Err(e) => panic!("{e}"),
    }
}

async fn next(ws: &mut Ws) -> Value {
    // generous bound: only a hung feed trips it
    let m = tokio::time::timeout(Duration::from_secs(10), ws.next()).await.expect("no message").unwrap().unwrap();
    serde_json::from_str(m.to_text().unwrap()).unwrap()
}

async fn sub(ws: &mut Ws, v: Value) {
    ws.send(Message::Text(v.to_string().into())).await.unwrap();
}

fn names(m: &Value) -> Vec<String> {
    let mut n: Vec<String> =
        m["changes"].as_array().unwrap().iter().map(|c| c["tag"].as_str().unwrap().into()).collect();
    n.sort();
    n
}

const TOK: &str = "opentag.v1, opentag.bearer.dG9r"; // the token "tok"

#[tokio::test]
async fn subscribe_snapshot_then_only_changes() {
    let devices = Arc::new(Devices::default());
    devices.set("S/D", json!({"a": tv(1), "b": tv(2)}));
    let mut ws = connected(&devices, quick()).await;
    sub(&mut ws, json!({"subscribe": {"devices": ["S/D"]}})).await;
    let ack = next(&mut ws).await;
    assert_eq!(ack["type"], "subscribed");
    assert_eq!(ack["devices"], json!(["S/D"]));
    assert_eq!(ack["conflate_ms"], 60);
    let snap = next(&mut ws).await;
    assert_eq!((snap["type"].as_str(), names(&snap)), (Some("snapshot"), vec!["a".into(), "b".into()]));
    assert_eq!(snap["changes"][0]["quality"], "good");

    devices.set("S/D", json!({"a": tv(1), "b": tv(3)}));
    let ch = next(&mut ws).await;
    assert_eq!((ch["type"].as_str(), names(&ch)), (Some("changes"), vec!["b".into()]));
    assert_eq!(ch["changes"][0]["value"], 3);
}

#[tokio::test]
async fn tag_filter_only_sends_the_tags_asked_for() {
    let devices = Arc::new(Devices::default());
    devices.set("S/D", json!({"a": tv(1), "b": tv(2)}));
    let mut ws = connected(&devices, quick()).await;
    sub(&mut ws, json!({"subscribe": {"tags": [{"device": "S/D", "tag": "a"}, {"device": "S/D", "tag": "nope"}]}}))
        .await;
    assert_eq!(next(&mut ws).await["type"], "subscribed");
    let snap = next(&mut ws).await;
    assert_eq!(names(&snap), vec!["a"]);
    assert_eq!(snap["missing"], json!(["nope"]));
    devices.set("S/D", json!({"a": tv(1), "b": tv(9)})); // b is not ours: nothing arrives
    devices.set("S/D", json!({"a": tv(5), "b": tv(9)}));
    let ch = next(&mut ws).await;
    assert_eq!((ch["type"].as_str(), names(&ch)), (Some("changes"), vec!["a".into()]));
}

#[tokio::test]
async fn a_device_that_is_not_polled_is_unavailable_and_recovers() {
    let devices = Arc::new(Devices::default());
    let mut ws = connected(&devices, quick()).await;
    sub(&mut ws, json!({"subscribe": {"devices": ["S/GHOST"]}})).await;
    assert_eq!(next(&mut ws).await["type"], "subscribed");
    assert_eq!(next(&mut ws).await["type"], "unavailable");
    devices.set("S/GHOST", json!({"a": tv(1)}));
    let snap = next(&mut ws).await;
    assert_eq!((snap["type"].as_str(), names(&snap)), (Some("snapshot"), vec!["a".into()]));
    devices.remove("S/GHOST");
    assert_eq!(next(&mut ws).await["type"], "unavailable");
}

#[tokio::test]
async fn bad_messages_get_an_error_and_the_connection_stays() {
    let mut ws = connected(&Arc::default(), quick()).await;
    ws.send(Message::Text("not json".into())).await.unwrap();
    let e = next(&mut ws).await;
    assert_eq!(e["type"], "error");
    assert!(e["detail"].as_str().unwrap().contains("subscribe"), "{e}");
    sub(&mut ws, json!({"subscribe": {"devices": []}})).await;
    assert_eq!(next(&mut ws).await["type"], "subscribed");
}

#[tokio::test]
async fn auth_and_origin_are_checked_before_the_upgrade() {
    let addr = start(Arc::default(), Auth::single("tok"), &["https://app.example"], quick()).await;
    assert_eq!(connect(addr, "opentag.v1", &[]).await.err(), Some(401));
    assert_eq!(connect(addr, "opentag.v1, opentag.bearer.d3Jvbmc", &[]).await.err(), Some(401)); // "wrong"
    assert_eq!(connect(addr, "opentag.v1, opentag.bearer.%%%", &[]).await.err(), Some(401));
    assert!(connect(addr, "opentag.v1", &[("Authorization", "Bearer tok")]).await.is_ok());
    let own = format!("http://{addr}");
    assert!(connect(addr, TOK, &[("Origin", "https://app.example")]).await.is_ok());
    assert!(connect(addr, TOK, &[("Origin", own.as_str())]).await.is_ok());
    assert_eq!(connect(addr, TOK, &[("Origin", "https://evil.example")]).await.err(), Some(403));
}

#[tokio::test]
async fn open_mode_answers_loopback_only() {
    let addr = start(Arc::default(), Auth::default(), &[], quick()).await;
    assert!(connect(addr, "opentag.v1", &[]).await.is_ok());
    assert_eq!(connect(addr, "opentag.v1", &[("Host", "plc.example")]).await.err(), Some(403));
}

#[tokio::test]
async fn the_connection_cap_refuses_with_503() {
    let cfg = LiveCfg { max_connections: 1, ..quick() };
    let addr = start(Arc::default(), Auth::single("tok"), &[], cfg).await;
    let h = [("Authorization", "Bearer tok")];
    // many at once: one of them gets the place
    let tries = futures_util::future::join_all((0..8).map(|_| connect(addr, "opentag.v1", &h))).await;
    let (open, refused): (Vec<_>, Vec<_>) = tries.into_iter().partition(Result::is_ok);
    assert_eq!((open.len(), refused.len()), (1, 7));
    assert!(refused.into_iter().all(|r| r.err() == Some(503)));
    // and leaves it to the next one
    drop(open);
    let mut next = connect(addr, "opentag.v1", &h).await;
    for _ in 0..500 {
        if next.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        next = connect(addr, "opentag.v1", &h).await;
    }
    assert!(next.is_ok(), "the place of a client that has left is free");
}

/// The cap of a message counts for what a frame announces, not only for what has come: the rest of it may never come.
#[tokio::test]
async fn a_frame_over_the_cap_is_refused_by_its_head() {
    let mut ws = connected(&Arc::default(), quick()).await;
    let announced = 2 * 1024 * 1024u64;
    let mut head = vec![0x81, 0xff];
    head.extend(announced.to_be_bytes());
    head.extend([0; 4]);
    ws.get_mut().write_all(&head).await.unwrap();
    let ended = async { while let Some(Ok(_)) = ws.next().await {} };
    tokio::time::timeout(Duration::from_secs(10), ended).await.expect("the engine closes the connection");
}

#[tokio::test]
async fn a_reader_that_falls_behind_ends_on_the_newest_value() {
    let devices = Arc::new(Devices::default());
    devices.set("S/D", json!({"a": tv(0)}));
    let mut ws = connected(&devices, LiveCfg { conflate: Duration::ZERO, max_queue_bytes: 200, ..quick() }).await;
    sub(&mut ws, json!({"subscribe": {"devices": ["S/D"]}})).await;
    assert_eq!(next(&mut ws).await["type"], "subscribed");
    assert_eq!(next(&mut ws).await["type"], "snapshot");
    for i in 1..=50 {
        devices.set("S/D", json!({"a": tv(i)}));
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let mut last = 0;
    while last != 50 {
        let m = next(&mut ws).await;
        if let Some(c) = m["changes"].as_array().and_then(|c| c.first()) {
            last = c["value"].as_i64().unwrap();
        }
    }
}
