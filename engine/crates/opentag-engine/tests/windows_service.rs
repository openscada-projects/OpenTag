//! Smoke test of the native Windows service (`opentag-engine service install|run|uninstall`).
//!
//! Runs only on Windows, only when `OPENTAG_SERVICE_SMOKE=1` (it registers a real service and an event
//! log source, so it needs an elevated session: the CI runner has one). Without the variable the test
//! returns at once, so a plain `cargo test` on a developer machine never touches the service manager.
//!
//! Flow: write a config directory with one simulator device (no PLC, no broker: the engine runs without
//! MQTT), `service install`, check what the service control manager registered (automatic start, the
//! `service run --config` command line, restart on failure), `sc start`, wait for `/health` to show the
//! device `ok`, `sc stop`, then check for a clean stop: exit code 0, `poller_stopped` in the service's log
//! file, and the "started" and "stopped" entries in the Application event log. The service is always
//! uninstalled at the end.
#![cfg(windows)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SERVICE: &str = "opentag-engine";

fn log(msg: &str) {
    println!("[windows-service-smoke] {msg}");
}

fn engine() -> &'static str {
    env!("CARGO_BIN_EXE_opentag-engine")
}

/// A command's combined stdout and stderr, and its exit code.
fn run(program: &str, args: &[&str]) -> (String, i32) {
    let out = Command::new(program).args(args).output().unwrap_or_else(|e| panic!("cannot run {program}: {e}"));
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let code = out.status.code().unwrap_or(-1);
    log(&format!("{program} {} -> exit {code}: {}", args.join(" "), text.trim().chars().take(600).collect::<String>()));
    (text, code)
}

fn run_ok(program: &str, args: &[&str]) -> String {
    let (text, code) = run(program, args);
    assert_eq!(code, 0, "{program} {} failed: {text}", args.join(" "));
    text
}

/// `(STATE, WIN32_EXIT_CODE)` from `sc query`; `("MISSING", "")` if the service does not exist.
fn sc_state() -> (String, String) {
    let (text, _) = run_quiet("sc", &["query", SERVICE]);
    let (mut state, mut exit) = (String::new(), String::new());
    for line in text.lines() {
        if let Some((key, value)) = line.trim().split_once(':') {
            match key.trim() {
                "STATE" => state = value.split_whitespace().last().unwrap_or("").to_string(),
                "WIN32_EXIT_CODE" => exit = value.split_whitespace().next().unwrap_or("").to_string(),
                _ => {}
            }
        }
    }
    (if state.is_empty() { "MISSING".into() } else { state }, exit)
}

fn run_quiet(program: &str, args: &[&str]) -> (String, i32) {
    let out = Command::new(program).args(args).output().expect("run");
    (
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)),
        out.status.code().unwrap_or(-1),
    )
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr").port()
}

/// The body of `GET /health`, or `None` while the API is not up.
fn health(port: u16) -> Option<String> {
    let mut s = TcpStream::connect_timeout(&format!("127.0.0.1:{port}").parse().ok()?, Duration::from_secs(2)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    s.write_all(b"GET /health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n").ok()?;
    let mut text = String::new();
    s.read_to_string(&mut text).ok()?;
    let (head, body) = text.split_once("\r\n\r\n")?;
    head.starts_with("HTTP/1.0 200").then(|| body.to_string())
}

fn wait_for(what: &str, timeout: Duration, mut probe: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if probe() {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    panic!("timed out after {timeout:?} waiting for {what}");
}

fn write_config(dir: &Path, api_port: u16) {
    std::fs::create_dir_all(dir).expect("config dir");
    let project = r#"{"version":2,"revision":1,"channels":[{"name":"Smoke","enabled":true,"devices":[{
        "id":"Smoke/Sim1","channel":"Smoke","name":"Sim1","driver":"simulator","host":"sim","port":0,"params":{},
        "scan_ms":500,"min_scan_ms":500,"timeout_ms":3000,"retries":2,"demote_after":3,"demote_for_ms":30000,"enabled":true,
        "publish":{"sub_device_id":"SMOKE_SIM_1","mode":"interval","interval_ms":2000,"heartbeat_ms":300000,"env":"test","format":"subdevice_json"},
        "tags":[{"name":"Ramp","address":"RAMP(10000, 0, 100)","dtype":"float32"}]}]}]}"#;
    std::fs::write(dir.join("project.json"), project).expect("project.json");
    std::fs::write(
        dir.join("node.yaml"),
        format!("instance: opentag-service-smoke\nlog_level: INFO\napi:\n  bind: 127.0.0.1\n  port: {api_port}\n"),
    )
    .expect("node.yaml");
}

fn events_since(since_unix: u64) -> Vec<String> {
    let ps = "Get-WinEvent -FilterHashtable @{LogName='Application'; ProviderName='opentag-engine'} -MaxEvents 20 \
              -ErrorAction SilentlyContinue | ForEach-Object { $_.TimeCreated.ToUniversalTime().ToString('o') + ' ' + $_.Message }";
    let (out, _) = run_quiet("powershell", &["-NoProfile", "-Command", ps]);
    // ISO timestamps compare as text; keep the entries from just before the test started.
    let cutoff = chrono_like(since_unix.saturating_sub(5));
    out.lines().filter(|l| l.len() >= 19 && l[..19] >= *cutoff).map(String::from).collect()
}

/// `YYYY-MM-DDTHH:MM:SS` (UTC) of a Unix time, without a date library.
fn chrono_like(t: u64) -> String {
    let days = (t / 86_400) as i64;
    let secs = t % 86_400;
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", secs / 3600, secs % 3600 / 60, secs % 60)
}

struct Uninstall(bool);
impl Drop for Uninstall {
    fn drop(&mut self) {
        if self.0 {
            let (_, _) = run(engine(), &["service", "uninstall"]);
            let state = sc_state().0;
            if state != "MISSING" && !std::thread::panicking() {
                panic!("the service is still registered after uninstall: {state}");
            }
        }
    }
}

#[test]
fn windows_service_installs_runs_stops_cleanly_and_uninstalls() {
    if std::env::var("OPENTAG_SERVICE_SMOKE").as_deref() != Ok("1") {
        eprintln!("OPENTAG_SERVICE_SMOKE is not 1: not touching the service manager");
        return;
    }
    let started_at = SystemTime::now().duration_since(UNIX_EPOCH).expect("clock").as_secs();
    let tmp: PathBuf = std::env::temp_dir().join(format!("opentag-svc-{}", std::process::id()));
    let config = tmp.join("config");
    let api_port = free_port();
    write_config(&config, api_port);
    let program_data = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into());
    let log_file = Path::new(&program_data).join("opentag").join("logs").join("opentag-engine.log");
    log(&format!("config {}, API :{api_port}", config.display()));

    // start clean: a service or an event source left by an earlier run or test must not decide this one
    let (_, _) = run(engine(), &["service", "uninstall"]);
    let mut guard = Uninstall(false);
    let config_arg = config.to_str().expect("utf-8 path");
    // the config is in the runner's temp directory, which LocalService cannot read: run as LocalSystem here;
    // the installers' tests (deploy/windows/smoke-msi.ps1) cover the LocalService default
    run_ok(engine(), &["service", "install", "--config", config_arg, "--account", "LocalSystem"]);
    guard.0 = true;

    let qc = run_ok("sc", &["qc", SERVICE]);
    assert!(qc.contains("AUTO_START"), "not automatic start: {qc}");
    assert!(
        qc.replace('"', "").contains(&format!("service run --config {config_arg}")),
        "unexpected command line: {qc}"
    );
    let failure = run_ok("sc", &["qfailure", SERVICE]);
    assert!(failure.to_uppercase().matches("RESTART").count() >= 3, "recovery actions: {failure}");

    run_ok(engine(), &["service", "start"]);
    assert_eq!(run(engine(), &["service", "status"]).1, 0, "status exits 0 while running");
    wait_for("/health with the device ok", Duration::from_secs(90), || {
        health(api_port).is_some_and(|h| h.contains("\"ok\":1"))
    });
    assert_eq!(sc_state().0, "RUNNING");

    run_ok(engine(), &["service", "stop"]);
    wait_for("STOPPED", Duration::from_secs(60), || sc_state().0 == "STOPPED");
    assert_eq!(run(engine(), &["service", "status"]).1, 3, "status exits 3 while stopped");
    let (state, exit_code) = sc_state();
    log(&format!("sc query: {state}, WIN32_EXIT_CODE {exit_code}"));
    assert_eq!(exit_code, "0", "the service stopped with exit code {exit_code}");

    let text = std::fs::read_to_string(&log_file).unwrap_or_default();
    assert!(text.contains("\"poller_stopped\""), "no poller_stopped in {}:\n{}", log_file.display(), tail(&text));
    let found = events_since(started_at);
    log(&format!("event log: {found:?}"));
    assert!(found.iter().any(|e| e.contains("opentag-engine started")), "no 'started' event");
    assert!(found.iter().any(|e| e.trim_end().ends_with("opentag-engine stopped")), "no 'stopped' event");
    log("OK: installed, started, healthy, stopped cleanly (exit 0, poller_stopped, events)");
}

fn tail(text: &str) -> String {
    let n = text.len().saturating_sub(4000);
    text[text.char_indices().map(|(i, _)| i).find(|&i| i >= n).unwrap_or(0)..].to_string()
}
