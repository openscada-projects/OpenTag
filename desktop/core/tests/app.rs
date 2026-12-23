//! The app as its window sees it: the state, what is asked of it, and the second app that finds the first.

mod common;

use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use common::{act, app_in, engine_with_olga, fake_engine, until, Run};
use opentag_desktop_core::check::Health;
use opentag_desktop_core::instance::{claim, Claim};
use opentag_desktop_core::{App, Page, BUNDLED};
use serde_json::json;

#[test]
fn the_state_is_what_the_page_reads() {
    let run = Run::new(Some(fake_engine()));
    let login = until("the look at login", || run.app.state().settings.start_at_login);
    assert!(!login);
    let mut state = serde_json::to_value(run.app.state()).unwrap();
    let engine = state["engine"].as_object_mut().unwrap();
    for path in ["config", "log"] {
        let path = engine.remove(path).unwrap();
        assert!(path.as_str().unwrap().starts_with(run.dir.path().to_str().unwrap()), "{path}");
    }
    let expected = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "engine": {"phase": "stopped", "text": "Stopped", "address": null, "log_end": null},
        "nodes": [],
        "settings": {
            "keep_in_tray": false,
            "start_engine_on_launch": false,
            "open_last_on_launch": false,
            "start_at_login": false,
            "last": null,
        },
        "notices": [],
    });
    assert_eq!(state, expected);
    assert!(Run::new(None).app.state().engine.is_none());
}

#[test]
fn an_engine_is_saved_asked_opened_and_deleted() {
    let run = Run::new(None);
    let app = &run.app;
    act(app, json!({"do": "delete", "id": "local"})).unwrap();
    // nobody listens on port 9 (discard) of this computer
    let node = json!({"name": "Plant A", "base_url": "http://127.0.0.1:9/ui/", "user": "olga", "password": "p"});
    assert_eq!(act(app, json!({"do": "save", "node": node})), Ok(None));
    let node = app.state().nodes.remove(0);
    assert_eq!((node.name.as_str(), node.address.as_str()), ("Plant A", "http://127.0.0.1:9"));
    assert!(node.user == "olga" && node.has_password && !node.cleartext && node.check.health == Health::Unknown);

    act(app, json!({"do": "check", "id": null})).unwrap();
    until("the check", || Some(app.state().nodes[0].check.health).filter(|health| *health == Health::Down));
    let away = app.open(&node.id).unwrap_err();
    assert!(away.starts_with("Plant A: No answer"), "{away}");
    assert!(app.state().settings.last.is_none(), "it was not opened");

    let address = engine_with_olga().address;
    let there =
        json!({"id": node.id, "name": "Plant A", "base_url": address, "user": "olga", "password": "good password"});
    act(app, json!({"do": "save", "node": there})).unwrap();
    let page = app.open(&node.id).unwrap();
    assert_eq!((page.title.as_str(), page.session.as_deref(), page.origin), ("Plant A", Some("s1"), address));
    assert_eq!(app.state().settings.last.unwrap().name, "Plant A");

    // what was found out about the old address is not said about the new one
    let moved = json!({"id": node.id, "name": "Plant A", "base_url": "http://192.0.2.1"});
    act(app, json!({"do": "save", "node": moved})).unwrap();
    let now = app.state().nodes.remove(0);
    assert!(now.check.health == Health::Unknown && !now.has_password);
    assert!(now.cleartext, "the password that is typed in the window travels too");

    act(app, json!({"do": "delete", "id": node.id})).unwrap();
    assert!(app.state().nodes.is_empty() && app.state().settings.last.is_none());
    for gone in [app.open(&node.id).map(|_| None), act(app, json!({"do": "check", "id": node.id}))] {
        assert!(gone.unwrap_err().contains("not in the list"));
    }
    assert!(act(app, json!({"do": "start_engine"})).unwrap_err().contains("brings no engine"));
}

#[test]
fn whoever_draws_is_told_of_every_change() {
    let dir = tempfile::tempdir().unwrap();
    let paths = opentag_desktop_core::Paths {
        config: dir.path().join("config"),
        data: dir.path().join("data"),
        config_home: dir.path().join("home"),
        engine: Some(fake_engine()),
    };
    let (tell, told) = channel();
    let tell = std::sync::Mutex::new(tell);
    let secrets = Box::<opentag_desktop_core::secrets::Memory>::default();
    let app = App::new(paths, secrets, move || tell.lock().unwrap().send(()).unwrap_or_default());
    let next = |wanted: &dyn Fn() -> bool| {
        while !wanted() {
            told.recv_timeout(Duration::from_secs(20)).expect("a change nobody was told of");
        }
    };
    next(&|| app.state().settings.start_at_login == Some(false));
    act(&app, json!({"do": "start_at_login", "wanted": true})).unwrap();
    next(&|| app.state().settings.start_at_login == Some(true));
    act(&app, json!({"do": "set", "switches": {"keep_in_tray": true}})).unwrap();
    next(&|| app.state().settings.keep_in_tray);
    act(&app, json!({"do": "start_engine"})).unwrap();
    next(&|| app.state().engine.unwrap().address.is_some());
    act(&app, json!({"do": "stop_engine"})).unwrap();
    next(&|| app.state().engine.unwrap().text == "Stopped");
}

#[test]
fn it_begins_with_what_the_person_switched_on() {
    let dir = tempfile::tempdir().unwrap();
    let app = app_in(dir.path(), Some(fake_engine()));
    assert_eq!(app.begin(false), None);
    assert_eq!(app.state().engine.unwrap().text, "Stopped", "a new installation does nothing by itself");
    app.open(BUNDLED).unwrap();
    act(&app, json!({"do": "set", "switches": {"start_engine_on_launch": true, "open_last_on_launch": true}})).unwrap();
    app.quit();

    let app = app_in(dir.path(), Some(fake_engine()));
    assert_eq!(app.begin(true), None, "nobody asked for a window at login");
    assert_ne!(app.state().engine.unwrap().text, "Stopped");
    assert_eq!(app.begin(false).as_deref(), Some(BUNDLED));
    app.quit();
    // an app that was installed without an engine has nothing to open
    assert_eq!(app_in(dir.path(), None).begin(false), None);
}

#[test]
fn damaged_files_are_named_and_the_app_starts() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    for file in ["settings.json", "profiles.json"] {
        fs::write(dir.path().join("config").join(file), "{").unwrap();
    }
    let notices = app_in(dir.path(), None).state().notices;
    assert!(notices.len() == 2 && notices[0].contains("settings.json") && notices[1].contains("profiles.json"));
}

/// This test is started again as the first app, which is another process then. It shows itself once; the next time it is
/// about to end.
#[test]
fn a_later_app_shows_the_first_one_and_follows_it_when_it_has_ended() {
    const FOLDER: &str = "OPENTAG_TEST_FIRST_APP_IN";
    const NAME: &str = "a_later_app_shows_the_first_one_and_follows_it_when_it_has_ended";
    if let Some(folder) = std::env::var_os(FOLDER) {
        let Claim::First(first) = claim(folder.as_ref(), true).unwrap() else { panic!("it is the first") };
        let (ask, asked) = channel();
        let shown = AtomicBool::new(false);
        first.listen().show_with(move || {
            let ending = shown.swap(true, Ordering::SeqCst);
            ask.send(()).unwrap();
            !ending
        });
        println!("\nlistening");
        asked.recv().unwrap();
        println!("shown");
        asked.recv().unwrap();
        std::thread::sleep(Duration::from_millis(200)); // it stops its engine
        std::process::exit(0);
    }
    let dir = tempfile::tempdir().unwrap();
    let mut first = Command::new(std::env::current_exe().unwrap());
    first.args(["--exact", NAME, "--nocapture"]).env(FOLDER, dir.path());
    let mut first = first.stdout(Stdio::piped()).spawn().unwrap();
    let mut lines = BufReader::new(first.stdout.take().unwrap()).lines().map_while(Result::ok);
    assert!(lines.any(|line| line == "listening"));

    let since = Instant::now();
    assert!(matches!(claim(dir.path(), true).unwrap(), Claim::Later));
    assert!(since.elapsed() < Duration::from_millis(300), "{:?}", since.elapsed());
    assert!(lines.any(|line| line == "shown"));
    // at login there is nobody to show it to
    assert!(matches!(claim(dir.path(), false).unwrap(), Claim::Later));

    let since = Instant::now();
    assert!(matches!(claim(dir.path(), true).unwrap(), Claim::First(_)), "the first one was about to end");
    assert!(since.elapsed() >= Duration::from_millis(200));
    assert!(first.wait().unwrap().success());
    // what an app leaves that was killed, or that ended just now, is in nobody's way
    assert!(dir.path().join("app.door").exists());
    assert!(matches!(claim(dir.path(), true).unwrap(), Claim::First(_)));
}

#[test]
fn a_later_app_does_not_wait_for_the_first_one_to_load() {
    let dir = tempfile::tempdir().unwrap();
    let Claim::First(first) = claim(dir.path(), true).unwrap() else { panic!("it is the first") };
    let front = first.listen();
    let since = Instant::now();
    assert!(matches!(claim(dir.path(), true).unwrap(), Claim::Later));
    assert!(since.elapsed() < Duration::from_millis(300), "{:?}", since.elapsed());
    // what it asked for is not forgotten
    let (ask, asked) = channel();
    assert!(front.show_with(move || ask.send(()).is_ok()));
    assert!(asked.try_recv().is_err());
    assert!(matches!(claim(dir.path(), true).unwrap(), Claim::Later));
    asked.try_recv().unwrap();
}

/// What the script does in a window is in `tests/ui/desktop_window.js`.
#[test]
fn the_script_of_a_window_names_the_address_and_the_session_as_text() {
    let origin = "http://192.0.2.10:8080".to_owned();
    let session = Some("s\"1</script>".to_owned());
    let page = Page { id: "a".into(), title: "A".into(), origin, user: "olga".into(), session };
    let ends = |script: String, end: &str| assert!(script.ends_with(end), "{script}");
    ends(page.script(), r#"})("http://192.0.2.10:8080", "s\"1</script>", false);"#);
    ends(page.script_again(), r#"})("http://192.0.2.10:8080", "s\"1</script>", true);"#);
    ends(Page { session: None, ..page }.script(), r#"})("http://192.0.2.10:8080", null, false);"#);
}

#[test]
fn only_a_page_of_the_web_goes_to_the_browser() {
    let dir = tempfile::tempdir().unwrap();
    let app = app_in(dir.path(), None);
    for address in ["file:///etc/passwd", "http://192.0.2.1/", "ms-settings:about", "--help", "javascript:alert(1)"] {
        app.browse(address).unwrap_err();
    }
}
