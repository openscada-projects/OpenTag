//! docs/spec/data-logger.md section 8 over HTTP: the log groups of a project v2 (read, create, replace and delete with
//! the rules of the config writes), the node's destinations, the status and the backlog of a running logger. The
//! engine is faked here; `opentag-engine/tests/logger_api_e2e.rs` runs the same routes against a real one.

use std::sync::Arc;

use opentag_api::EngineView;
use opentag_core::config::load_config;
use serde_json::{json, Value};

use crate::client::{revision, Api, Dir, ADMIN, OPERATOR, VIEWER};

const GROUPS: &str = "/api/v1/logger/groups";
const DESTINATIONS: &str = "/api/v1/logger/destinations";

struct Logger {
    running: bool,
}

impl EngineView for Logger {
    fn logger_status(&self) -> Value {
        if !self.running {
            return json!({"running": false, "reason": "no destination", "destinations": [], "groups": []});
        }
        json!({"running": true,
               "destinations": [{"name": "historian", "type": "postgres", "connected": false, "queued": 2,
                                 "last_error": {"time": "2026-01-01T00:00:00Z", "message": "connection refused"}}],
               "groups": [{"id": "tanks", "destination": "historian", "enabled": true, "tags": 2, "firings": 3,
                           "rows": 6, "last_row": "2026-01-01T00:00:01Z", "error": null}]})
    }

    fn logger_backlog(&self, destination: &str, limit: usize) -> Option<Value> {
        (self.running && destination == "historian").then(|| {
            json!({"destination": destination, "limit_seen": limit, "items": [{"id": 1, "group": "tanks", "rows": 2}],
                   "rejected_recent": []})
        })
    }
}

fn project() -> Value {
    json!({"version": 2, "revision": 1, "channels": [{"name": "Plant A", "devices": [
    {"id": "Plant A/PLC1", "channel": "Plant A", "name": "PLC1", "driver": "simulator", "host": "192.0.2.1", "port": 1,
     "tags": [{"name": "LEVEL", "address": "1", "dtype": "float32"}, {"name": "FLOW", "address": "2", "dtype": "float32"}]}]}],
    "log_groups": [
        {"id": "tanks", "select": {"include": ["Plant A/PLC1/*"]}, "trigger": {"kind": "interval", "every_ms": 1000},
         "destination": "historian", "table": "plant.tanks"},
    ]})
}

const NODE: &str = "instance: t
logger:
  destinations:
    historian: {type: postgres, host: 192.0.2.20, database: plant, user_env: PG_USER, password_env: PG_PASSWORD}
    files: {type: csv, directory: data/logs}
";

fn setup(running: bool) -> (Dir, Api) {
    let d = Dir::with_project(&project(), NODE);
    let a = Api::of(Arc::new(Logger { running }), &d);
    (d, a)
}

#[tokio::test]
async fn groups_are_edited_with_the_rules_of_config_writes() {
    let (d, a) = setup(true);
    let list = a.read(GROUPS).await;
    assert_eq!((&list["supported"], &list["total"]), (&json!(true), &json!(1)));
    assert_eq!(list["groups"][0]["table"], "plant.tanks");
    let rev = revision(&list);
    let new = json!({"id": "flow", "select": {"include": ["Plant A/PLC1/FLOW"]},
                     "trigger": {"kind": "on_change", "deadband": 0.5}, "destination": "files", "table": "flow"});
    let post = |body: &Value| a.post(GROUPS).json(body.clone());
    // roles and the revision
    post(&new).by(OPERATOR).at(&rev).await.expect(403);
    post(&new).by(VIEWER).at(&rev).await.expect(403);
    post(&new).by(ADMIN).await.expect(428);
    post(&new).by(ADMIN).at("0000").await.expect(412);
    // what the configuration refuses is a 422 that names the field
    for (body, loc) in [
        (
            json!({"id": "x", "select": {"include": ["Plant A/PLC1/*"]}, "trigger": {"kind": "interval", "every_ms": 1000},
                   "destination": "nowhere", "table": "t"}),
            json!(["log_groups", "x"]),
        ),
        (
            json!({"id": "x", "select": {"include": ["Plant A/PLC1/*"]}, "trigger": {"kind": "interval", "every_ms": 5},
                   "destination": "files", "table": "t"}),
            json!(["log_groups", "x", "trigger", "every_ms"]),
        ),
        (
            json!({"id": "x", "select": {"include": ["*"]}, "trigger": {"kind": "interval", "every_ms": 1000},
                   "destination": "files", "table": "bad name"}),
            json!(["log_groups", "x", "table"]),
        ),
        (
            json!({"id": "x", "select": {"include": ["*"]}, "destination": "files", "table": "t",
                   "trigger": {"kind": "condition", "when": {"tag": "Plant A/PLC1/*", "op": ">", "value": 1}}}),
            json!(["log_groups", "x", "trigger", "when"]),
        ),
        (
            json!({"id": "x", "select": {"include": ["*"]}, "destination": "files", "table": "t",
                   "trigger": {"kind": "interval", "every_ms": 1000},
                   "run": {"start": {"tag": "Plant A/PLC1/RUN", "op": ">", "value": "high"}}}),
            json!(["log_groups", "x", "run", "start"]),
        ),
    ] {
        let refused = post(&body).by(ADMIN).at(&rev).await.expect(422);
        let got = refused["detail"][0]["loc"].as_array().unwrap();
        assert!(got.starts_with(loc.as_array().unwrap()), "{body}: {refused}");
    }
    // a field this version does not know is refused, not dropped
    let mut odd = new.clone();
    odd["sql"] = json!("drop table x");
    post(&odd).by(ADMIN).at(&rev).await.expect(422);
    assert_eq!(a.read(GROUPS).await["total"], 1);

    let made = post(&new).by(ADMIN).at(&rev).await;
    assert_eq!(made.header("Location"), "/api/v1/logger/groups/flow");
    let rev = revision(&made.expect(201));
    post(&new).by(ADMIN).at(&rev).await.expect(409);
    let flow = "/api/v1/logger/groups/flow";
    let one = a.get(flow).by(VIEWER).await;
    assert_eq!(one.header("ETag"), format!("\"{rev}\""));
    assert_eq!(one.expect(200)["trigger"]["deadband"], 0.5);

    let mut changed = new.clone();
    changed["trigger"] = json!({"kind": "on_change", "deadband": 2.0, "heartbeat_ms": 60000});
    let rev = revision(&a.put(flow).by(ADMIN).at(&rev).json(changed).await.expect(200));
    let other_id = json!({"id": "other", "select": {"include": ["*"]}, "trigger": {"kind": "on_change"},
                          "destination": "files", "table": "t"});
    a.put(flow).by(ADMIN).at(&rev).json(other_id).await.expect(422);
    let rev = revision(&a.delete(flow).by(ADMIN).at(&rev).await.expect(200));
    a.delete(flow).by(ADMIN).at(&rev).await.expect(404);
    a.get(flow).by(VIEWER).await.expect(404);
    assert_eq!(d.actions(), ["logger.group.create", "logger.group.update", "logger.group.delete"]);

    // the project still loads and the last group is the one that was there
    assert_eq!(load_config(&d).unwrap().log_groups.len(), 1);
}

#[tokio::test]
async fn destinations_show_where_and_never_a_secret() {
    let (_d, a) = setup(true);
    let list = a.read(DESTINATIONS).await;
    let items = list["destinations"].as_array().unwrap();
    let names: Vec<&str> = items.iter().map(|d| d["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["files", "historian"]);
    let (files, historian) = (&items[0], &items[1]);
    assert_eq!(
        (&historian["type"], &historian["target"], &historian["used_by"], &historian["running"]),
        (&json!("postgres"), &json!("192.0.2.20:5432/plant"), &json!(["tanks"]), &json!(true))
    );
    assert_eq!(historian["status"]["last_error"]["message"], "connection refused");
    assert_eq!((&files["running"], &files["used_by"]), (&json!(false), &json!([])));
    let text = list.to_string();
    assert!(!text.contains("PG_USER") && !text.contains("PG_PASSWORD"), "no variable name leaves the node: {text}");
    // destinations cannot be changed here
    for method in ["POST", "PUT", "DELETE", "PATCH"] {
        a.ask(method, DESTINATIONS).by(ADMIN).json(json!({})).await.expect(405);
    }
}

#[tokio::test]
async fn status_and_backlog_of_a_running_logger() {
    let (_d, a) = setup(true);
    let status = a.read("/api/v1/logger/status").await;
    assert_eq!((&status["running"], &status["groups"][0]["rows"]), (&json!(true), &json!(6)));
    let backlog = "/api/v1/logger/destinations/historian/backlog";
    let seven = a.read(&format!("{backlog}?limit=7")).await;
    assert_eq!((&seven["limit_seen"], &seven["items"][0]["group"]), (&json!(7), &json!("tanks")));
    assert_eq!(a.read(backlog).await["limit_seen"], 50);
    for query in ["limit=0", "limit=501", "limit=x"] {
        a.get(&format!("{backlog}?{query}")).by(VIEWER).await.expect(422);
    }
    a.get("/api/v1/logger/destinations/nope/backlog").by(VIEWER).await.expect(404);
    a.get("/api/v1/logger/status").await.expect(401);
}

#[tokio::test]
async fn an_engine_without_a_logger_and_a_directory_without_a_project() {
    let (_d, a) = setup(false);
    let status = a.read("/api/v1/logger/status").await;
    assert_eq!((&status["running"], &status["reason"]), (&json!(false), &json!("no destination")));
    a.get("/api/v1/logger/destinations/historian/backlog").by(VIEWER).await.expect(404);

    let d = Dir::with_the_old_layout();
    let a = Api::of(Arc::new(Logger { running: false }), &d);
    let list = a.read(GROUPS).await;
    assert_eq!((&list["supported"], &list["groups"]), (&json!(false), &json!([])));
    let new = json!({"id": "x", "select": {"include": ["*"]}, "trigger": {"kind": "on_change"},
                     "destination": "d", "table": "t"});
    a.post(GROUPS).by(ADMIN).at(&revision(&list)).json(new).await.expect(409);
    assert!(!d.join("project.json").exists());
    assert_eq!(a.read(DESTINATIONS).await["destinations"], json!([]));
}

#[tokio::test]
async fn condition_triggers_and_run_windows_are_stored_as_written() {
    let (_d, a) = setup(true);
    let new = json!({
        "id": "hot-pump", "select": {"include": ["Plant A/PLC1/FLOW"]}, "destination": "files", "table": "hot",
        "trigger": {"kind": "condition", "mode": "while_true", "every_ms": 2000,
                    "when": {"and": [{"tag": "Plant A/PLC1/RUN", "op": "==", "value": true},
                                     {"tag": "Plant A/PLC1/FLOW", "op": ">=", "value": 80.5}]}},
        "run": {"start": {"tag": "Plant A/PLC1/RUN", "op": "==", "value": 1},
                "stop": {"or": [{"tag": "Plant A/PLC1/FLOW", "op": "<", "value": 5},
                                {"tag": "Plant A/PLC1/MODE", "op": "!=", "value": "auto"}]}}});
    a.edit("POST", GROUPS, new.clone()).await.expect(201);
    let hot_pump = "/api/v1/logger/groups/hot-pump";
    // what was written comes back as it was (an integer stays an integer, nothing is added)
    let stored = a.read(hot_pump).await;
    assert_eq!((&stored["trigger"], &stored["run"]), (&new["trigger"], &new["run"]));
    // a change of the condition is a replace like any other
    let mut changed = new;
    changed["trigger"] = json!({"kind": "condition", "when": {"tag": "Plant A/PLC1/RUN", "op": "==", "value": true}});
    changed.as_object_mut().unwrap().shift_remove("run");
    a.edit("PUT", hot_pump, changed.clone()).await.expect(200);
    let stored = a.read(hot_pump).await;
    assert_eq!((&stored["trigger"], stored.get("run")), (&changed["trigger"], None));
}
