//! [`opentag_shared::child`] against a program that behaves as an engine may, well or badly. The program is this test itself:
//! started with the arguments of an engine it is one, and the name of its configuration folder says which. The engine proper is
//! held to the same contract by `opentag-engine/tests/run_child.rs`.

use std::io::Read;
use std::path::Path;
use std::process::exit;
use std::sync::mpsc::{channel, Receiver};
use std::thread::sleep;
use std::time::{Duration, Instant};

use opentag_shared::child::{self, launch, End, Engine, Failed, Line, News, Reason, Spec};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "run") {
        return engine(&args);
    }
    let tests: [(&str, fn()); 7] = [
        ("it_says_its_port_and_stops_when_asked", it_says_its_port_and_stops_when_asked),
        ("it_stops_when_it_is_dropped", it_stops_when_it_is_dropped),
        ("it_says_why_it_cannot_start", it_says_why_it_cannot_start),
        ("one_that_ends_without_a_word_is_described", one_that_ends_without_a_word_is_described),
        ("one_that_is_not_ready_can_be_stopped", one_that_is_not_ready_can_be_stopped),
        ("a_crash_comes_with_its_last_words", a_crash_comes_with_its_last_words),
        ("one_that_does_not_stop_can_be_killed", one_that_does_not_stop_can_be_killed),
    ];
    // the arguments of `cargo test`: a filter, and options that mean nothing here
    let wanted = args[1..].iter().find(|a| !a.starts_with('-'));
    if args.iter().any(|a| a == "--list") {
        tests.iter().for_each(|(name, _)| println!("{name}: test"));
        return;
    }
    let mut ran = 0;
    for (name, test) in tests.iter().filter(|(name, _)| wanted.is_none_or(|w| name.contains(w.as_str()))) {
        test(); // a panic ends the program with its text
        println!("test {name} ... ok");
        ran += 1;
    }
    println!("\ntest result: ok. {ran} passed; 0 failed");
}

/// The engine this test is when it is started as one.
fn engine(args: &[String]) {
    let given = |name: &str| args.iter().position(|a| a == name).map(|i| args[i + 1].clone());
    let option = |name: &str| given(name).expect(name);
    assert!(args.iter().any(|a| a == "--child"));
    let kind = Path::new(&option("--config")).file_name().unwrap().to_string_lossy().into_owned();
    let port = given("--api-port").map_or(0, |port| port.parse().unwrap());
    let ready = || child::say(&Line::Ready { port, version: std::env::var(child::SECRET_ENV).unwrap() }).unwrap();
    let until_told = || drop(std::io::stdin().read_to_end(&mut Vec::new()));
    match kind.as_str() {
        "good" => {
            println!("something a library writes to the standard output");
            ready();
            until_told();
            std::fs::write(option("--log-file"), "stopped").unwrap();
        }
        "refused" => {
            child::say(&Line::Failed(Failed::new(Reason::Config, "node.yaml: no"))).unwrap();
            exit(1);
        }
        "wordless" => {
            eprintln!("error: unexpected argument '--child'");
            exit(2);
        }
        "slow" => until_told(), // it is asked to stop before it is ready
        "crashes" => {
            ready();
            let _ = std::io::stdin().read(&mut [0]); // until it is told to
            panic!("over");
        }
        "stubborn" => {
            ready();
            sleep(Duration::from_secs(60));
        }
        other => panic!("no such engine: {other}"),
    }
}

/// Start the engine of this name, and hear what becomes of it.
fn run(kind: &str, port: Option<u16>) -> (Engine, Receiver<News>) {
    let (program, folder) = (std::env::current_exe().unwrap(), std::env::temp_dir());
    let (config, log) = (folder.join(kind), log(kind));
    let (tell, news) = channel();
    let spec = Spec { program: &program, config: &config, folder: &folder, log: &log, port, secret: "t0k" };
    (launch(spec, move |n| tell.send(n).unwrap()).unwrap(), news)
}

fn log(kind: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("opentag-child-{kind}-{}.log", std::process::id()))
}

const LONG: Duration = Duration::from_secs(20);

/// The engine is ready.
fn ready(news: &Receiver<News>) {
    let line = Line::Ready { port: 4711, version: "t0k".into() };
    assert_eq!(news.recv_timeout(LONG), Ok(News::Said(line)));
}

/// How it ended, which is the last that is heard of it.
fn end(news: &Receiver<News>) -> End {
    let Ok(News::Ended(end)) = news.recv_timeout(LONG) else { panic!("it goes on") };
    assert!(news.recv_timeout(LONG).is_err());
    end
}

fn it_says_its_port_and_stops_when_asked() {
    let (mut engine, news) = run("good", Some(4711));
    ready(&news);
    assert_ne!(engine.pid(), std::process::id());
    engine.ask_to_stop();
    assert!(end(&news).clean);
    assert_eq!(std::fs::read_to_string(log("good")).unwrap(), "stopped");
    engine.ask_to_stop();
    engine.kill(); // one that has ended does not mind
    std::fs::remove_file(log("good")).unwrap();
}

fn it_stops_when_it_is_dropped() {
    let (engine, news) = run("good", Some(4711));
    ready(&news);
    drop(engine);
    assert!(end(&news).clean);
    std::fs::remove_file(log("good")).unwrap();
}

fn it_says_why_it_cannot_start() {
    let (_engine, news) = run("refused", None);
    let refused = Line::Failed(Failed::new(Reason::Config, "node.yaml: no"));
    assert_eq!(news.recv_timeout(LONG), Ok(News::Said(refused)));
    assert!(!end(&news).clean);
    let nowhere = Path::new("/nowhere/opentag-engine");
    let spec = Spec { program: nowhere, config: nowhere, folder: Path::new("."), log: nowhere, port: None, secret: "" };
    let missing = launch(spec, |_| panic!("there is no engine")).err().unwrap();
    assert_eq!(missing.reason, Reason::NotStarted);
    assert!(missing.message.contains("opentag-engine"), "{missing}");
}

fn one_that_ends_without_a_word_is_described() {
    let (_engine, news) = run("wordless", None);
    let end = end(&news);
    assert!(!end.clean && end.text.contains("unexpected argument '--child'"), "{end:?}");
}

fn one_that_is_not_ready_can_be_stopped() {
    let (mut engine, news) = run("slow", None);
    engine.ask_to_stop();
    assert!(end(&news).clean);
}

fn a_crash_comes_with_its_last_words() {
    let (mut engine, news) = run("crashes", Some(4711));
    ready(&news);
    engine.ask_to_stop(); // this one takes that badly
    let end = end(&news);
    assert!(!end.clean && end.text.contains("over"), "{end:?}");
}

fn one_that_does_not_stop_can_be_killed() {
    let (mut engine, news) = run("stubborn", Some(4711));
    ready(&news);
    engine.ask_to_stop();
    assert!(news.recv_timeout(Duration::from_millis(200)).is_err());
    let since = Instant::now();
    engine.kill();
    assert!(!end(&news).clean);
    assert!(since.elapsed() < LONG);
}
