//! `api.request_refused` and `api.bind_failed` (D-079, #222): the fields, the one-line-a-second
//! limit per client and status, no secret in any line, and the bind-failure reasons.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use opentag_api::{bind_api, router, ApiOptions, RefusalLog};
use opentag_shared::child::Reason;
use tracing::field::{Field, Visit};
use tracing::subscriber::{set_default, set_global_default, DefaultGuard};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::Layer;

use crate::client::{people, Api, ADMIN, VIEWER};
use crate::engine::Engine;

/// One captured event: its level and fields (`message` included).
type Line = (Level, HashMap<String, String>);

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<Line>>>);

struct Fields<'a>(&'a mut HashMap<String, String>);

impl Visit for Fields<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_string(), value.to_string());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_string(), format!("{value:?}"));
    }
}

impl<S: Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut fields = HashMap::new();
        event.record(&mut Fields(&mut fields));
        self.0.lock().unwrap().push((*event.metadata().level(), fields));
    }
}

impl Capture {
    /// What this thread logs from now on, until the guard is dropped.
    fn start() -> (Self, DefaultGuard) {
        // An event that is first reached on a thread nobody listens on is switched off for the whole process as long as there is
        // one listener. The other tests run beside these: a listener for every thread keeps the events on.
        let _ = set_global_default(tracing_subscriber::registry());
        let capture = Self::default();
        let guard = set_default(tracing_subscriber::registry().with(capture.clone()));
        (capture, guard)
    }

    fn refused(&self) -> Vec<Line> {
        let of_refusals = |line: &&Line| line.1.get("message").is_some_and(|m| m == "api.request_refused");
        self.0.lock().unwrap().iter().filter(of_refusals).cloned().collect()
    }

    fn text(&self) -> String {
        format!("{:?}", self.0.lock().unwrap())
    }
}

/// An API that logs one refusal a second by this clock.
fn api(clock: &Arc<Mutex<f64>>) -> Api {
    let clock = clock.clone();
    let refusals = RefusalLog::new(1.0, Arc::new(move || *clock.lock().unwrap()));
    Api(router(Arc::new(Engine::default()), people(), ApiOptions { refusals, ..Default::default() }))
}

#[tokio::test]
async fn refusals_are_logged_once_each_with_who_and_no_secret() {
    let (log, _guard) = Capture::start();
    let a = api(&Arc::new(Mutex::new(10.0)));
    let wrong = "wrong-token-value";
    a.get("/channels").by(wrong).await.expect(401);
    a.post("/reload").by(VIEWER).header("X-OpenTag-Client", "ui").await.expect(403);
    a.post("/reload").by(ADMIN).header("Content-Length", "2097152").await.expect(413);
    a.post("/reload").by(ADMIN).await.expect(200);

    let lines = log.refused();
    let by_status: HashMap<&str, &Line> = lines.iter().map(|l| (l.1["status"].as_str(), l)).collect();
    assert_eq!(lines.len(), 3, "{lines:?}");
    let (l401, l403, l413) = (by_status["401"], by_status["403"], by_status["413"]);
    assert_eq!((l401.0, l403.0, l413.0), (Level::WARN, Level::WARN, Level::INFO));
    assert_eq!((l401.1["who"].as_str(), l401.1["via"].as_str()), ("unknown", "api"));
    assert_eq!((l403.1["who"].as_str(), l403.1["via"].as_str()), ("wall", "ui"));
    assert_eq!((l403.1["method"].as_str(), l403.1["path"].as_str()), ("POST", "/reload"));
    assert_eq!(l413.1["who"], "boss");
    for (_, fields) in &lines {
        for key in ["method", "path", "status", "who", "client", "via"] {
            assert!(fields.contains_key(key), "{key} missing in {fields:?}");
        }
        assert!(!fields.contains_key("suppressed"));
    }
    let text = log.text();
    for secret in [wrong, VIEWER, ADMIN] {
        assert!(!text.contains(secret), "{secret} reached a log line: {text}");
    }
}

#[tokio::test]
async fn a_flood_of_bad_tokens_costs_one_line_a_second() {
    let (log, _guard) = Capture::start();
    let clock = Arc::new(Mutex::new(50.0));
    let a = api(&clock);
    for _ in 0..6 {
        a.get("/channels").by("nope").await.expect(401);
    }
    assert_eq!(log.refused().len(), 1);
    *clock.lock().unwrap() = 51.5;
    a.get("/channels").by("nope").await.expect(401);
    let lines = log.refused();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1].1["suppressed"], "5", "the five dropped lines are counted on the next one");
}

#[tokio::test]
async fn bind_failures_name_their_reason() {
    let taken = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = taken.local_addr().unwrap().port();
    let e = bind_api("127.0.0.1", port).await.unwrap_err();
    assert_eq!(e.reason, Reason::InUse);
    assert!(e.message.starts_with(&format!("cannot bind 127.0.0.1:{port}")), "{}", e.message);
    // an address this host does not have
    assert_eq!(bind_api("192.0.2.77", 0).await.unwrap_err().reason, Reason::AddressUnavailable);
    assert_eq!(bind_api("not an address!", 0).await.unwrap_err().reason, Reason::BadAddress);
    assert!(bind_api("127.0.0.1", 0).await.is_ok());
}
