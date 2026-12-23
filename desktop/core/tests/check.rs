//! The check of an engine against a server that answers as one does, and notes what it is asked. The engine proper is asked in
//! `engine.rs`; who signs in when is in `sessions.rs`.

mod common;

use std::net::TcpListener;
use std::sync::atomic::Ordering;

use common::{engine_with_olga, olga, serve, Server, ACCOUNTS, ENDED, FINE};
use opentag_desktop_core::check::{Checker, Entry, Health};

const ILL: &str =
    r#"{"status":"degraded","version":"1.2.0","instance":"plant-a","devices":{"ok":3,"offline":1,"demoted":2}}"#;

/// The health and the words for an engine whose entry has this user and password.
fn check(server: &Server, user: &str, password: Option<&str>) -> (Health, String) {
    check_with(&server.address, user, Ok(password.map(str::to_owned)))
}

fn check_with(address: &str, user: &str, password: Result<Option<String>, String>) -> (Health, String) {
    let entry = Entry { id: "a".into(), address: address.into(), user: user.into(), password };
    let check = Checker::default().check(&entry).0;
    (check.health, check.text)
}

#[test]
fn a_check_says_how_the_engine_is_and_who_one_is_there() {
    let server = engine_with_olga();
    let (health, text) = check(&server, "olga", Some("good password"));
    assert_eq!(health, Health::Fine);
    assert_eq!(text, "plant-a 1.2.0 · all 3 devices answer · signed in as olga (operator)");
    assert_eq!(server.asked(), ["/health", "/api/v1/auth-info", "/api/v1/login olga:good password"]);
    assert_eq!(server.connections.load(Ordering::SeqCst), 1, "one connection is kept");

    let (health, text) = check(&server, "olga", Some("bad password"));
    assert!(health == Health::Attention && text.contains("does not take this user name and password"), "{text}");
    let (health, text) = check_with(&server.address, "olga", Err("the keychain is locked".into()));
    assert!(health == Health::Attention && text.ends_with("the keychain is locked"), "{text}");
    // to keep no password here is a choice, and nothing is wrong with the engine
    let (health, text) = check(&server, "olga", None);
    assert!(health == Health::Fine && text.ends_with("it asks for the password when it is opened"), "{text}");
}

/// The app drops what it holds when an entry is saved. A check that is still running then may bring it back.
#[test]
fn a_session_is_only_for_the_address_and_the_account_it_was_made_for() {
    let (server, other, checker) = (engine_with_olga(), engine_with_olga(), Checker::default());
    let entry = |address: &str, user: &str, password: &str| {
        let password = Ok(Some(password.to_owned()));
        Entry { id: "a".into(), address: address.into(), user: user.into(), password }
    };
    assert_eq!(checker.check(&entry(&server.address, "olga", "good password")).1.as_deref(), Some("s1"));
    server.asked();

    other.now("/api/v1/login olga:good password", 200, &olga("s7"));
    assert_eq!(checker.check(&entry(&other.address, "olga", "good password")).1.as_deref(), Some("s7"));
    assert_eq!(
        other.asked(),
        ["/health", "/api/v1/auth-info", "/api/v1/login olga:good password"],
        "nothing was sent there"
    );
    assert_eq!(server.asked().len(), 0);

    assert_eq!(checker.check(&entry(&other.address, "olga", "bad password")).1, None);
    assert_eq!(checker.check(&entry(&other.address, "otto", "bad password")).1, None);
    assert_eq!(other.logins(), ["olga:bad password", "otto:bad password"]);
}

#[test]
fn somebody_who_has_to_choose_a_password_is_told_so() {
    let server = engine_with_olga();
    let given = r#"{"session": "s1", "name": "olga", "role": "operator", "change_password": true}"#;
    server.now("/api/v1/login olga:good password", 200, given);
    let (health, text) = check(&server, "olga", Some("good password"));
    assert!(health == Health::Attention && text.ends_with("olga (operator), who has to choose a password"), "{text}");
}

#[test]
fn devices_that_do_not_answer_want_attention() {
    let server = serve(&[("/health", 200, ILL), ("/api/v1/auth-info", 200, ACCOUNTS)]);
    let (health, text) = check(&server, "", None);
    assert_eq!(health, Health::Attention);
    assert_eq!(text, "plant-a 1.2.0 · 3 of 6 devices answer · degraded · it asks for the password when it is opened");
}

/// What an engine says about its accounts, and what becomes of it here. None of these gets the password.
#[test]
fn an_engine_that_has_no_accounts_is_told_from_one_that_does_not_know_them() {
    let here = r#"{"open": true, "accounts": false, "first_login": "here", "problem": null}"#;
    let elsewhere = r#"{"open": false, "accounts": false, "first_login": "elsewhere", "problem": null}"#;
    let damaged = r#"{"open": false, "accounts": true, "first_login": "no", "problem": "users.json is damaged"}"#;
    for (info, health, words) in [
        (here, Health::Fine, "it has no accounts yet: open it to make the first one"),
        (elsewhere, Health::Attention, "it has no accounts yet: the first one is made on that computer"),
        (damaged, Health::Attention, "nobody can sign in: users.json is damaged"),
        // releases up to 1.1
        (
            r#"{"open": false}"#,
            Health::Attention,
            "it is older than this app and asks for its API token when it is opened",
        ),
        (r#"{"open": true}"#, Health::Fine, "it is older than this app and has no API token: read-only"),
    ] {
        let server = serve(&[("/health", 200, FINE), ("/api/v1/auth-info", 200, info)]);
        let checked = check(&server, "olga", Some("good password"));
        assert_eq!(checked, (health, format!("plant-a 1.2.0 · all 3 devices answer · {words}")));
        assert_eq!(server.asked(), ["/health", "/api/v1/auth-info"]);
    }
}

#[test]
fn an_engine_that_fails_to_say_who_one_is_is_named_with_its_reason() {
    for (question, status, body, words) in [
        ("/api/v1/auth-info", 502, "<h1>Bad gateway</h1>", "/api/v1/auth-info: HTTP 502"),
        ("/api/v1/login", 503, r#"{"detail": "the disk is full"}"#, "/api/v1/login: HTTP 503: the disk is full"),
        ("/api/v1/login", 200, "{}", "/api/v1/login: HTTP 200"),
    ] {
        let server = serve(&[("/health", 200, FINE), ("/api/v1/auth-info", 200, ACCOUNTS)]);
        server.now(question, status, body);
        let (health, text) = check(&server, "olga", Some("good password"));
        assert!(health == Health::Attention && text.ends_with(words), "{text}");
    }
}

#[test]
fn what_is_no_engine_is_called_that() {
    let foreign = serve(&[("/health", 200, "<h1>It works!</h1>")]);
    let moved = serve(&[("/health", 302, FINE)]);
    let asks = serve(&[("/health", 401, ENDED)]);
    for server in [foreign, moved, asks] {
        let (health, text) = check(&server, "olga", Some("good password"));
        assert!(health == Health::Down && text.contains("no opentag engine"), "{text}");
        assert_eq!(server.asked(), ["/health"], "it does not get the password");
    }
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let (health, text) = check_with(&format!("http://{free}"), "", Ok(None));
    assert!(health == Health::Down && text.starts_with("No answer"), "{text}");
}
