//! Store and forward against a **real** `opentag-engine run` (plan 11, SAF-03/04/06/14/16/19): the outbox of a
//! logger destination is made unusable, filled, held, purged and restarted through the API and the file system, and
//! the node keeps running, says what is wrong, and recovers. No broker or server is needed.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

mod common;
use common::Node;

const AGENT: &str = "logger-db";

fn project() -> Value {
    json!({"version": 2, "revision": 1, "name": "outbox-e2e",
    "channels": [{"name": "Sim", "devices": [{"id": "Sim/S1", "channel": "Sim", "name": "S1", "driver": "simulator",
        "host": "sim", "port": 0, "scan_ms": 100, "min_scan_ms": 100,
        "tags": [{"name": "N", "address": "COUNTER", "dtype": "int32"}]}]}],
    "log_groups": [{"id": "counts", "select": {"include": ["Sim/S1/N"]},
        "trigger": {"kind": "interval", "every_ms": 100}, "destination": "db", "table": "counts"}]})
}

/// A node whose only durable agent is the logger destination `db`; `saf` is added to the `saf:` line of node.yaml.
fn node(name: &str, saf: &str, destination: &str) -> Node {
    let node = Node::prepare(name, project(), false);
    let yaml = node.dir.join("cfg/node.yaml");
    let mut text = std::fs::read_to_string(&yaml).unwrap();
    if !saf.is_empty() {
        text = text.replacen("saf: {path:", &format!("saf: {{{saf}, path:"), 1);
    }
    text.push_str(&format!(
        "logger:\n  outbox_dir: '{}'\n  destinations:\n    db: {{type: sqlite, path: '{}'}}\n",
        node.dir.join("outbox").display(),
        node.dir.join(destination).display(),
    ));
    std::fs::write(&yaml, text).unwrap();
    node
}

fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < Duration::from_secs(60), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn outbox(n: &Node) -> Value {
    let (code, body) = n.http("GET", &format!("/api/v1/north/{AGENT}/outbox"), "vera", None);
    assert_eq!(code, 200, "{body}");
    body
}

fn health(n: &Node) -> Value {
    n.try_http("GET", "/health", None, &[], None).unwrap().1
}

fn post(n: &Node, token: &str, action: &str, if_match: Option<&str>) -> (u16, Value) {
    let headers: Vec<(&str, String)> = if_match.map(|v| ("If-Match", v.to_string())).into_iter().collect();
    n.try_http("POST", &format!("/api/v1/north/{AGENT}/outbox/{action}"), Some(token), &headers, None).unwrap()
}

fn written(n: &Node) -> u64 {
    let (_, s) = n.http("GET", "/api/v1/logger/status", "vera", None);
    s["destinations"]
        .as_array()
        .and_then(|d| d.iter().find(|d| d["name"] == "db"))
        .map_or(0, |d| d["written_rows"].as_u64().unwrap_or(0))
}

fn events(n: &Node) -> Vec<Value> {
    let (_, body) = n.http("GET", "/api/v1/events?limit=500", "vera", None);
    body["items"].as_array().or(body.as_array()).cloned().unwrap_or_default()
}

fn has_event(n: &Node, name: &str) -> bool {
    events(n).iter().any(|e| e["event"] == name && e["agent"] == AGENT)
}

#[test]
fn an_outbox_that_cannot_be_opened_degrades_the_node_and_recovers_when_the_directory_is_fixed() {
    let mut n = node("degraded", "", "log.sqlite");
    // a file where the outbox directory should be: the outbox file can never be created
    std::fs::write(n.dir.join("outbox"), "not a directory").unwrap();
    n.start();

    // the engine runs, and says what is wrong
    let h = health(&n);
    assert_eq!(
        (h["status"].clone(), h["saf_ok"].clone(), h["saf_problem"].clone()),
        (json!("degraded"), json!(false), json!("unavailable")),
        "{h}"
    );
    assert_eq!(h["saf_problem_agents"], json!([AGENT]));
    until("rows to wait in memory", || outbox(&n)["memory_messages"].as_u64().unwrap_or(0) >= 3);
    let o = outbox(&n);
    assert_eq!(
        (o["state"].clone(), o["available"].clone(), o["kind"].clone()),
        (json!("degraded"), json!(false), json!("logger")),
        "{o}"
    );
    assert!(o["last_error"].is_string(), "{o}");
    assert!(has_event(&n, "saf.open_failed"), "{:?}", events(&n));
    let listed = n.http("GET", "/api/v1/outboxes", "vera", None).1;
    assert!(
        listed["items"].as_array().unwrap().iter().any(|i| i["agent"] == AGENT && i["state"] == "degraded"),
        "{listed}"
    );
    // the system tags say it too
    until("the agent's _System._North folder", || {
        let (_, tags) = n.http("GET", "/api/v1/system/tags", "vera", None);
        tags.to_string().contains("_System._North.logger-db._OutboxMemoryMessages")
    });
    assert_eq!(written(&n), 0, "nothing is written while the outbox cannot be used");

    // fixed: the next housekeeping opens the file, the rows in memory move into it and are written
    std::fs::remove_file(n.dir.join("outbox")).unwrap();
    until("the outbox to recover", || outbox(&n)["state"] == "ok");
    until("the rows to be written", || written(&n) >= 5);
    let h = health(&n);
    assert_eq!((h["status"].clone(), h["saf_ok"].clone()), (json!("ok"), json!(true)), "{h}");
    assert!(has_event(&n, "saf.recovered"), "{:?}", events(&n));
    assert_eq!(outbox(&n)["memory_messages"], 0);
}

#[test]
fn pause_resume_and_purge_under_load_are_admin_only_audited_and_guarded() {
    let mut n = node("controls", "", "log.sqlite");
    n.start();
    until("rows to be written", || written(&n) >= 3);

    // viewers and operators may look, not touch
    for token in ["vera", "olga"] {
        for action in ["pause", "resume", "purge"] {
            assert_eq!(post(&n, token, action, Some("0")).0, 403, "{token} {action}");
        }
    }
    assert_eq!(n.http("GET", &format!("/api/v1/north/{AGENT}/outbox"), "olga", None).0, 200);
    assert_eq!(n.http("POST", "/api/v1/north/nope/outbox/pause", "ada", None).0, 404);

    // pause: the outbox keeps queueing and nothing is forwarded
    let (code, body) = post(&n, "ada", "pause", None);
    assert_eq!((code, body["state"].clone(), body["paused"].clone()), (200, json!("paused"), json!(true)), "{body}");
    std::thread::sleep(Duration::from_millis(1500));
    let (rows, queued) = (written(&n), outbox(&n)["messages"].as_u64().unwrap());
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(written(&n), rows, "nothing is forwarded while paused");
    assert!(outbox(&n)["messages"].as_u64().unwrap() > queued, "the outbox keeps queueing while paused");
    let o = outbox(&n);
    assert!(o["bytes"].as_u64().unwrap() > 0 && o["oldest_age_s"].as_f64().unwrap() > 1.0, "{o}");
    assert_eq!(health(&n)["status"], "ok", "a pause is not a fault");

    // purge needs the count the operator saw
    assert_eq!(post(&n, "ada", "purge", None).0, 428);
    assert_eq!(post(&n, "ada", "purge", Some("many")).0, 422);
    let seen = outbox(&n)["messages"].as_u64().unwrap();
    let (code, body) = post(&n, "ada", "purge", Some(&format!("\"{}\"", seen + 1_000_000)));
    assert_eq!(code, 412, "{body}");
    // under load the count moves between looking and purging: a stale count is refused, a fresh one is taken
    let mut purged = None;
    for _ in 0..20 {
        let seen = outbox(&n)["messages"].as_u64().unwrap();
        let (code, body) = post(&n, "ada", "purge", Some(&seen.to_string()));
        if code == 200 {
            purged = Some((seen, body));
            break;
        }
        assert_eq!(code, 412, "{body}");
    }
    let (seen, body) = purged.expect("a purge went through");
    assert!(body["purged"].as_u64().unwrap() >= seen, "{body}");
    assert!(body["messages"].as_u64().unwrap() < seen, "{body}");
    assert_eq!(body["paused"], true, "a purge does not resume");

    // resume: forwarding goes on with what came in since
    let (code, body) = post(&n, "ada", "resume", None);
    assert_eq!((code, body["state"].clone()), (200, json!("ok")), "{body}");
    until("rows to flow again", || written(&n) > rows);
    until("the backlog to drain", || outbox(&n)["messages"].as_u64().unwrap() <= 3);

    // every action is in the audit log, in order, and the log verifies
    let actions: Vec<String> = n
        .audit_lines()
        .iter()
        .filter_map(|l| l["action"].as_str().map(str::to_string))
        .filter(|a| a.starts_with("outbox."))
        .collect();
    assert_eq!(actions, ["outbox.pause", "outbox.purge", "outbox.resume"]);
    assert!(n.audit_verify());
    // and /metrics has the per-agent gauges
    let (_, _) = n.try_http("GET", "/metrics", Some("vera"), &[], None).unwrap();
    let text = raw_get(&n, "/metrics");
    for name in
        ["north_backlog_messages", "north_backlog_bytes", "north_backlog_age_seconds", "saf_available", "saf_paused"]
    {
        assert!(text.contains(&format!("{name}{{agent=\"{AGENT}\"}}")), "{name} in /metrics");
    }
}

/// The body of a GET that is not JSON.
fn raw_get(n: &Node, path: &str) -> String {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", n.port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer t-vera\r\n\r\n").unwrap();
    let mut raw = String::new();
    s.read_to_string(&mut raw).unwrap();
    raw
}

#[test]
fn a_disk_below_the_reserve_stops_the_outbox_growing_and_the_status_says_so() {
    // a reserve no disk has: the volume is always below it
    let mut n = node("reserve", "min_free_bytes: 562949953421312, disk_policy: refuse", "log.sqlite");
    n.start();
    until("messages to be refused", || outbox(&n)["dropped_disk"].as_u64().unwrap_or(0) >= 3);
    let o = outbox(&n);
    assert_eq!(
        (o["state"].clone(), o["disk_low"].clone(), o["messages"].clone()),
        (json!("disk_low"), json!(true), json!(0)),
        "{o}"
    );
    assert_eq!(o["disk_policy"], "refuse");
    let h = health(&n);
    assert_eq!((h["status"].clone(), h["saf_problem"].clone()), (json!("degraded"), json!("disk_low")), "{h}");
    assert!(has_event(&n, "saf.disk_low"), "{:?}", events(&n));
    assert_eq!(written(&n), 0, "a refused message is not written");
}

#[test]
fn a_backlog_survives_a_restart_and_drains_once_the_destination_works() {
    let mut n = node("restart", "", "blocker/x.sqlite");
    // the database can not be opened: its rows wait in the outbox
    std::fs::write(n.dir.join("blocker"), "not a directory").unwrap();
    n.start();
    until("a backlog", || outbox(&n)["messages"].as_u64().unwrap_or(0) >= 10);
    n.stop();
    let file = n.dir.join("outbox/db.sqlite");
    assert!(file.exists(), "the outbox is a file of its own, per agent");

    // restart: the backlog is still there, and still waiting
    n.start();
    let o = outbox(&n);
    assert!(o["messages"].as_u64().unwrap() >= 10, "{o}");
    assert_eq!(o["state"], "ok", "an outbox with a backlog is not a fault: {o}");

    // the destination is fixed: the whole backlog is written, oldest first
    let held = o["messages"].as_u64().unwrap();
    std::fs::remove_file(n.dir.join("blocker")).unwrap();
    std::fs::create_dir(n.dir.join("blocker")).unwrap();
    until("the backlog to drain", || written(&n) >= held);
    until("the outbox to be empty", || outbox(&n)["messages"].as_u64().unwrap() <= 3);
}

fn sparkplug_node(name: &str) -> Node {
    let mut p = project();
    p.as_object_mut().unwrap().remove("log_groups");
    let node = Node::prepare(name, p, false);
    let yaml = node.dir.join("cfg/node.yaml");
    let mut text = std::fs::read_to_string(&yaml).unwrap();
    text.push_str("sparkplug: {enabled: true}\n");
    std::fs::write(&yaml, text).unwrap();
    node
}

fn queue_two(path: &std::path::Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut old = opentag_north::saf::StoreAndForward::open(path, 1 << 20).unwrap();
    old.put("spBv1.0/g/DDATA/n/d", b"one", 1, false).unwrap();
    old.put("spBv1.0/g/DDATA/n/d", b"two", 1, false).unwrap();
    old.close();
}

fn sparkplug_outbox(n: &Node) -> Value {
    let (code, body) = n.http("GET", "/api/v1/north/sparkplug/outbox", "vera", None);
    assert_eq!(code, 200, "{body}");
    body
}

#[test]
fn the_sparkplug_outbox_of_an_earlier_version_is_taken_over_without_losing_a_message() {
    let n = sparkplug_node("migrate");
    let legacy = n.dir.join("data/sparkplug-outbox.sqlite");
    queue_two(&legacy);
    let mut n = n;
    n.start();
    let o = sparkplug_outbox(&n);
    // the broker is not there: both messages are still queued, in the file of the agent's own
    // (a node that is offline may queue a message or two of its own meanwhile)
    assert!(o["messages"].as_u64().unwrap() >= 2 && o["kind"] == "sparkplug", "{o}");
    assert!(o["path"].as_str().unwrap().replace('\\', "/").ends_with("outbox/sparkplug.sqlite"), "{o}");
    assert!(!legacy.exists(), "the old file was moved, not copied");
    assert!(n.dir.join("data/outbox/sparkplug.sqlite").exists());
    // the MQTT agent keeps its own file, untouched
    let (_, all) = n.http("GET", "/api/v1/outboxes", "vera", None);
    let agents: Vec<&str> = all["items"].as_array().unwrap().iter().map(|i| i["agent"].as_str().unwrap()).collect();
    assert!(agents.contains(&"mqtt") && agents.contains(&"sparkplug"), "{all}");
    // a restart finds it where it now is
    n.stop();
    n.start();
    assert!(sparkplug_outbox(&n)["messages"].as_u64().unwrap() >= 2);
}

#[test]
fn when_both_the_old_and_the_new_sparkplug_outbox_exist_the_new_one_is_used_and_the_old_one_is_left_alone() {
    let mut n = sparkplug_node("both");
    let legacy = n.dir.join("data/sparkplug-outbox.sqlite");
    queue_two(&legacy);
    queue_two(&n.dir.join("data/outbox/sparkplug.sqlite"));
    {
        // make the new one distinguishable: three messages
        let mut s =
            opentag_north::saf::StoreAndForward::open(n.dir.join("data/outbox/sparkplug.sqlite"), 1 << 20).unwrap();
        s.put("t", b"three", 1, false).unwrap();
        s.close();
    }
    n.start();
    assert!(sparkplug_outbox(&n)["messages"].as_u64().unwrap() >= 3, "the new file's three messages");
    assert!(legacy.exists(), "nothing is deleted that was not asked to be");
    assert!(events(&n).iter().any(|e| e["event"] == "saf.legacy_ignored"), "{:?}", events(&n));
}

#[test]
fn the_mqtt_and_logger_outboxes_are_isolated_from_each_other() {
    // the logger's outbox cannot be opened; the MQTT agent's is fine and says so
    let mut n = node("isolated", "", "log.sqlite");
    std::fs::write(n.dir.join("outbox"), "not a directory").unwrap();
    n.start();
    let (_, all) = n.http("GET", "/api/v1/outboxes", "vera", None);
    let state =
        |agent: &str| all["items"].as_array().unwrap().iter().find(|i| i["agent"] == agent).map(|i| i["state"].clone());
    assert_eq!(state("mqtt"), Some(json!("ok")), "{all}");
    assert_eq!(state(AGENT), Some(json!("degraded")), "{all}");
    // pausing the MQTT agent does not touch the logger's
    let (code, _) = n.try_http("POST", "/api/v1/north/mqtt/outbox/pause", Some("ada"), &[], None).unwrap();
    assert_eq!(code, 200);
    assert_eq!(outbox(&n)["paused"], false);
}
