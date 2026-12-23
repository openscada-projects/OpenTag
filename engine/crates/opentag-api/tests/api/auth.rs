//! Who may ask for what: the tokens, the three roles, and an API that has no token yet.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use opentag_api::Auth;
use opentag_core::config::{ApiToken, Role};
use serde_json::json;

use crate::client::{detail, empty_project, people, Api, Dir, ADMIN, OPERATOR, VIEWER};
use crate::engine::{api, Engine};

const READ_ONCE: &str = "/devices/Site 001/8 PUMP/read-once";

#[tokio::test]
async fn a_token_is_needed_for_everything_that_is_not_open() {
    let (a, _) = api();
    for (method, path) in [
        ("GET", "/channels"),
        ("GET", "/devices/Site 001/8 PUMP"),
        ("GET", "/devices/Site 001/8 PUMP/values"),
        ("POST", READ_ONCE),
        ("POST", "/reload"),
    ] {
        let refused = a.ask(method, path).await.expect(401);
        assert_eq!(detail(&refused), "missing or bad bearer token", "{path}");
        a.ask(method, path).by("wrong").await.expect(401);
        a.ask(method, path).by(ADMIN).await.expect(200);
    }
    // that a path does not exist is for those with a token to know
    a.get("/nothing").await.expect(401);
    a.get("/api/v1/nothing").await.expect(401);
    a.get("/nothing").by(ADMIN).await.expect(404);
    assert_eq!(a.get("/api/v1/auth-info").await.expect(200), json!({"open": false}), "and nothing else is said");
}

#[tokio::test]
async fn without_any_token_it_only_reads_and_only_for_this_machine() {
    let engine = Arc::new(Engine::default());
    let a = Api::bare(engine.clone(), Auth::default());
    for host in ["127.0.0.1:8080", "localhost:8080", "[::1]:8080", "LOCALHOST"] {
        a.get("/channels").host(host).await.expect(200);
    }
    // the rest of 127.0.0.0/8, what only looks like it, and what a page of another site sends (DNS rebinding)
    for host in ["127.0.0.2:8080", "localhost.evil.example", "0.0.0.0:8080", "evil.example:8080"] {
        let refused = a.get("/channels").host(host).await.expect(403);
        assert_eq!(detail(&refused), "no API token is configured: only requests to localhost are answered", "{host}");
    }
    for path in ["/reload", READ_ONCE] {
        let refused = a.post(path).await.expect(403);
        assert!(detail(&refused).starts_with("no API token is configured, so the API is read-only"), "{refused}");
    }
    assert_eq!(engine.reloads.load(Ordering::SeqCst), 0);
    a.get("/health").host("evil.example").await.expect(200);
}

#[tokio::test]
async fn a_token_has_a_name_and_a_role() {
    let token = |name: &str, role| ApiToken { name: name.into(), role, token_env: name.into() };
    let specs = [token("ops", Role::Admin), token("wall", Role::Viewer)];
    let auth = Auth::new(Some("first-secret".into()), &specs, |name| Some(format!("{name}-secret"))).unwrap();
    let engine = Arc::new(Engine::default());
    let a = Api::bare(engine.clone(), auth);
    for secret in ["first-secret", "ops-secret", "wall-secret"] {
        a.get("/channels").by(secret).await.expect(200);
    }
    let refused = a.post("/reload").by("wall-secret").await.expect(403);
    assert_eq!(detail(&refused), "token 'wall' has role viewer: read-only");
    a.post(READ_ONCE).by("wall-secret").await.expect(403);
    a.post("/reload").by("ops-secret").await.expect(200);
    a.post("/reload").by("first-secret").await.expect(200);
    assert_eq!(engine.reloads.load(Ordering::SeqCst), 2);
    let me = a.get("/api/v1/whoami").by("first-secret").await.expect(200);
    assert_eq!((&me["name"], &me["role"]), (&json!("default"), &json!("admin")), "the token of api.token_env");

    let unknown = a.get("/channels").by("nope").await;
    assert_eq!(unknown.header("WWW-Authenticate"), "Bearer");
    unknown.expect(401);
    // with a token any host is answered: the token is the protection
    a.get("/channels").by("wall-secret").host("192.0.2.30:8080").await.expect(200);
    a.get("/channels").by("wall-secret").without_host().await.expect(200);
}

/// RFC 0002: an operator asks for writes and acknowledges alarms; besides that the role reads.
#[tokio::test]
async fn an_operator_reads_and_changes_no_configuration() {
    let (a, _) = api();
    let me = a.get("/api/v1/whoami").by(OPERATOR).await.expect(200);
    assert_eq!((&me["role"], &me["config_writable"]), (&json!("operator"), &json!(false)));
    a.get("/api/v1/status").by(OPERATOR).await.expect(200);
    let refused = a.post("/api/v1/reload").by(OPERATOR).await.expect(403);
    assert_eq!(detail(&refused), "token 'shift' has role operator: read-only");
    a.post("/api/v1/reload").by(ADMIN).await.expect(200);
}

#[tokio::test]
async fn whoami_says_whether_the_caller_can_change_the_configuration_or_why_not() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let a = Api::of(Arc::new(Engine::default()), &d);
    let me = a.get("/api/v1/whoami").by(ADMIN).await.expect(200);
    assert_eq!((&me["name"], &me["role"], &me["open"]), (&json!("boss"), &json!("admin"), &json!(false)));
    for what in ["config_writable", "streams_writable", "import_writable"] {
        assert_eq!(me[what], true, "{what}");
    }
    assert!(me.get("config_writable_reason").is_none(), "{me}");
    for (who, role) in [(VIEWER, "viewer"), (OPERATOR, "operator")] {
        let me = a.get("/api/v1/whoami").by(who).await.expect(200);
        for what in ["config_writable", "streams_writable", "import_writable"] {
            assert_eq!(me[what], false, "{role}: {what}");
        }
        assert!(me["config_writable_reason"].as_str().unwrap().contains(role), "{me}");
    }
    // without a configuration there is nothing to change
    let bare = Api::bare(Arc::new(Engine::default()), people());
    let me = bare.get("/api/v1/whoami").by(ADMIN).await.expect(200);
    assert_eq!(me["config_writable"], false);
    // without a token everybody is a viewer, and the reason says how to get further
    let open = Api::with(Arc::new(Engine::default()), Auth::default(), &d);
    let me = open.get("/api/v1/whoami").await.expect(200);
    assert_eq!((&me["config_writable"], &me["open"]), (&json!(false), &json!(true)));
    assert!(me["config_writable_reason"].as_str().unwrap().contains("api.tokens"), "{me}");
    // a file that says nothing is as writable as any other
    std::fs::write(d.join("project.json"), "{}").unwrap();
    let me = a.get("/api/v1/whoami").by(ADMIN).await.expect(200);
    assert_eq!((&me["config_writable"], me.get("config_writable_reason")), (&json!(true), None), "{me}");
}
