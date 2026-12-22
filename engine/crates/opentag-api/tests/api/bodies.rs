//! What a client may send: the token is asked for first, then the length counts, and what is refused is not kept.

use std::io::Error;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use futures_util::{stream, StreamExt};
use opentag_api::{router, ApiOptions};
use serde_json::json;
use tokio::time::Instant;

use crate::client::{detail, empty_project, people, Answer, Api, Dir, ADMIN, VIEWER};
use crate::engine::{api, Engine};

const MIB: usize = 1024 * 1024;

/// A body in chunks, without its length being said.
fn chunked(len: usize) -> Body {
    const CHUNK: usize = 64 * 1024;
    let chunks = (0..len.div_ceil(CHUNK)).map(|_| Ok::<_, Error>(vec![b'x'; CHUNK]));
    Body::from_stream(stream::iter(chunks))
}

/// A body of which nothing ever comes.
fn endless() -> Body {
    Body::from_stream(stream::pending::<Result<Vec<u8>, Error>>())
}

#[tokio::test]
async fn the_token_is_asked_for_before_the_body_and_the_body_has_a_cap() {
    let (a, engine) = api();
    let declared = |len: usize| len.to_string();
    // nobody: the body is not looked at, however wrong or large it is
    a.post("/reload").header("Content-Length", "9").body("{not json").await.expect(401);
    a.post("/reload").by("wrong").header("Content-Length", &declared(5 * MIB)).await.expect(401);
    // too large: by its declared length, or while it is read
    let refused = a.post("/reload").by(ADMIN).header("Content-Length", &declared(MIB + 1)).await.expect(413);
    assert_eq!(detail(&refused), "request body larger than 1048576 bytes");
    let refused = a.post("/reload").by(ADMIN).body(chunked(MIB + 1)).await.expect(413);
    assert_eq!(detail(&refused), "request body larger than 1048576 bytes");
    assert_eq!(engine.reloads.load(Ordering::SeqCst), 0);
    a.post("/reload").by(ADMIN).header("Content-Length", "2").body("{}").await.expect(200);
}

#[tokio::test(start_paused = true)]
async fn what_is_left_of_a_refused_body_is_skipped_within_bounds() {
    let (a, _) = api();
    let closes = |answer: Answer| {
        assert_eq!(answer.header("Connection"), "close", "the rest of the body cannot be skipped");
        answer.expect(413);
    };
    let declared = |len: usize| a.post("/reload").by(ADMIN).header("Content-Length", &len.to_string());
    closes(declared(MIB + 1).await);
    // a client that stops in the middle is not waited for: five seconds
    let stops = stream::iter([Ok::<_, Error>(vec![b'x'; MIB + 1])]).chain(stream::pending());
    let started = Instant::now();
    closes(a.post("/reload").by(ADMIN).body(Body::from_stream(stops)).await);
    let waited = started.elapsed();
    assert!((Duration::from_secs(5)..Duration::from_secs(10)).contains(&waited), "{waited:?}");
    // one that is declared larger than 8 MiB is refused without reading a byte of it
    let started = Instant::now();
    closes(declared(8 * MIB + 1).body(endless()).await);
    assert_eq!(started.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn an_open_path_and_options_take_no_body() {
    let (a, _) = api();
    a.get("/health").await.expect(200);
    a.get("/health").header("Content-Length", "0").await.expect(200);
    // refused at once: a read of this body would never end
    for (method, path, length) in
        [("GET", "/health", Some("5")), ("GET", "/metrics", None), ("OPTIONS", "/reload", Some("3"))]
    {
        let mut ask = a.ask(method, path).body(endless());
        if let Some(length) = length {
            ask = ask.header("Content-Length", length);
        }
        let started = Instant::now();
        let refused = ask.await;
        assert_eq!(refused.header("Connection"), "close", "{method} {path}");
        refused.expect(413);
        assert_eq!(started.elapsed(), Duration::ZERO);
    }
}

/// The export of a plant is several MiB; every other route keeps 1 MiB.
#[tokio::test]
async fn the_import_routes_have_a_larger_cap_of_their_own() {
    let import = "/api/v1/project/import";
    let options = ApiOptions { import_max_bytes: Some(3 * MIB), ..Default::default() };
    let a = Api(router(Arc::new(Engine::default()), people(), options));
    // over 1 MiB: the importer judges it, not the cap
    for ask in [
        a.post("/api/v1/project/import?stage=true").body(vec![b'x'; 2 * MIB]),
        a.post("/api/v1/project/import/abc/apply").body(chunked(2 * MIB)),
    ] {
        assert_ne!(ask.by(ADMIN).await.status, 413);
    }
    // over the cap of the import: the answer says which one it was and how to change it
    for body in [Body::from(vec![b'x'; 3 * MIB + 1]), chunked(4 * MIB)] {
        let refused = a.post(import).by(ADMIN).body(body).await.expect(413);
        let text = detail(&refused);
        assert!(text.contains("larger than 3145728 bytes") && text.contains("api.max_import_bytes"), "{text}");
    }
    for path in
        ["/api/v1/channels", "/api/v1/streams", "/api/v1/streams/_preview", "/reload", "/api/v1/project/imports"]
    {
        let refused = a.post(path).by(ADMIN).body(vec![b'x'; MIB + 1]).await.expect(413);
        assert_eq!(detail(&refused), "request body larger than 1048576 bytes", "{path}");
    }
    // the role is refused before any of it is read
    a.post(import).by(VIEWER).body(vec![b'x'; 2 * MIB]).await.expect(403);

    // the default is enough for a plant: 64 MiB
    let (a, _) = api();
    let declared = |len: usize| a.post(import).by(ADMIN).header("Content-Length", &len.to_string());
    assert_ne!(declared(64 * MIB).await.status, 413);
    declared(64 * MIB + 1).await.expect(413);
}

/// The extractors of axum have a cap of their own, 2 MiB: a KEPServerEX project of 7.2 MiB got "Failed to buffer the
/// request body: length limit exceeded" from the handler although the guard had let it through.
#[tokio::test]
async fn an_import_the_size_of_a_plant_reaches_the_importer() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let a = Api::of(Arc::new(Engine::default()), &d);
    let no_project = json!({"junk": "x".repeat(7 * MIB + MIB / 2)});
    for path in ["/api/v1/project/import?stage=true", "/api/v1/project/import"] {
        let refused = a.post(path).by(ADMIN).json(no_project.clone()).await.expect(422);
        assert!(!refused.to_string().contains("buffer the request body"), "{path}: {refused}");
    }
}
