//! What a handler answers with: a document, or a [`Problem`].

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use opentag_core::config::reader::{apply_query, CollectionQuery, ReadError};
use opentag_core::config::writes::WriteFailure;

/// What a handler gives back. The `Err` is an answer too, with its status and its text: a handler leaves with `?`.
pub(crate) type Answer = Result<Response, Problem>;

/// An answer that is not what was asked for: a refusal or a failure. A failure of the engine or of the configuration
/// becomes one by its `From`, which is with the routes that can meet it.
#[derive(Debug)]
pub(crate) struct Problem(Box<Response>);

impl Problem {
    /// `{"detail": text}`.
    pub fn new(status: StatusCode, text: impl Into<String>) -> Self {
        Self::with_body(status, json!({"detail": text.into()}))
    }

    /// `{"detail": text, "reason": reason}`: the text is for people, the reason a word for programs.
    pub fn because(status: StatusCode, reason: &str, text: impl Into<String>) -> Self {
        Self::with_body(status, json!({"detail": text.into(), "reason": reason}))
    }

    pub fn with_body(status: StatusCode, body: Value) -> Self {
        Self(Box::new((status, Json(body)).into_response()))
    }

    /// 422 that names one thing of the request: `{"detail": [{"loc": ["body", "id"], "msg", "type"}]}`.
    pub fn invalid(loc: &[&str], msg: impl Into<String>) -> Self {
        Self::invalid_as("value_error", loc, msg)
    }

    /// [`Problem::invalid`] with the `type` that says what kind of mistake it is.
    pub fn invalid_as(kind: &str, loc: &[&str], msg: impl Into<String>) -> Self {
        let fault = json!({"loc": loc, "msg": msg.into(), "type": kind});
        Self::with_body(StatusCode::UNPROCESSABLE_ENTITY, json!({"detail": [fault]}))
    }

    /// The faults one by one when there are some, else the text.
    fn of_config(status: u16, errors: Vec<Value>, message: String) -> Self {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        if errors.is_empty() {
            Self::new(status, message)
        } else {
            Self::with_body(status, json!({"detail": errors, "message": message}))
        }
    }

    pub fn with_header(mut self, name: header::HeaderName, value: HeaderValue) -> Self {
        self.0.headers_mut().insert(name, value);
        self
    }

    /// `Connection: close`: the body of the request was not read to its end and cannot be skipped, so the connection ends.
    pub fn closing(self) -> Self {
        self.with_header(header::CONNECTION, HeaderValue::from_static("close"))
    }

    pub fn status(&self) -> StatusCode {
        self.0.status()
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        *self.0
    }
}

impl From<ReadError> for Problem {
    fn from(e: ReadError) -> Self {
        Self::of_config(e.status, e.errors, e.message)
    }
}

impl From<WriteFailure> for Problem {
    fn from(f: WriteFailure) -> Self {
        Self::of_config(f.status, f.errors, f.message)
    }
}

/// The document as it is.
pub(crate) fn json<T>(body: T) -> Answer
where
    Json<T>: IntoResponse,
{
    Ok(Json(body).into_response())
}

/// The document with its `revision` also as the `ETag`: what a client sends back as `If-Match`.
pub(crate) fn revised(body: Value) -> Answer {
    let revision = body.get("revision").and_then(Value::as_str).unwrap_or_default().to_string();
    at_revision(&revision, body)
}

/// The document, read at `revision`, which is only in the `ETag`.
pub(crate) fn at_revision<T>(revision: &str, body: T) -> Answer
where
    Json<T>: IntoResponse,
{
    let mut answer = Json(body).into_response();
    if !revision.is_empty() {
        put_header(&mut answer, header::ETAG, &format!("\"{revision}\""));
    }
    Ok(answer)
}

/// What `query` asks for of a list of the configuration: `{<key>, total, limit, offset, revision}`. `items` is the whole
/// list, `sort` the fields it can be sorted by.
pub(crate) fn page(key: &str, items: Value, revision: &Value, query: &CollectionQuery, sort: &[&str]) -> Answer {
    let items = if let Value::Array(items) = items { items } else { Vec::new() };
    let page = apply_query(items, query, sort)?;
    revised(json!({key: page.items, "total": page.total, "limit": page.limit, "offset": page.offset,
                   "revision": revision}))
}

/// Set a header to a text; one a header cannot carry leaves it out.
pub(crate) fn put_header(answer: &mut Response, name: header::HeaderName, text: &str) {
    if let Ok(value) = HeaderValue::from_str(text) {
        answer.headers_mut().insert(name, value);
    }
}

/// A text as the messages quote it: `'X'`, and `"it's"` when there is a quote in it.
pub(crate) fn quoted(text: &str) -> String {
    if text.contains('\'') && !text.contains('"') {
        format!("\"{text}\"")
    } else {
        format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}
