//! The bundled engine under the hands of the app: `examples/fake_engine.rs` behaves as an engine may. With
//! `OPENTAG_TEST_ENGINE_BIN` the engine proper takes part too, as in CI.

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::{app_in, fake_engine, until, Run};
use opentag_desktop_core::check::{Checker, Health};
use opentag_desktop_core::engine::Phase;
use opentag_desktop_core::{Action, BUNDLED};

/// An app whose engine behaves like this, one line for each start.
fn run(behave: &str) -> Run {
    let run = Run::new(Some(fake_engine()));
    fs::create_dir_all(run.dir.path().join("data/engine")).unwrap();
    fs::write(run.dir.path().join("data/engine/behave"), behave).unwrap();
    run
}

impl Run {
    /// The ports the engine was started with.
    fn starts(&self) -> Vec<String> {
        let text = fs::read_to_string(self.dir.path().join("data/engine/starts")).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    fn start(&self) {
        assert_eq!(self.app.act(Action::StartEngine), Ok(None));
    }

    fn stop(&self) {
        assert_eq!(self.app.act(Action::StopEngine), Ok(None));
    }
}

#[test]
fn it_starts_with_a_project_of_its_own_and_keeps_its_port() {
    let run = run("good");
    assert_eq!((run.status().phase, run.starts().len()), (Phase::Stopped, 0));
    run.start();
    assert_ne!(run.status().phase, Phase::Stopped, "at once");
    let status = run.until(Phase::Running);
    assert_eq!(status.address.as_deref(), Some("http://127.0.0.1:4000"));
    let instance = fs::read_to_string(status.config.join("node.yaml")).unwrap();
    assert!(instance.starts_with("opentag-") && instance.len() > 8, "{instance}");
    run.start(); // it runs, so that is all
    run.stop();
    assert_eq!(run.until(Phase::Stopped).address, None);
    run.start();
    run.until(Phase::Running);
    assert_eq!(run.starts(), ["0", "4000"], "a free port, and then the same one");
}

#[test]
fn a_project_of_release_1_0_1_keeps_the_port_that_is_written_in_it() {
    let run = run("good");
    let config = run.dir.path().join("data/engine/config");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("node.yaml"), "as it was").unwrap();
    run.start();
    run.until(Phase::Running);
    assert_eq!(run.starts(), ["none"]);
    assert_eq!(fs::read_to_string(config.join("node.yaml")).unwrap(), "as it was");
}

#[test]
fn it_is_started_again_after_a_crash() {
    let run = run("crash\ngood");
    run.start();
    let status = run.until(Phase::Waiting);
    assert!(status.text.contains("3") && status.text.contains("again after 1 s"), "{}", status.text);
    assert_eq!(status.log_end.as_deref(), Some("the last line of the log\n"));
    let since = Instant::now();
    let status = run.until(Phase::Running);
    assert!(since.elapsed() < Duration::from_secs(5), "NFR-6");
    assert_eq!((status.address.as_deref(), status.log_end), (Some("http://127.0.0.1:4000"), None));
    assert_eq!(run.starts(), ["0", "4000"]);
}

#[test]
fn a_port_that_another_program_took_is_left_to_it() {
    let run = run("good\ntaken");
    run.start();
    run.until(Phase::Running);
    run.stop();
    run.until(Phase::Stopped);
    run.start();
    let status = run.until(Phase::Running);
    assert!(status.text.ends_with("Another program has port 4000"), "{}", status.text);
    assert_eq!(run.starts(), ["0", "4000", "0"]);
}

#[test]
fn a_project_that_does_not_load_is_not_tried_again() {
    let run = run("config\ngood");
    run.start();
    let status = run.until(Phase::Failed);
    assert_eq!(status.text, "the config of the test");
    let refused = run.app.open("nobody").unwrap_err();
    assert!(refused.contains("not in the list"), "{refused}");
    assert_eq!(run.starts().len(), 1);
    // when the person has changed something they start it themselves
    run.start();
    run.until(Phase::Running);
}

#[test]
fn a_folder_that_another_engine_still_uses_is_waited_for() {
    let run = run("folder\ngood");
    run.start();
    assert!(run.until(Phase::Waiting).text.starts_with("the folder_in_use of the test. It is"));
    run.stop();
    assert_eq!(run.status().phase, Phase::Stopped, "there is nothing to wait for");
    run.start();
    run.until(Phase::Running);
}

#[test]
fn one_that_is_not_ready_yet_holds_nobody_up_and_can_be_stopped() {
    let run = run("slow");
    run.start();
    let since = Instant::now();
    assert_eq!(run.status().phase, Phase::Starting);
    assert!(since.elapsed() < Duration::from_millis(10), "{:?}", since.elapsed());
    run.stop();
    run.until(Phase::Stopped);
}

#[test]
fn one_that_is_wanted_again_while_it_stops_comes_back() {
    let run = run("last words\ngood");
    run.start();
    run.until(Phase::Running);
    run.stop();
    assert_eq!(run.status().phase, Phase::Stopping);
    run.start();
    run.until(Phase::Running);
    assert_eq!(run.starts().len(), 2);
}

#[test]
fn opening_it_starts_it_and_says_when_it_cannot() {
    let run = run("good\nconfig");
    let page = run.app.open(BUNDLED).unwrap();
    assert_eq!(page.url(), "http://127.0.0.1:4000/ui/");
    // the fake engine gives the token it got for its version
    assert!(run.status().text.contains(page.token.as_deref().unwrap()));
    assert_eq!(run.app.open(BUNDLED), Ok(page), "nothing changed");
    assert_eq!(run.app.state().settings.last.unwrap().id, BUNDLED);
    run.stop();
    let refused = run.app.open(BUNDLED).unwrap_err();
    assert_eq!(refused, "The engine does not run. the config of the test");
}

#[test]
fn it_ends_with_the_app() {
    let run = run("last words");
    run.start();
    run.until(Phase::Running);
    run.app.quit();
    assert_eq!(run.status().phase, Phase::Stopped);
}

#[test]
fn a_program_that_is_not_there_is_named() {
    let run = Run::new(Some("/nowhere/opentag-engine".into()));
    run.start();
    assert!(run.until(Phase::Failed).text.contains("Cannot begin a project"));
}

/// The engine proper: a new project, the token, the port that stays, and the port that was taken.
#[test]
fn the_engine_proper_runs_answers_and_stops() {
    let Some(program) = std::env::var_os("OPENTAG_TEST_ENGINE_BIN").map(PathBuf::from) else {
        eprintln!("skipped: OPENTAG_TEST_ENGINE_BIN names no engine");
        return;
    };
    let run = Run::new(Some(program.clone()));
    let page = run.app.open(BUNDLED).unwrap();
    let checked = Checker::default().check(&page.origin, page.token.as_deref());
    assert!(checked.health == Health::Fine && checked.text.contains("(admin)"), "{checked:?}");
    assert!(checked.text.starts_with("opentag-") && checked.text.contains("no devices"), "{checked:?}");
    let without = Checker::default().check(&page.origin, None);
    assert!(without.text.ends_with("it needs a token"), "{without:?}");
    run.app.quit();
    let gone = Checker::default().check(&page.origin, None);
    assert_eq!(gone.health, Health::Down);

    // another start of the app: the same address, another token
    let again = app_in(run.dir.path(), Some(program.clone()));
    let next = again.open(BUNDLED).unwrap();
    assert_eq!(next.origin, page.origin);
    assert_ne!(next.token, page.token);
    again.quit();

    // and when another program has the port meanwhile
    let taken = std::net::TcpListener::bind(page.origin.strip_prefix("http://").unwrap()).unwrap();
    let elsewhere = app_in(run.dir.path(), Some(program));
    let page = elsewhere.open(BUNDLED).unwrap();
    assert_ne!(page.origin, next.origin);
    let text = elsewhere.state().engine.unwrap().text;
    assert!(text.contains("Another program has port"), "{text}");
    elsewhere.quit();
    drop(taken);
    let log = until("the log", || fs::read_to_string(run.dir.path().join("data/engine/logs/engine.log")).ok());
    assert!(!log.contains(page.token.as_deref().unwrap()), "the token is in the log");
}
