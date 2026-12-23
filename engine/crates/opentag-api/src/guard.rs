//! In front of every route and of the 404: who asks, and how much they may send.
//!
//! Who asks is decided from the headers, before a byte of the body is read. Then the body is read, up to its cap: a
//! handler gets it whole. A request that goes no further is answered here and leaves a line in the log
//! ([`refusals`](crate::refusals)).
//!
//! An open path takes no body at all, so nobody without a token makes the server keep or skip anything. The one
//! exception is the [first login](crate::routes::setup).

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::{Body, HttpBody};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use http_body_util::BodyExt;

use opentag_core::config::Role;

use crate::answer::Problem;
use crate::auth::Refused;
use crate::extract::Caller;
use crate::paths;
use crate::refusals::UNKNOWN;
use crate::routes::{live, setup};
use crate::state::App;

/// The cap of a request's body.
pub(crate) const BODY_MAX: usize = 1024 * 1024;
/// The cap of the import routes, which `api.max_import_bytes` changes: the export of a plant is several MiB. The body is
/// held in memory, and only an admin gets this far.
pub(crate) const IMPORT_MAX: usize = 64 * 1024 * 1024;
/// How much of a refused body is read and dropped ([`drain`]); one declared larger is not read at all.
const DRAIN_MAX: u64 = 8 * 1024 * 1024;
/// How long that may take.
const DRAIN_TIME: Duration = Duration::from_secs(5);

/// A request that goes no further.
struct Stopped {
    problem: Problem,
    /// Whom the log names (`None` = unknown).
    who: Option<String>,
    /// What is left of the body, to be read and dropped before the answer.
    rest: Option<Body>,
}

impl From<Problem> for Stopped {
    fn from(problem: Problem) -> Self {
        Self { problem, who: None, rest: None }
    }
}

impl From<Refused> for Stopped {
    fn from(refused: Refused) -> Self {
        Self { problem: refused.problem, who: refused.who, rest: None }
    }
}

pub(crate) async fn guard(State(app): State<App>, req: Request, next: Next) -> Response {
    let (mut parts, body) = req.into_parts();
    let client = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|address| address.0.ip().to_string());
    let client = client.unwrap_or_else(|| UNKNOWN.to_string());
    let via = if is_the_ui(&parts.headers) { "ui" } else { "api" };
    let stopped = match admit(&app, &mut parts, body, &client, via).await {
        Ok(body) => return answered(next, Request::from_parts(parts, body)).await,
        Err(stopped) => stopped,
    };
    let (status, who) = (stopped.problem.status(), stopped.who.as_deref());
    // a body that broke off is nothing the API refused
    if status != StatusCode::BAD_REQUEST {
        app.refusals.refused(parts.method.as_str(), parts.uri.path(), status.as_u16(), who, &client, via);
    }
    if let Some(rest) = stopped.rest {
        drain(rest).await;
    }
    stopped.problem.into_response()
}

/// The answer of the handler. When a client closes its connection the server drops what it was waiting for, at whatever
/// `await` that has come to. For a read that is right: nobody wants the answer any more. A request that does something
/// runs to its end in a task of its own: half a reload leaves agents stopped, and the outcome of a write to a PLC has to
/// be recorded (D-724).
async fn answered(next: Next, req: Request) -> Response {
    if paths::is_read(req.method()) {
        return next.run(req).await;
    }
    tokio::spawn(next.run(req)).await.unwrap_or_else(|_| {
        let text = "the request failed, a fault of the engine: its output says where";
        Problem::new(StatusCode::INTERNAL_SERVER_ERROR, text).into_response()
    })
}

/// Is the client the web UI? It says so itself: enough for the log, and more than a page of another site can say without
/// a CORS preflight, which the API never grants.
pub(crate) fn is_the_ui(headers: &HeaderMap) -> bool {
    headers.get("x-opentag-client").and_then(|v| v.to_str().ok()) == Some("ui")
}

/// Let the request through: its body is read and its [`Caller`] is known.
async fn admit(app: &App, parts: &mut Parts, body: Body, client: &str, via: &'static str) -> Result<Body, Stopped> {
    let (method, path) = (&parts.method, parts.uri.path());
    if path == live::PATH {
        // asks for the token itself: a browser cannot send `Authorization` with a WebSocket
        return Ok(Body::empty());
    }
    let caller = |name: &str, role| Caller { name: name.into(), role, via, client: client.into() };
    let declared = parts.headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.trim().parse::<u64>().ok());

    let is_setup = path == setup::PATH && *method == Method::POST;
    if is_setup && app.auth.is_open() {
        setup::check_headers(&parts.headers)?;
        let body = read(body, declared, setup::BODY_MAX).await.map_err(|unread| match unread {
            Unread::Broken => broken(),
            Unread::TooLarge(_) => too_large("the setup request is larger than 16 KiB"),
        })?;
        parts.extensions.insert(caller("setup", Role::Admin));
        return Ok(body);
    }
    if *method == Method::OPTIONS || (paths::is_open(path) && !is_setup) {
        let has_body = declared.is_some_and(|n| n > 0)
            || parts.headers.contains_key(header::TRANSFER_ENCODING)
            || (!body.is_end_stream() && body.size_hint().exact() != Some(0));
        return if has_body { Err(too_large("this request takes no body").into()) } else { Ok(Body::empty()) };
    }

    let principal = app.auth.principal(method, path, &parts.headers)?;
    let stop = |problem, rest| Stopped { problem, who: Some(principal.name.clone()), rest };
    if paths::is_project_edit(method, path) {
        if let Some(active) = app.view.standby_peer() {
            let text = format!(
                "this node is a standby and copies the project of the active node: change it on the active node \
                 ({active})"
            );
            let rest = declared.is_some_and(|n| n <= DRAIN_MAX).then_some(body);
            return Err(stop(Problem::new(StatusCode::CONFLICT, text).closing(), rest));
        }
    }
    let (cap, hint) = if paths::is_import(method, path) {
        (app.import_max, " (set api.max_import_bytes in node.yaml to change the limit of the import routes)")
    } else {
        (BODY_MAX, "")
    };
    let body = read(body, declared, cap).await.map_err(|unread| match unread {
        Unread::Broken => stop(broken(), None),
        Unread::TooLarge(rest) => stop(too_large(format!("request body larger than {cap} bytes{hint}")), rest),
    })?;
    parts.extensions.insert(caller(&principal.name, principal.role));
    Ok(body)
}

fn too_large(text: impl Into<String>) -> Problem {
    Problem::new(StatusCode::PAYLOAD_TOO_LARGE, text).closing()
}

fn broken() -> Problem {
    Problem::new(StatusCode::BAD_REQUEST, "could not read the request body")
}

/// Why a body was not read to its end.
enum Unread {
    /// The connection broke off.
    Broken,
    /// It is over the cap. What is left of it, unless it is declared too large to be skipped.
    TooLarge(Option<Body>),
}

/// The whole body, if it is not over `cap` bytes.
async fn read(mut body: Body, declared: Option<u64>, cap: usize) -> Result<Body, Unread> {
    if let Some(declared) = declared.filter(|n| *n > cap as u64) {
        return Err(Unread::TooLarge((declared <= DRAIN_MAX).then_some(body)));
    }
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(frame) = body.frame().await {
        let Ok(data) = frame.map_err(|_| Unread::Broken)?.into_data() else { continue };
        if bytes.len() + data.len() > cap {
            return Err(Unread::TooLarge(Some(body)));
        }
        bytes.extend_from_slice(&data);
    }
    Ok(Body::from(bytes))
}

/// Read and drop what is left of a refused body, up to [`DRAIN_MAX`] bytes and for [`DRAIN_TIME`]. A server that closes
/// a socket with unread bytes makes the kernel send a reset, and the client sees "connection reset" where the answer
/// should be (nginx: lingering close).
async fn drain(mut rest: Body) {
    let mut seen: u64 = 0;
    let _ = tokio::time::timeout(DRAIN_TIME, async {
        while let Some(Ok(frame)) = rest.frame().await {
            seen += frame.into_data().map_or(0, |data| data.len() as u64);
            if seen > DRAIN_MAX {
                break;
            }
        }
    })
    .await;
}
