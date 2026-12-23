//! The first login: who may make it and from where, what it writes, and that it is made once.

use std::future::IntoFuture;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use opentag_api::{router, ApiOptions, Auth, Reach};
use opentag_core::accounts::USERS_FILE;
use serde_json::{json, Value};

use crate::client::{accounts_in, auth_in, detail, empty_project, people_in, Api, Ask, Dir, ADMIN};
use crate::engine::Engine;

const SETUP: &str = "/api/v1/setup";
const PASSWORD: &str = "a-long-enough-one";

/// The request the web UI makes.
fn first(a: &Api, body: Value) -> Ask {
    a.post(SETUP).header("X-OpenTag-Client", "ui").header("Content-Type", "application/json").json(body)
}

fn anna() -> Value {
    json!({"name": "Anna", "password": PASSWORD})
}

/// `api.audit_log: ""`.
#[tokio::test]
async fn a_node_without_an_audit_log_has_a_first_login_and_an_empty_log() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let options = ApiOptions { config_dir: Some(d.to_path_buf()), ..Default::default() };
    let a = Api::new(router(Arc::new(Engine::default()), auth_in(&d), options));
    let done = first(&a, anna()).await.expect(200);
    let entries = a.get("/api/v1/audit").in_session(done["session"].as_str().unwrap()).await.expect(200);
    assert_eq!(entries["entries"], json!([]));
    assert!(!d.join("audit.jsonl").exists());
}

#[tokio::test]
async fn the_first_login_makes_an_admin_once_and_signs_in() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let engine = Arc::new(Engine::default());
    let a = Api::with(engine.clone(), auth_in(&d), &d);
    let mqtt = json!({"host": "broker.example", "port": 8883, "tls": true, "username": "u", "password": "pw"});
    let good = json!({"name": "Anna", "password": PASSWORD, "mqtt": mqtt});

    // it says that it is needed, with the settings of the broker as they are
    let state = a.get(SETUP).await.expect(200);
    assert_eq!((&state["needed"], &state["min_password_length"]), (&json!(true), &json!(10)));
    assert_eq!(state["mqtt"]["host"], "localhost");

    // refused: another host name, not from the UI, not JSON, a short password, a reserved name, a port that is none
    first(&a, good.clone()).host("evil.example").await.expect(403);
    assert_eq!(a.post(SETUP).json(good.clone()).await.expect(403)["reason"], "origin");
    let as_text = a.post(SETUP).header("X-OpenTag-Client", "ui").header("Content-Type", "text/plain");
    as_text.body(good.to_string()).await.expect(415);
    for (body, loc) in [
        (json!({"name": "Anna", "password": "short"}), "password"),
        (json!({"name": "Anna"}), "password"),
        (json!({"name": "setup", "password": PASSWORD}), "name"),
        (json!({"name": "Anna", "password": PASSWORD, "token": "x"}), "token"),
        (json!({"name": "Anna", "password": PASSWORD, "mqtt": "x"}), "mqtt"),
    ] {
        let refused = first(&a, body).await.expect(422);
        assert_eq!(refused["detail"][0]["loc"], json!(["body", loc]), "{refused}");
    }
    first(&a, json!({"name": "Anna", "password": PASSWORD, "mqtt": {"port": 0}})).await.expect(400);
    assert!(!d.join("opentag.ui.env").exists() && !d.join(USERS_FILE).exists());
    assert_eq!(a.get("/api/v1/auth-info").await.expect(200)["open"], true);

    let done = first(&a, good.clone()).await.expect(200);
    let session = done["session"].as_str().unwrap().to_string();
    assert_eq!(
        (&done["name"], &done["role"], &done["change_password"]),
        (&json!("Anna"), &json!("admin"), &json!(false))
    );
    assert_eq!((&done["mqtt_restart_needed"], &done["reloaded"]), (&json!(true), &json!(true)));
    let info = a.get("/api/v1/auth-info").await.expect(200);
    assert_eq!((&info["open"], &info["accounts"], &info["first_login"]), (&json!(false), &json!(true), &json!("no")));
    let me = a.get("/api/v1/whoami").in_session(&session).await.expect(200);
    assert_eq!((&me["role"], &me["config_writable"]), (&json!("admin"), &json!(true)));
    a.get("/api/v1/whoami").await.expect(401);
    a.login("anna", PASSWORD).await.expect(200);
    // the password of the broker is in a file of its own, its settings in node.yaml, and the own password nowhere
    let secrets = d.text("opentag.ui.env");
    let secrets: Vec<&str> = secrets.lines().filter(|line| !line.starts_with('#')).collect();
    assert_eq!(secrets, ["OPENTAG_MQTT_PASSWORD=pw"]);
    let node = d.text("node.yaml");
    assert!(node.contains("broker.example") && !node.contains("pw\n"), "{node}");
    for file in ["opentag.ui.env", "node.yaml", USERS_FILE, "audit.jsonl"] {
        assert!(!d.text(file).contains(PASSWORD), "{file}");
    }
    assert_eq!(engine.reloads.load(Ordering::SeqCst), 1);
    let entries = d.all_audited();
    let said: Vec<_> = entries.iter().map(|e| (e["action"].as_str().unwrap(), e["via"].as_str().unwrap())).collect();
    assert_eq!(said, [("user.create", "ui"), ("session.login", "ui")]);

    // from now on nobody makes another, not even the admin
    assert_eq!(a.get(SETUP).await.expect(200), json!({"needed": false}));
    first(&a, good.clone()).await.expect(409);
    first(&a, good).in_session(&session).await.expect(409);
}

/// Nobody can say which of two people was meant to be the admin, but it is one of them.
#[tokio::test]
async fn of_two_first_logins_at_once_one_makes_the_account() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let a = Api::with(Arc::new(Engine::default()), auth_in(&d), &d);
    let ben = json!({"name": "Ben", "password": PASSWORD});
    let (one, two) = tokio::join!(first(&a, anna()).into_future(), first(&a, ben).into_future());
    let mut statuses = [one.status.as_u16(), two.status.as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 409], "{} {}", one.body, two.body);
    assert_eq!(accounts_in(&d).list().len(), 1);
}

/// The peer, the `Host` and the proxies all have to say so. On the network everything else of the node is closed.
#[tokio::test]
async fn the_first_login_is_made_on_the_computer_of_the_engine() {
    for reach in [Reach::ThisComputer, Reach::Network] {
        let d = Dir::with_project(&empty_project(), "instance: t\n");
        let a = Api::with(Arc::new(Engine::default()), Arc::new(Auth::new(Arc::new(accounts_in(&d)), reach)), &d);
        for elsewhere in [
            |ask: Ask| ask.from("192.0.2.7"),
            |ask: Ask| ask.from("::ffff:192.0.2.7"),
            |ask: Ask| ask.host("192.0.2.1:8080"),
            |ask: Ask| ask.host("node.example"),
            |ask: Ask| ask.without_host(),
            |ask: Ask| ask.header("X-Forwarded-For", "192.0.2.7"),
            |ask: Ask| ask.header("Forwarded", "for=192.0.2.7"),
        ] {
            for ask in [first(&a, anna()), a.get(SETUP)] {
                let refused = elsewhere(ask).await.expect(403);
                assert_eq!(refused["reason"], "no_accounts");
                assert!(detail(&refused).contains("on the computer of the engine"), "{refused}");
            }
            let info = elsewhere(a.get("/api/v1/auth-info")).await.expect(200);
            assert_eq!(info["first_login"], "elsewhere");
        }
        for here in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
            assert_eq!(a.get("/api/v1/auth-info").from(here).await.expect(200)["first_login"], "here");
        }
        assert_eq!(a.get(SETUP).from("::1").host("[::1]:8080").await.expect(200)["needed"], true);
        first(&a, anna()).host("localhost:8080").await.expect(200);
    }
}

#[tokio::test]
async fn it_takes_no_large_body_and_needs_a_configuration() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let a = Api::with(Arc::new(Engine::default()), auth_in(&d), &d);
    first(&a, json!({"name": "Anna", "password": "x".repeat(20_000)})).await.expect(413);
    // without a configuration there is nothing to write
    let empty = Dir::new();
    let bare = Api::bare(Arc::new(Engine::default()), auth_in(&empty));
    assert_eq!(bare.get(SETUP).await.expect(200)["needed"], false);
    assert_eq!(bare.get("/api/v1/auth-info").await.expect(200)["first_login"], "no");
    first(&bare, anna()).await.expect(503);
}

/// Who asks is not told more than that there are accounts.
#[tokio::test]
async fn with_accounts_the_first_login_is_over_whoever_asks() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let a = Api::with(Arc::new(Engine::default()), people_in(&d), &d);
    for ask in [first(&a, anna()), first(&a, anna()).from("192.0.2.7"), a.post(SETUP).by(ADMIN)] {
        let refused = ask.await.expect(409);
        assert_eq!(detail(&refused), "there are accounts already: sign in");
    }
    assert_eq!(a.get(SETUP).from("192.0.2.7").await.expect(200), json!({"needed": false}));
}
