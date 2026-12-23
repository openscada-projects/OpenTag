//! One session for each saved engine (RFC 0005 section 9): who signs in, when, and which window gets what. The engine is a server
//! that notes what it is asked. The engine proper is asked in `engine.rs`.

mod common;

use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use common::{engine_with_olga, olga, serve, until, Run, Server, ENDED, SILENT};
use opentag_desktop_core::check::Health;
use serde_json::json;

const LOGIN: &str = "/api/v1/login olga:good password";

/// An app with this engine in its list, and the id of that.
fn app_with(server: &Server) -> (Run, String) {
    let run = Run::new(None);
    let id = run.save("Plant A", &server.address, "olga", "good password");
    (run, id)
}

impl Run {
    /// The session a window gets that is opened now.
    fn session(&self, id: &str) -> Option<String> {
        self.app.open(id).unwrap().session
    }

    fn change(&self, id: &str, server: &Server, user: &str, password: &str) {
        let node = json!({"id": id, "name": "Plant A", "base_url": server.address, "user": user, "password": password});
        self.act(json!({"do": "save", "node": node})).unwrap();
    }
}

#[test]
fn the_check_and_all_windows_have_one_session() {
    let server = engine_with_olga();
    let (run, id) = app_with(&server);
    run.act(json!({"do": "check", "id": null})).unwrap();
    until("the check", || Some(run.node(&id)).filter(|node| node.check.health == Health::Fine));
    let page = run.app.open(&id).unwrap();
    assert_eq!((page.user.as_str(), page.session.as_deref()), ("olga", Some("s1")));
    let more = run.app.renewed(page.clone());
    assert_eq!(more, page);
    assert_eq!(run.session(&id).as_deref(), Some("s1"));
    assert_eq!(server.logins(), ["olga:good password"], "it signs in once");
}

#[test]
fn two_that_ask_at_the_same_time_sign_in_once() {
    let server = engine_with_olga();
    let (run, id) = app_with(&server);
    thread::scope(|all| {
        for _ in 0..4 {
            all.spawn(|| assert_eq!(run.session(&id).as_deref(), Some("s1")));
        }
    });
    assert_eq!(server.logins().len(), 1);
}

#[test]
fn it_signs_in_again_only_after_the_session_has_ended() {
    let server = engine_with_olga();
    let (run, id) = app_with(&server);
    let page = run.app.open(&id).unwrap();
    // an engine that has other worries has not ended the session
    for (status, body) in [(503, "{}"), (401, r#"{"reason": "sign_in"}"#), (500, "<h1>Oh</h1>")] {
        server.now("/api/v1/whoami s1", status, body);
        assert_eq!(run.session(&id), None, "nobody knows whether it is any good");
        assert!(run.node(&id).check.text.contains(&format!("/api/v1/whoami: HTTP {status}")));
    }
    server.now("/api/v1/whoami s1", 200, &olga("s1"));
    assert_eq!(run.session(&id).as_deref(), Some("s1"));
    assert_eq!(server.logins().len(), 1);

    // the engine was started again
    server.now("/api/v1/whoami s1", 401, ENDED);
    server.now(LOGIN, 200, &olga("s2"));
    server.now("/api/v1/whoami s2", 200, &olga("s2"));
    let more = run.app.renewed(page.clone());
    assert_eq!(more.session.as_deref(), Some("s2"), "another window gets the session that is valid by now");
    let again = run.app.open(&id).unwrap();
    assert_eq!(again.session.as_deref(), Some("s2"));
    assert!(page.is_for_the_same(&again), "and the first window stays");
    assert_eq!(server.logins().len(), 1);
}

#[test]
fn a_refused_password_is_not_tried_again_until_the_entry_changes() {
    let server = engine_with_olga();
    let (run, id) = app_with(&server);
    server.now(LOGIN, 401, r#"{"reason": "wrong_password"}"#);
    for _ in 0..3 {
        assert_eq!(run.session(&id), None, "the window opens and asks");
        assert!(run.node(&id).check.text.contains("does not take this user name and password"));
    }
    let renamed = json!({"id": id, "name": "Plant B", "base_url": server.address, "user": "olga", "password": ""});
    run.act(json!({"do": "save", "node": renamed})).unwrap();
    assert_eq!(run.session(&id), None);
    assert_eq!(server.logins().len(), 1, "it is tried once");

    // another user, another password, and the same one typed again: the engine may have been put right meanwhile
    run.change(&id, &server, "omar", "");
    assert_eq!(run.session(&id), None);
    run.change(&id, &server, "olga", "other password");
    assert_eq!(run.session(&id), None);
    assert_eq!(server.logins(), ["omar:good password", "olga:other password"]);
    server.now("/api/v1/login olga:other password", 200, &olga("s1"));
    run.change(&id, &server, "olga", "other password");
    assert_eq!(run.session(&id).as_deref(), Some("s1"));
}

#[test]
fn an_engine_that_asks_to_wait_is_left_alone() {
    let server = engine_with_olga();
    let (run, id) = app_with(&server);
    server.now(LOGIN, 429, r#"{"reason": "try_later"}"#);
    server.wait.store(0, Ordering::SeqCst);
    assert_eq!((run.session(&id), run.session(&id)), (None, None));
    assert_eq!(server.logins().len(), 2, "the time is over at once");
    server.wait.store(600, Ordering::SeqCst);
    for _ in 0..3 {
        assert_eq!(run.session(&id), None);
        let text = run.node(&id).check.text;
        assert!(text.contains("too many wrong passwords: signing in again after"), "{text}");
    }
    assert_eq!(server.logins().len(), 1);
}

#[test]
fn a_session_is_not_for_a_page_with_another_address_or_user() {
    let (server, other) = (engine_with_olga(), engine_with_olga());
    let (run, id) = app_with(&server);
    let page = run.app.open(&id).unwrap();
    // the window of the old address is still open when the entry is about another engine already
    run.change(&id, &other, "olga", "good password");
    assert_eq!(run.app.renewed(page.clone()).session, None);
    assert_eq!(other.asked().len(), 0);
    let moved = run.app.open(&id).unwrap();
    assert!(moved.session.is_some() && !page.is_for_the_same(&moved));

    run.change(&id, &server, "omar", "good password");
    server.now("/api/v1/login omar:good password", 200, &olga("s3"));
    assert_eq!(run.app.renewed(page.clone()).session, None);
    let another = run.app.open(&id).unwrap();
    assert!(another.session.as_deref() == Some("s3") && !page.is_for_the_same(&another));

    run.act(json!({"do": "delete", "id": id})).unwrap();
    assert_eq!(run.app.renewed(page).session, None);
}

#[test]
fn a_window_stays_when_only_the_name_of_the_entry_or_the_case_of_the_user_changes() {
    let server = engine_with_olga();
    let (run, id) = app_with(&server);
    let page = run.app.open(&id).unwrap();
    let node = json!({"id": id, "name": "Plant B", "base_url": server.address, "user": "Olga", "password": ""});
    run.act(json!({"do": "save", "node": node})).unwrap();
    let renamed = run.app.open(&id).unwrap();
    assert!(renamed.title == "Plant B" && page.is_for_the_same(&renamed));
    // a password that is taken out of the keychain signs nobody out
    let node = json!({"id": id, "name": "Plant B", "base_url": server.address, "user": "olga", "clear_password": true});
    run.act(json!({"do": "save", "node": node})).unwrap();
    let without = run.app.open(&id).unwrap();
    assert!(without.session.is_none() && page.is_for_the_same(&without));
}

#[test]
fn an_engine_that_is_older_or_has_no_accounts_opens_at_its_own_page() {
    let older = r#"{"open": false}"#;
    let empty = r#"{"open": true, "accounts": false, "first_login": "here", "problem": null}"#;
    for info in [older, empty] {
        let server = engine_with_olga();
        server.now("/api/v1/auth-info", 200, info);
        let (run, id) = app_with(&server);
        assert_eq!(run.session(&id), None);
        assert_eq!(server.logins().len(), 0, "the password is not for it");
        // it is updated, or has its first account
        server.now("/api/v1/auth-info", 200, common::ACCOUNTS);
        assert_eq!(run.session(&id).as_deref(), Some("s1"));
    }
}

#[test]
fn the_page_of_the_launcher_sees_no_password_and_no_session() {
    let server = engine_with_olga();
    server.now(LOGIN, 200, &olga("5e55104"));
    let (run, id) = app_with(&server);
    assert!(run.session(&id).is_some());
    let state = serde_json::to_string(&run.app.state()).unwrap();
    assert!(state.contains("signed in as olga") && !state.contains("good password") && !state.contains("5e55104"));
}

#[test]
fn the_app_signs_out_when_it_ends_and_waits_for_nobody() {
    let (server, silent) = (engine_with_olga(), engine_with_olga());
    silent.now("/api/v1/logout s1", SILENT, "");
    let (run, id) = app_with(&server);
    let slow = run.save("Plant B", &silent.address, "olga", "good password");
    assert!(run.session(&id).is_some() && run.session(&slow).is_some());
    let since = Instant::now();
    run.app.quit();
    assert!(since.elapsed() < Duration::from_secs(2), "{:?}", since.elapsed());
    until("the sign-out", || server.asked().contains(&"/api/v1/logout s1".to_owned()).then_some(()));
}

#[test]
fn an_engine_that_was_never_opened_hears_nothing_at_the_end() {
    let server = serve(&[]);
    let (run, _) = app_with(&server);
    run.app.quit();
    assert_eq!(server.asked().len(), 0);
}
