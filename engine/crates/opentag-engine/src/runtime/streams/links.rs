//! The connections the output streams deliver over (RFC 0006 §10.3): each has a link and an outbox of its own, `streams-<name>`.
//! Several streams can share one. A reload leaves a connection alone when nothing about it has changed.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use opentag_core::config::streams::{ConnectionCfg, MqttConnection, StreamSpec};
use opentag_core::config::{MqttCfg, PollerConfig};
use opentag_core::secrets;
use opentag_core::sync::lock;
use opentag_north::mqtt::{LinkOptions, MqttLink};
use opentag_north::plugin::Outbox;
use opentag_north::saf::{SafOptions, SafStatus};

use crate::runtime::outboxes;
use crate::streams::out::StreamOut;
use crate::streams::sinks::{sender_for, Secrets};

/// The smallest outbox of a connection. One whose streams are all not durable keeps only test messages.
const MIN_OUTBOX_BYTES: i64 = 1024 * 1024;
/// How long a link may take to end before it is aborted.
const STOP_GRACE: Duration = Duration::from_secs(1);

/// The open links by the name of their connection.
#[derive(Default)]
pub(super) struct Links(Mutex<BTreeMap<String, Link>>);

struct Link {
    /// What it was opened from.
    from: Value,
    via: Via,
    task: JoinHandle<()>,
    outbox: Outbox,
}

/// A session with another broker, or the drain of any other kind of connection.
enum Via {
    Mqtt(Arc<MqttLink>),
    Out(Arc<StreamOut>, CancellationToken),
}

impl Via {
    fn type_name(&self) -> &'static str {
        match self {
            Via::Mqtt(_) => "mqtt",
            Via::Out(out, _) => out.kind,
        }
    }

    /// An MQTT link is connected when its session is up; the others are in order until a send fails.
    fn connected(&self) -> bool {
        match self {
            Via::Mqtt(link) => link.connected(),
            Via::Out(out, _) => out.connected() != Some(false),
        }
    }

    fn last_error(&self) -> Option<String> {
        match self {
            Via::Mqtt(link) => link.last_error(),
            Via::Out(out, _) => out.last_error(),
        }
    }

    /// Messages sent since the link was opened; an MQTT session does not count them.
    fn delivered(&self) -> Option<u64> {
        match self {
            Via::Mqtt(_) => None,
            Via::Out(out, _) => Some(out.delivered()),
        }
    }

    fn stop(&self) {
        match self {
            Via::Mqtt(link) => link.stop(),
            Via::Out(_, stop) => stop.cancel(),
        }
    }
}

/// What a link says of itself now.
pub(super) struct LinkState {
    pub connected: bool,
    pub last_error: Option<String>,
    pub outbox: SafStatus,
}

/// What the streams that share a connection ask of it.
#[derive(Serialize)]
struct Needs {
    /// Room for what all its durable streams may keep.
    max_bytes: i64,
    /// The pauses between attempts, in ms: the shortest first one and the longest last one.
    retry: (i64, i64),
}

impl Needs {
    /// By connection, of the streams that are enabled.
    fn of(specs: &[StreamSpec]) -> BTreeMap<&str, Needs> {
        let mut all = BTreeMap::new();
        for spec in specs.iter().filter(|s| s.enabled) {
            let delivery = &spec.delivery;
            let needs = all.entry(spec.sink.connection()).or_insert(Needs { max_bytes: 0, retry: (i64::MAX, 0) });
            if delivery.durable {
                needs.max_bytes = needs.max_bytes.saturating_add(delivery.max_bytes);
            }
            let (first, last) = needs.retry;
            needs.retry = (first.min(delivery.retry.initial_ms), last.max(delivery.retry.max_ms));
        }
        all
    }
}

impl Links {
    /// Have a link open for every connection an enabled stream sends to, and no other. A link whose connection and needs did not
    /// change keeps running, with what is in its outbox.
    pub async fn open(&self, specs: &[StreamSpec], node: &PollerConfig) {
        let mut wanted = BTreeMap::new();
        for (name, needs) in Needs::of(specs) {
            let Some(connection) = node.connections.get(name) else { continue };
            // how often each secret has changed, not the secret
            let secrets: Vec<u64> = connection.variables().into_iter().map(secrets::changes).collect();
            let from = json!({"connection": connection, "secrets": secrets, "instance": node.instance,
                              "dir": node.streams.outbox_dir, "needs": needs, "saf": node.saf});
            wanted.insert(name, (connection, needs, from));
        }
        self.close(|name, link| wanted.get(name).is_none_or(|(_, _, from)| *from != link.from)).await;
        for (name, (connection, needs, from)) in wanted {
            if lock(&self.0).contains_key(name) {
                continue;
            }
            if let Some(link) = Link::open(name, connection, &needs, node, from) {
                lock(&self.0).insert(name.to_string(), link);
            }
        }
    }

    pub async fn close_all(&self) {
        self.close(|_, _| true).await;
    }

    /// Stop the links `gone` picks, wait for their tasks and close their outboxes.
    async fn close(&self, gone: impl Fn(&str, &Link) -> bool) {
        let gone: BTreeMap<String, Link> = {
            let mut links = lock(&self.0);
            let (gone, stay) = std::mem::take(&mut *links).into_iter().partition(|(name, link)| gone(name, link));
            *links = stay;
            gone
        };
        for mut link in gone.into_values() {
            link.via.stop();
            if tokio::time::timeout(STOP_GRACE, &mut link.task).await.is_err() {
                link.task.abort();
            }
            lock(&link.outbox).close();
        }
    }

    /// The open links by kind, for the sink that routes the messages of the streams.
    pub fn by_kind(&self) -> (HashMap<String, Arc<MqttLink>>, HashMap<String, Arc<StreamOut>>) {
        let (mut mqtt, mut outs) = (HashMap::new(), HashMap::new());
        for (name, link) in lock(&self.0).iter() {
            match &link.via {
                Via::Mqtt(link) => drop(mqtt.insert(name.clone(), link.clone())),
                Via::Out(out, _) => drop(outs.insert(name.clone(), out.clone())),
            }
        }
        (mqtt, outs)
    }

    pub fn states(&self) -> BTreeMap<String, LinkState> {
        let state = |link: &Link| (link.via.connected(), link.via.last_error(), link.outbox.clone());
        let now: Vec<_> = lock(&self.0).iter().map(|(name, link)| (name.clone(), state(link))).collect();
        // an outbox may be busy: it is asked while no lock on the links is held
        now.into_iter()
            .map(|(name, (connected, last_error, outbox))| {
                let outbox = lock(&outbox).status();
                (name, LinkState { connected, last_error, outbox })
            })
            .collect()
    }

    /// Is each link connected, by the name of its connection?
    pub fn connected(&self) -> Vec<(String, bool)> {
        lock(&self.0).iter().map(|(name, link)| (name.clone(), link.via.connected())).collect()
    }

    pub fn outboxes(&self) -> Vec<(String, Outbox)> {
        lock(&self.0).iter().map(|(name, link)| (agent_name(name), link.outbox.clone())).collect()
    }

    /// `connections` of `GET /api/v1/streams/_status`.
    pub fn status_json(&self) -> Vec<Value> {
        let line = |name: &str, via: &Via| {
            json!({"name": name, "type": via.type_name(), "agent": agent_name(name), "connected": via.connected(),
                   "last_error": via.last_error(), "delivered": via.delivered()})
        };
        lock(&self.0).iter().map(|(name, link)| line(name, &link.via)).collect()
    }
}

/// The agent a connection is in the list of outboxes and in the system tags.
pub(super) fn agent_name(connection: &str) -> String {
    format!("streams-{connection}")
}

impl Link {
    fn open(name: &str, connection: &ConnectionCfg, needs: &Needs, node: &PollerConfig, from: Value) -> Option<Link> {
        let agent = agent_name(name);
        let path = Path::new(&node.streams.outbox_dir).join(format!("{name}.sqlite"));
        let options = SafOptions::from_cfg(&agent, &node.saf);
        let outbox = outboxes::open(&agent, &path, needs.max_bytes.max(MIN_OUTBOX_BYTES), options);
        let (first, last) = needs.retry;
        let (via, task) = if let ConnectionCfg::Mqtt(broker) = connection {
            let seconds = |ms: i64| (ms as f64 / 1000.0).max(0.05);
            let options = LinkOptions {
                backoff_min_s: seconds(first),
                backoff_max_s: seconds(last),
                status_topic: false,
                ..LinkOptions::default()
            };
            let broker = mqtt_settings(name, broker, &node.instance);
            let link = Arc::new(MqttLink::new(broker, &node.instance, outbox.clone(), options));
            (Via::Mqtt(link.clone()), tokio::spawn(link.run()))
        } else {
            let pause = |ms: i64| Duration::from_millis(ms.max(10) as u64);
            let out = StreamOut::new(name, connection.kind(), outbox.clone(), &node.instance);
            let sender = sender_for(connection, &Secrets::of_node(connection))?;
            let stop = CancellationToken::new();
            let task = tokio::spawn(out.clone().run(sender, (pause(first), pause(last)), stop.clone()));
            (Via::Out(out, stop), task)
        };
        Some(Link { from, via, task, outbox })
    }
}

/// The settings of an MQTT connection as a link takes them.
pub(super) fn mqtt_settings(name: &str, connection: &MqttConnection, instance: &str) -> MqttCfg {
    let MqttConnection { host, port, tls, username, password_env, ca_file, certificate, private_key, client_id } =
        connection.clone();
    MqttCfg {
        host,
        port: i64::from(port),
        tls,
        ca_file,
        certificate,
        private_key,
        username,
        password_env,
        client_id: Some(client_id.unwrap_or_else(|| format!("{instance}-{name}"))),
        ..MqttCfg::default()
    }
}
