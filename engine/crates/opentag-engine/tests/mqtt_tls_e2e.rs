//! MQTT over TLS against a **real Mosquitto that lets nobody in without a certificate** (`require_certificate true`, D-825): the
//! `mqtt:` output of the node and an MQTT connection of the streams each show the one of their settings, and a broker and a node
//! that do not know each other say why. A certificate that is renewed on the disk is used without a restart.
//!
//! Ignored in the ordinary run because it needs the `mosquitto` program (`OPENTAG_TEST_MOSQUITTO` names it; else the PATH):
//! `cargo test -p opentag-engine --test mqtt_tls_e2e -- --ignored`. Without a broker of its own, the login over TLS is tested in
//! `opentag-north` (`mqtt/probe.rs`).

#![cfg(unix)]

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opentag_testkit::pki::{Authority, Signed};
use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS, TlsConfiguration, Transport};
use serde_json::{json, Value};

mod common;
use common::mosquitto::Mosquitto;
use common::{free_port, until, Node};

const HOSTS: [&str; 2] = ["127.0.0.1", "localhost"];

/// A broker that shows `own` and wants a certificate that `ca` signed.
fn broker(name: &str, ca: &Authority, own: &Signed) -> Mosquitto {
    let exe = Mosquitto::find().expect("the mosquitto program (OPENTAG_TEST_MOSQUITTO, or on the PATH)");
    let dir = std::env::temp_dir().join(format!("opentag-mqtt-tls-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // `user root`: started by root it would drop to an account that cannot read the key; anybody else's broker ignores it
    let settings = format!(
        "user root\npersistence false\ncafile {}\ncertfile {}\nkeyfile {}\nrequire_certificate true\n",
        ca.ca_file, own.certificate, own.private_key
    );
    Mosquitto::start(&exe, free_port(), &dir, &settings)
}

/// The topics that a client which is not the engine receives, from the moment it has subscribed.
fn topics(ca: &Authority, own: &Signed, port: u16) -> Arc<Mutex<BTreeSet<String>>> {
    let seen = Arc::new(Mutex::new(BTreeSet::new()));
    let mut options = MqttOptions::new("e2e-subscriber", "127.0.0.1", port);
    let tls = ca.client(Some(own), &rustls::version::TLS13);
    options.set_transport(Transport::Tls(TlsConfiguration::Rustls(tls)));
    let (client, mut events) = AsyncClient::new(options, 10);
    let (into, (up, is_up)) = (seen.clone(), std::sync::mpsc::channel());
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            client.subscribe("#", QoS::AtLeastOnce).await.unwrap();
            while let Ok(event) = events.poll().await {
                match event {
                    Event::Incoming(Packet::SubAck(_)) => up.send(()).unwrap(),
                    Event::Incoming(Packet::Publish(p)) => drop(into.lock().unwrap().insert(p.topic)),
                    _ => {}
                }
            }
        });
    });
    is_up.recv_timeout(Duration::from_secs(10)).expect("the test's own client is let in");
    seen
}

fn secure(port: u16, ca_file: &str, more: Value) -> Value {
    let mut c = json!({"type": "mqtt", "host": "127.0.0.1", "port": port, "tls": true, "ca_file": ca_file});
    c.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    c
}

fn own(signed: &Signed) -> Value {
    json!({"certificate": signed.certificate, "private_key": signed.private_key})
}

/// A counter, sent by the `mqtt:` output and by a stream over the connection `bus`.
fn project() -> Value {
    json!({"version": 2, "revision": 1, "name": "mqtt-tls",
    "channels": [{"name": "Sim", "devices": [{"id": "Sim/S1", "channel": "Sim", "name": "S1", "driver": "simulator",
        "host": "sim", "port": 0, "scan_ms": 200, "min_scan_ms": 200,
        "tags": [{"name": "N", "address": "COUNTER", "dtype": "int32"}]}]}],
    "streams": [{"id": "to-bus", "select": {"include": ["Sim/S1/N"]}, "trigger": {"kind": "on_change"},
        "shape": {"kind": "template", "content_type": "json", "template": "{\"n\":{{value | json}}}"},
        "sink": {"type": "mqtt", "connection": "bus", "topic": "streams/n"},
        "delivery": {"retry": {"initial_ms": 100, "max_ms": 500}}}]})
}

#[test]
#[ignore = "needs the mosquitto program"]
fn the_output_and_a_stream_show_their_certificates_and_a_refusal_says_why() {
    let (ca, other) = (Authority::new(), Authority::new());
    let server = ca.sign("broker");
    let mosquitto = broker("right", &ca, &server);
    let connections = json!({
        "bus": secure(mosquitto.port, &ca.ca_file, own(&ca.sign("streams"))),
        "wrong-ca": secure(mosquitto.port, &other.ca_file, own(&ca.sign("line-2"))),
        "no-certificate": secure(mosquitto.port, &ca.ca_file, json!({})),
        "stranger": secure(mosquitto.port, &ca.ca_file, own(&other.sign("stranger"))),
        "expired": secure(mosquitto.port, &ca.ca_file, own(&ca.sign_expired("expired", &HOSTS))),
    });
    let mut node = Node::prepare("mqtt-tls", project(), false);
    let mut mqtt = secure(mosquitto.port, &ca.ca_file, own(&ca.sign("node")));
    mqtt.as_object_mut().unwrap().remove("type");
    mqtt["client_id"] = json!("e2e");
    node.change_yaml("{host: 127.0.0.1, port: 1, client_id: e2e}", &mqtt.to_string());
    node.add_yaml(&format!("connections: {connections}\n"));

    let seen = topics(&ca, &ca.sign("subscriber"), mosquitto.port);
    node.start();
    until("a message of the output and one of the stream", 60, || {
        let seen = seen.lock().unwrap();
        seen.contains("streams/n") && seen.iter().any(|topic| topic.ends_with("/data"))
    });
    let (works, why) = node.try_connection("bus");
    assert!(works, "{why}");
    for (name, says) in [
        ("wrong-ca", "UnknownIssuer"),
        ("no-certificate", "set certificate and private_key"),
        ("stranger", "does not accept the certificate"),
        ("expired", "does not accept the certificate"),
    ] {
        let (works, why) = node.try_connection(name);
        eprintln!("{name}: {why}");
        // the reason of a server that closes at once can be lost on the way
        let lost = name != "wrong-ca" && why.contains("the server ended the connection: it may want a certificate");
        assert!(!works && (why.contains(says) || lost), "{name}: {why}");
    }
    node.stop();
}

#[test]
#[ignore = "needs the mosquitto program"]
fn a_certificate_that_is_renewed_on_the_disk_is_used_without_a_restart() {
    let ca = Authority::new();
    let mosquitto = broker("renewed", &ca, &ca.sign("broker"));
    let mine = ca.sign_expired("streams", &HOSTS);
    let mut node = Node::prepare("mqtt-renewed", project(), false);
    node.add_yaml(&format!("connections: {}\n", json!({"bus": secure(mosquitto.port, &ca.ca_file, own(&mine))})));
    let seen = topics(&ca, &ca.sign("subscriber"), mosquitto.port);
    node.start();
    until("messages that wait for a certificate the broker accepts", 60, || {
        node.get("/api/v1/north/streams-bus/outbox")["messages"].as_u64().unwrap_or(0) >= 5
    });
    assert!(seen.lock().unwrap().is_empty(), "nothing gets through: {seen:?}");
    // the same files, written again
    assert_eq!(ca.sign("streams").certificate, mine.certificate);
    until("the messages with the new certificate", 60, || seen.lock().unwrap().contains("streams/n"));
    node.stop();
}
