//! What the tests of the API share: a project in a directory of its own, three people with a token each, and requests put
//! to the router without a socket.
//!
//! ```text
//! let d = Dir::with_project(&project, NODE);
//! let a = Api::of(engine, &d);
//! a.get("/api/v1/channels").await.expect(401);
//! a.post("/api/v1/channels").by(ADMIN).at("old").json(json!({"name": "B"})).await.expect(412);
//! let made = a.edit("POST", "/api/v1/channels", json!({"name": "B"})).await.expect(201);
//! ```

use std::future::{Future, IntoFuture};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{request, HeaderMap, Request, StatusCode};
use axum::Router;
use serde_json::Value;
use tower::ServiceExt;

use opentag_api::{router, ApiOptions, Auth, EngineView};
use opentag_core::config::{ApiToken, Role};

/// The tokens of [`people`]: long enough to be found in a log that should not have them.
pub const ADMIN: &str = "secret-of-boss";
pub const OPERATOR: &str = "secret-of-shift";
pub const VIEWER: &str = "secret-of-wall";

/// `boss` is an admin, `shift` an operator, `wall` a viewer.
pub fn people() -> Auth {
    let token = |name: &str, role| ApiToken { name: name.into(), role, token_env: name.into() };
    let secret = |name: &str| match name {
        "boss" => Some(ADMIN.to_string()),
        "shift" => Some(OPERATOR.to_string()),
        "wall" => Some(VIEWER.to_string()),
        _ => None,
    };
    let tokens = [token("boss", Role::Admin), token("shift", Role::Operator), token("wall", Role::Viewer)];
    Auth::new(None, &tokens, secret).unwrap()
}

/// A project without a channel.
pub fn empty_project() -> Value {
    serde_json::json!({"version": 2, "channels": []})
}

/// A directory that is gone when the test is over.
pub struct Dir(PathBuf);

impl Dir {
    pub fn new() -> Self {
        static MADE: AtomicUsize = AtomicUsize::new(0);
        let name = format!("opentag-api-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn with_project(project: &Value, node: &str) -> Self {
        let dir = Self::new();
        std::fs::write(dir.join("project.json"), serde_json::to_string_pretty(project).unwrap()).unwrap();
        std::fs::write(dir.join("node.yaml"), node).unwrap();
        dir
    }

    /// A directory with the files of a version before the projects: they are not read, and nothing is made of them.
    pub fn with_the_old_layout() -> Self {
        let dir = Self::new();
        std::fs::write(dir.join("poller.yaml"), "instance: t\n").unwrap();
        std::fs::write(dir.join("devices.json"), r#"{"version": 1, "channels": []}"#).unwrap();
        dir
    }

    pub fn text(&self, name: &str) -> String {
        std::fs::read_to_string(self.join(name)).unwrap_or_default()
    }

    /// `project.json`.
    pub fn project(&self) -> Value {
        serde_json::from_str(&self.text("project.json")).unwrap()
    }

    /// The entries of the audit log, the oldest first.
    pub fn audited(&self) -> Vec<Value> {
        self.text("audit.jsonl").lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    /// What the entries of the audit log are about.
    pub fn actions(&self) -> Vec<String> {
        self.audited().iter().map(|entry| entry["action"].as_str().unwrap().to_string()).collect()
    }
}

impl Deref for Dir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Dir {
    /// Windows does not remove a file that the API has kept open: that is a fault, so the removal has to work.
    fn drop(&mut self) {
        let gone = std::fs::remove_dir_all(&self.0);
        if !std::thread::panicking() {
            gone.unwrap();
        }
    }
}

/// The API under test.
#[derive(Clone)]
pub struct Api(pub Router);

impl Api {
    /// The API of `engine` for [`people`], with the project in `dir` and its audit log in `audit.jsonl` there.
    pub fn of(engine: Arc<dyn EngineView>, dir: &Path) -> Self {
        Self::with(engine, people(), dir)
    }

    pub fn with(engine: Arc<dyn EngineView>, auth: Auth, dir: &Path) -> Self {
        let (config_dir, audit_path) = (Some(dir.to_path_buf()), Some(dir.join("audit.jsonl")));
        Self(router(engine, auth, ApiOptions { config_dir, audit_path, ..Default::default() }))
    }

    /// An API without a directory of a configuration.
    pub fn bare(engine: Arc<dyn EngineView>, auth: Auth) -> Self {
        Self(router(engine, auth, ApiOptions::default()))
    }

    pub fn ask(&self, method: &str, path: &str) -> Ask {
        let uri = path.replace(' ', "%20");
        Ask {
            router: self.0.clone(),
            asked: format!("{method} {path}"),
            host: Some("127.0.0.1:8080".into()),
            request: Request::builder().method(method).uri(uri),
            body: Body::empty(),
        }
    }

    pub fn get(&self, path: &str) -> Ask {
        self.ask("GET", path)
    }

    pub fn post(&self, path: &str) -> Ask {
        self.ask("POST", path)
    }

    pub fn put(&self, path: &str) -> Ask {
        self.ask("PUT", path)
    }

    pub fn patch(&self, path: &str) -> Ask {
        self.ask("PATCH", path)
    }

    pub fn delete(&self, path: &str) -> Ask {
        self.ask("DELETE", path)
    }

    /// What a viewer reads there.
    pub async fn read(&self, path: &str) -> Value {
        self.get(path).by(VIEWER).await.expect(200)
    }

    /// The revision of the project now.
    pub async fn revision(&self) -> String {
        revision(&self.read("/api/v1/project/status").await)
    }

    /// An edit of the project by the admin, with the revision of now.
    pub async fn edit(&self, method: &str, path: &str, body: impl Into<Option<Value>>) -> Answer {
        let ask = self.ask(method, path).by(ADMIN).at(&self.revision().await);
        let ask = match body.into() {
            Some(body) => ask.json(body),
            None => ask,
        };
        let answer = ask.await;
        if answer.status.is_success() {
            // a client sends the revision of the answer with its next edit
            assert_eq!(answer.body["revision"], self.revision().await, "{}", answer.asked);
        }
        answer
    }
}

/// A request that is being put together; `await` sends it.
#[must_use = "a request is sent when it is awaited"]
pub struct Ask {
    router: Router,
    asked: String,
    host: Option<String>,
    request: request::Builder,
    body: Body,
}

impl Ask {
    /// With this token. Without a call of `by` the request has none.
    pub fn by(self, token: &str) -> Self {
        self.header("Authorization", &format!("Bearer {token}"))
    }

    /// With this revision, or whatever the route compares, in `If-Match`.
    pub fn at(self, seen: &str) -> Self {
        self.header("If-Match", seen)
    }

    pub fn host(mut self, host: &str) -> Self {
        self.host = Some(host.into());
        self
    }

    /// As an HTTP/1.0 client may.
    pub fn without_host(mut self) -> Self {
        self.host = None;
        self
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.request = self.request.header(name, value);
        self
    }

    /// Without a `Content-Type`: only the first login asks for one.
    pub fn json(self, body: Value) -> Self {
        self.body(body.to_string())
    }

    pub fn body(mut self, body: impl Into<Body>) -> Self {
        self.body = body.into();
        self
    }
}

impl IntoFuture for Ask {
    type Output = Answer;
    type IntoFuture = Pin<Box<dyn Future<Output = Answer> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let request = self.host.into_iter().fold(self.request, |request, host| request.header("Host", host));
            let request = request.body(self.body).unwrap();
            let (parts, body) = self.router.oneshot(request).await.unwrap().into_parts();
            let bytes = to_bytes(body, 8 << 20).await.unwrap();
            let body = serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
            Answer { asked: self.asked, status: parts.status, headers: parts.headers, body }
        })
    }
}

#[must_use = "look at the status with `expect`"]
pub struct Answer {
    /// The method and the path.
    asked: String,
    pub status: StatusCode,
    pub headers: HeaderMap,
    /// The document, or the text when it is none.
    pub body: Value,
}

impl Answer {
    /// The body of an answer that must have this status.
    #[track_caller]
    pub fn expect(self, status: u16) -> Value {
        assert_eq!(self.status, status, "{}: {}", self.asked, self.body);
        self.body
    }

    /// A header, as text; empty when there is none.
    pub fn header(&self, name: &str) -> &str {
        assert!(self.headers.get_all(name).iter().count() <= 1, "{}: {name} is sent twice", self.asked);
        self.headers.get(name).map_or("", |value| value.to_str().unwrap())
    }
}

/// The revision an answer gives.
pub fn revision(body: &Value) -> String {
    body["revision"].as_str().unwrap().to_string()
}

/// The `detail` of a refusal that is a text.
pub fn detail(body: &Value) -> &str {
    body["detail"].as_str().unwrap_or_default()
}
