//! What a client may send and for how long: who asks is looked at first, then the length counts, and what is refused is not kept.
//! When the body is there, who asks is looked at again.

use std::future::IntoFuture;
use std::io::Error;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use futures_util::{stream, StreamExt};
use opentag_api::{router, ApiOptions};
use opentag_core::config::Role;
use opentag_testkit::wait::eventually;
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use tokio::time::Instant;

use crate::client::{
    accounts_in, add, auth_in, detail, empty_project, password, people, people_in, Answer, Api, Dir, ADMIN, VIEWER,
};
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
async fn who_asks_is_looked_at_before_the_body_and_the_body_has_a_cap() {
    let (a, engine) = api();
    let declared = |len: usize| len.to_string();
    // nobody: the body is not looked at, however wrong or large it is
    a.post("/reload").header("Content-Length", "9").body("{not json").await.expect(401);
    a.post("/reload").in_session("gone").header("Content-Length", &declared(5 * MIB)).await.expect(401);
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

/// A body that is held back holds one of the places of the API, and an open route takes one from anybody.
#[tokio::test(start_paused = true)]
async fn a_body_has_to_arrive_in_time() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let a = Api::of(Arc::new(Engine::default()), &d);
    a.session(ADMIN).await;
    let empty = Dir::with_project(&empty_project(), "instance: t\n");
    let new = Api::with(Arc::new(Engine::default()), auth_in(&empty), &empty);
    let setup = new.post("/api/v1/setup").header("X-OpenTag-Client", "ui").header("Content-Type", "application/json");
    for (ask, seconds) in [
        (a.post("/reload").by(ADMIN), 60),
        (a.post("/api/v1/project/import").by(ADMIN), 600),
        (a.post("/api/v1/login"), 10),
        (setup, 10),
    ] {
        let started = Instant::now();
        let refused = ask.body(endless()).await;
        assert_eq!(refused.header("Connection"), "close");
        assert_eq!(detail(&refused.expect(408)), format!("the request body did not arrive within {seconds} s"));
        assert_eq!(started.elapsed(), Duration::from_secs(seconds));
    }
}

#[tokio::test]
async fn the_login_takes_a_small_body_only() {
    let (a, _) = api();
    for ask in [
        a.post("/api/v1/login").header("Content-Length", "16385"),
        a.post("/api/v1/login").body(chunked(64 * 1024)),
        a.login(ADMIN, &"x".repeat(16 * 1024)),
    ] {
        let refused = ask.await;
        assert_eq!(refused.header("Connection"), "close");
        assert_eq!(detail(&refused.expect(413)), "request body larger than 16384 bytes");
    }
}

/// Somebody who expects to be removed sends all but the last byte of a request, and that byte days later. A change of the accounts is
/// looked at once more where it is made; for everything else this is the only look.
#[tokio::test]
async fn a_body_that_was_held_back_does_nothing_once_its_account_has_changed() {
    let user = json!({"name": "ghost", "role": "admin", "password": password("ghost")});
    let requests =
        [("/api/v1/users", user, "users.json"), ("/api/v1/channels", json!({"name": "ghost"}), "project.json")];
    for change in [
        Some(json!({"enabled": false})),
        Some(json!({"role": "viewer"})),
        Some(json!({"password": "another long one"})),
        Some(json!({"change_password": true})),
        None,
    ] {
        for ((path, document, file), is_session) in requests.iter().flat_map(|r| [(r, true), (r, false)]) {
            let d = Dir::with_project(&empty_project(), "instance: t\n");
            people_in(&d);
            add(&accounts_in(&d), "mallory", Role::Admin);
            let a = Api::with(Arc::new(Engine::default()), auth_in(&d), &d);
            let (rest, body) = held_back(document.clone());
            let ask = a.post(path).header("if-match", "*").body(body);
            let ask = if is_session { ask.by("mallory") } else { ask.basic("mallory", &password("mallory")) };
            let asked = tokio::spawn(ask.into_future());
            rest.is_waited_for().await;
            match &change {
                Some(change) => a.patch("/api/v1/users/mallory").by(ADMIN).json(change.clone()).await.expect(200),
                None => a.delete("/api/v1/users/mallory").by(ADMIN).await.expect(200),
            };
            rest.send();
            let refused = asked.await.unwrap().expect(401);
            assert_eq!(refused["reason"], "session_ended", "{path} after {change:?}");
            assert!(!d.text(file).contains("ghost"));
        }
    }
}

/// The page asks other things while it changes the password, and their session goes on.
#[tokio::test]
async fn a_body_on_its_way_survives_that_its_own_session_changes_the_password() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let a = Api::of(Arc::new(Engine::default()), &d);
    a.session(ADMIN).await;
    let (rest, body) = held_back(json!({"name": "ben", "role": "viewer", "password": password("ben")}));
    let asked = tokio::spawn(a.post("/api/v1/users").by(ADMIN).body(body).into_future());
    rest.is_waited_for().await;
    let own = json!({"current": password(ADMIN), "new": "my own long one"});
    a.put("/api/v1/account/password").by(ADMIN).json(own).await.expect(200);
    rest.send();
    asked.await.unwrap().expect(201);
}

/// What a client still has to send of a body.
struct Rest {
    is_asked: Arc<AtomicBool>,
    go_on: Arc<Semaphore>,
}

impl Rest {
    /// Until everything else has been read.
    async fn is_waited_for(&self) {
        eventually("the rest of the body is waited for", 20, || self.is_asked.load(Ordering::SeqCst)).await;
    }

    fn send(self) {
        self.go_on.add_permits(1);
    }
}

/// This document without its last byte, which [`Rest`] sends.
fn held_back(document: Value) -> (Rest, Body) {
    let mut text = document.to_string().into_bytes();
    let last = vec![text.pop().unwrap()];
    let rest = Rest { is_asked: Arc::default(), go_on: Arc::new(Semaphore::new(0)) };
    let (is_asked, go_on) = (rest.is_asked.clone(), rest.go_on.clone());
    let end = stream::once(async move {
        is_asked.store(true, Ordering::SeqCst);
        go_on.acquire().await.unwrap().forget();
        Ok::<_, Error>(last)
    });
    (rest, Body::from_stream(stream::iter([Ok(text)]).chain(end)))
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
    let a = Api::new(router(Arc::new(Engine::default()), people(), options));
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
