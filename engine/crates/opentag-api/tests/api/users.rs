//! `/api/v1/users`: the accounts, for an admin.

use std::future::IntoFuture;
use std::sync::Arc;

use opentag_api::{Auth, Reach};
use opentag_core::accounts::{Accounts, Cost, Place, USERS_FILE};
use opentag_core::config::ManageUsers;
use serde_json::{json, Value};

use crate::client::{detail, empty_project, password, people_in, Api, Dir, ADMIN, OPERATOR, VIEWER};
use crate::engine::Engine;

const USERS: &str = "/api/v1/users";

fn project() -> (Api, Dir) {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    (Api::of(Arc::new(Engine::default()), &d), d)
}

fn of(name: &str, role: &str) -> Value {
    json!({"name": name, "role": role, "password": password(name)})
}

#[tokio::test]
async fn an_admin_makes_changes_and_deletes_accounts_and_the_audit_log_has_it_all() {
    let (a, d) = project();
    let row = |name: &str, role: &str, enabled: bool, change_password: bool| json!({"name": name, "role": role, "enabled": enabled, "change_password": change_password});
    let made = a.post(USERS).by(ADMIN).json(of("Anna.B", "operator")).await.expect(201);
    assert_eq!(made, row("Anna.B", "operator", true, true), "somebody else knows the password");
    let mut script = of("script", "viewer");
    script["change_password"] = json!(false);
    assert_eq!(a.post(USERS).by(ADMIN).json(script).await.expect(201), row("script", "viewer", true, false));

    let list = a.get(USERS).by(ADMIN).await.expect(200);
    let all = [
        row("Anna.B", "operator", true, true),
        row("boss", "admin", true, false),
        row("script", "viewer", true, false),
        row("shift", "operator", true, false),
        row("wall", "viewer", true, false),
    ];
    assert_eq!(list, json!({"users": all, "writable": true}), "nothing of a password");

    // any of the fields, and the name in whatever case
    let change = |body: Value| a.patch("/api/v1/users/anna.b").by(ADMIN).json(body);
    assert_eq!(change(json!({"role": "viewer"})).await.expect(200), row("Anna.B", "viewer", true, true));
    assert_eq!(change(json!({"enabled": false})).await.expect(200), row("Anna.B", "viewer", false, true));
    let both = json!({"enabled": true, "password": "another long one", "change_password": false});
    assert_eq!(change(both).await.expect(200), row("Anna.B", "viewer", true, false));
    a.login("anna.b", "another long one").await.expect(200);
    let before = d.audited().len();
    assert_eq!(change(json!({})).await.expect(200), row("Anna.B", "viewer", true, false));
    assert_eq!(d.audited().len(), before, "nothing was changed");
    assert_eq!(a.delete("/api/v1/users/ANNA.B").by(ADMIN).await.expect(200), json!({"deleted": "Anna.B"}));
    a.login("anna.b", "another long one").await.expect(401);

    let entries = d.audited();
    let said: Vec<_> = entries.iter().map(|e| (e["action"].as_str().unwrap(), e["target"].as_str().unwrap())).collect();
    let anna = "Anna.B";
    assert_eq!(
        said,
        [
            ("user.create", anna),
            ("user.create", "script"),
            ("user.change", anna),
            ("user.change", anna),
            ("user.change", anna),
            ("user.delete", anna),
        ]
    );
    assert!(entries.iter().all(|e| e["who"] == "boss" && e["role"] == "admin" && e["via"] == "api"), "{entries:?}");
    let text = d.text("audit.jsonl");
    for secret in [password("Anna.B"), password("script"), "another long one".into(), "$argon2".into()] {
        assert!(!text.contains(&secret), "never with a password");
    }
}

#[tokio::test]
async fn the_accounts_are_for_an_admin() {
    let (a, d) = project();
    for who in [OPERATOR, VIEWER] {
        for ask in [
            a.get(USERS),
            a.ask("HEAD", USERS),
            a.post(USERS).json(of("ben", "admin")),
            a.patch("/api/v1/users/wall").json(json!({"role": "admin"})),
            a.delete("/api/v1/users/boss"),
        ] {
            let refused = ask.by(who).await;
            assert_eq!(refused.status, 403);
        }
        let refused = a.get(USERS).by(who).await.expect(403);
        assert_eq!(refused["reason"], "role");
    }
    assert!(d.audited().is_empty());
}

#[tokio::test]
async fn a_refusal_has_a_reason_for_programs() {
    let (a, _d) = project();
    let post = |body: Value| a.post(USERS).by(ADMIN).json(body);
    let patch = |name: &str, body: Value| a.patch(&format!("/api/v1/users/{name}")).by(ADMIN).json(body);
    for (ask, status, reason) in [
        (post(of("WALL", "viewer")), 409, "name_taken"),
        (patch("boss", json!({"enabled": false})), 409, "own_account"),
        (patch("boss", json!({"role": "viewer"})), 409, "own_account"),
        (a.delete("/api/v1/users/BOSS").by(ADMIN), 409, "own_account"),
    ] {
        let refused = ask.await.expect(status);
        assert_eq!(refused["reason"], reason, "{refused}");
        assert!(!detail(&refused).is_empty());
    }
    // one that nobody has is named: a bare "Not Found" would be a route that is not there
    for ask in [patch("ghost", json!({"enabled": true})), a.delete("/api/v1/users/ghost").by(ADMIN)] {
        let refused = ask.await.expect(404);
        assert!(detail(&refused).contains("ghost"), "{refused}");
    }
    let mut short = of("ben", "viewer");
    short["password"] = json!("short");
    let mut unknown = of("ben", "viewer");
    unknown["is_admin"] = json!(true);
    for (ask, field) in [
        (post(of("system", "viewer")), "name"),
        (post(of("a b", "viewer")), "name"),
        (post(of("ben", "root")), "role"),
        (post(short), "password"),
        (post(json!({"name": "ben", "role": "viewer"})), "password"),
        (post(json!({"name": "ben", "password": password("ben")})), "role"),
        (post(unknown), "is_admin"),
        (patch("wall", json!({"password": "wall"})), "password"),
        (patch("wall", json!({"password": password("wall")})), "password"),
        (patch("wall", json!({"enabled": "no"})), "enabled"),
        (patch("wall", json!({"name": "other"})), "name"),
    ] {
        let refused = ask.await.expect(422);
        assert_eq!(refused["detail"][0]["loc"], json!(["body", field]), "{refused}");
        assert!(!refused.to_string().contains("secret-of"), "{refused}");
    }
}

/// Two admins can take each other out at the same moment, but not both.
#[tokio::test]
async fn there_is_always_an_enabled_admin() {
    for change in [json!({"role": "viewer"}), json!({"enabled": false}), json!(null)] {
        let (a, _d) = project();
        let mut other = of("other", "admin");
        other["change_password"] = json!(false);
        a.post(USERS).by(ADMIN).json(other).await.expect(201);
        a.session("other").await;
        let against = |by: &str, name: &str| {
            let path = format!("/api/v1/users/{name}");
            match &change {
                Value::Null => a.delete(&path).by(by),
                change => a.patch(&path).by(by).json(change.clone()),
            }
        };
        let (one, two) = tokio::join!(against(ADMIN, "other").into_future(), against("other", ADMIN).into_future());
        let mut statuses = [one.status.as_u16(), two.status.as_u16()];
        statuses.sort_unstable();
        assert_eq!(statuses, [200, 401], "whoever was second is no admin any more: {} {}", one.body, two.body);
        let left = if one.status == 200 { ADMIN } else { "other" };
        a.get(USERS).by(left).await.expect(200);
    }
}

/// RFC 0005 section 6: whoever needs more than a record of it leaves the accounts to those who can log on to the node.
#[tokio::test]
async fn with_manage_users_command_line_the_api_changes_only_the_password_of_the_caller() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    people_in(&d);
    let accounts = Accounts::open(Place::new(&d, None), ManageUsers::CommandLine, Cost::FOR_TESTS);
    let a = Api::with(Arc::new(Engine::default()), Arc::new(Auth::new(Arc::new(accounts), Reach::ThisComputer)), &d);
    for ask in [
        a.post(USERS).json(of("ben", "operator")),
        a.patch("/api/v1/users/wall").json(json!({"role": "operator"})),
        a.delete("/api/v1/users/wall"),
    ] {
        assert_eq!(ask.by(ADMIN).await.expect(403)["reason"], "command_line");
    }
    let list = a.get(USERS).by(ADMIN).await.expect(200);
    assert_eq!((&list["writable"], &list["reason"]), (&json!(false), &json!("command_line")));
    assert!(list["writable_reason"].as_str().unwrap().contains("opentag-engine user"), "{list}");
    let own = json!({"current": password(VIEWER), "new": "my own long one"});
    a.put("/api/v1/account/password").by(VIEWER).json(own).await.expect(200);

    // and there is no first login in the web UI
    let empty = Dir::with_project(&empty_project(), "instance: t\n");
    let accounts = Accounts::open(Place::new(&empty, None), ManageUsers::CommandLine, Cost::FOR_TESTS);
    let auth = Arc::new(Auth::new(Arc::new(accounts), Reach::ThisComputer));
    let a = Api::with(Arc::new(Engine::default()), auth, &empty);
    assert_eq!(a.get("/api/v1/auth-info").await.expect(200)["first_login"], "no");
    let state = a.get("/api/v1/setup").await.expect(200);
    assert_eq!(state["needed"], false);
    let first = a.post("/api/v1/setup").header("X-OpenTag-Client", "ui").header("Content-Type", "application/json");
    let first = first.json(json!({"name": "anna", "password": "a long password"}));
    assert_eq!(first.await.expect(403)["reason"], "command_line");
}

/// The documented container mounts its configuration read-only.
#[cfg(unix)]
#[tokio::test]
async fn a_file_that_cannot_be_written_is_said_before_somebody_types_a_new_account() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    people_in(&d);
    let place = d.join("elsewhere");
    std::fs::create_dir(&place).unwrap();
    std::fs::rename(d.join(USERS_FILE), place.join(USERS_FILE)).unwrap();
    let accounts = Accounts::open(Place::new(&d, Some("elsewhere/users.json")), ManageUsers::Api, Cost::FOR_TESTS);
    let a = Api::with(Arc::new(Engine::default()), Arc::new(Auth::new(Arc::new(accounts), Reach::ThisComputer)), &d);
    a.session(ADMIN).await;
    // a file is where the folder was: that stops root as well
    std::fs::rename(&place, d.join("moved")).unwrap();
    std::fs::write(&place, "").unwrap();
    let list = a.get(USERS).by(ADMIN).await.expect(200);
    assert_eq!((&list["writable"], &list["reason"]), (&json!(false), &json!("accounts_read_only")), "{list}");
    assert_eq!(list["users"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn a_change_that_cannot_be_recorded_is_not_made() {
    let (a, d) = project();
    a.session(ADMIN).await;
    a.session(VIEWER).await;
    std::fs::rename(d.join("audit.jsonl"), d.join("moved")).unwrap();
    std::fs::create_dir(d.join("audit.jsonl")).unwrap();
    let before = d.text(USERS_FILE);
    let list = a.get(USERS).by(ADMIN).await.expect(200);
    assert_eq!((&list["writable"], &list["reason"]), (&json!(false), &json!("not_recorded")), "before a try: {list}");
    for ask in [
        a.post(USERS).json(of("ben", "operator")),
        a.patch("/api/v1/users/wall").json(json!({"enabled": false})),
        a.delete("/api/v1/users/wall"),
    ] {
        assert_eq!(ask.by(ADMIN).await.expect(503)["reason"], "not_recorded");
    }
    assert_eq!(d.text(USERS_FILE), before);
    a.get("/channels").by(VIEWER).await.expect(200);
}
