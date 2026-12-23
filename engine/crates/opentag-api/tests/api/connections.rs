//! The connections of the node over HTTP (RFC 0006 section 10.3). The rules of a change are tested in `opentag-core`
//! (`tests/connection_edit.rs`); here is who may ask, and what an answer has.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::client::{detail, revision, Api, Dir, ADMIN, OPERATOR, VIEWER};
use crate::engine::Engine;

const CONNECTIONS: &str = "/api/v1/connections";
const TEST: &str = "/api/v1/connections/_test";
const HISTORIAN: &str = "/api/v1/connections/historian";

const NODE: &str = "instance: t
connections:
  historian: {type: mqtt, host: 192.0.2.30, username: tags, password_env: OPENTAG_API_TEST_HISTORIAN}
";

const SECRET: &str = "s3cret-of-the-test";

fn setup() -> (Dir, Api) {
    let project = json!({"version": 2, "revision": 1, "name": "p",
        "channels": [{"name": "Plant A", "devices": [
            {"id": "Plant A/PLC1", "channel": "Plant A", "name": "PLC1", "driver": "simulator", "host": "192.0.2.1",
             "port": 502, "tags": [{"name": "FLOW_1", "address": "1", "dtype": "int16"}]}]}],
        "streams": [{"id": "packing", "select": {"include": ["Plant A/**"]}, "trigger": {"kind": "on_change"},
                     "shape": {"kind": "template", "template": "{\"v\": {{value}}}"},
                     "sink": {"type": "mqtt", "connection": "historian", "topic": "t"}}]});
    let d = Dir::with_project(&project, NODE);
    let a = Api::of(Arc::new(Engine::default()), &d);
    (d, a)
}

fn erp() -> Value {
    json!({"name": "erp", "type": "http", "base_url": "https://erp.example/in", "auth": "bearer_env", "token": SECRET})
}

#[tokio::test]
async fn everybody_sees_the_names_and_only_an_admin_the_settings() {
    let (_d, a) = setup();
    let list = a.get(CONNECTIONS).by(VIEWER).await.expect(200);
    assert_eq!(list["connections"], json!([{"name": "historian", "type": "mqtt", "used_by": ["packing"]}]));
    assert_eq!(list["file_dirs"], json!(["data/exports"]));
    let text = list.to_string();
    assert!(!text.contains("192.0.2.30") && !text.contains("tags") && !text.contains("OPENTAG_API_TEST"), "{text}");

    let rev = a.revision().await;
    for role in [VIEWER, OPERATOR] {
        a.get(HISTORIAN).by(role).await.expect(403);
        a.post(CONNECTIONS).by(role).at(&rev).json(erp()).await.expect(403);
        a.put(HISTORIAN).by(role).at(&rev).json(erp()).await.expect(403);
        a.delete(HISTORIAN).by(role).at(&rev).await.expect(403);
        a.post(TEST).by(role).json(erp()).await.expect(403);
    }

    let one = a.get(HISTORIAN).by(ADMIN).await;
    assert_eq!(one.header("ETag"), format!("\"{rev}\""));
    let one = one.expect(200);
    assert_eq!(
        one,
        json!({"name": "historian", "type": "mqtt",
               "settings": {"type": "mqtt", "host": "192.0.2.30", "port": 1883, "username": "tags"},
               "secrets": {"password": {"set": false, "kept_by": null}},
               "revision": rev, "used_by": ["packing"], "file_dirs": ["data/exports"]})
    );
    a.get("/api/v1/connections/nope").by(ADMIN).await.expect(404);
}

#[tokio::test]
async fn a_connection_is_made_changed_and_deleted_under_the_rules_of_every_edit() {
    let (d, a) = setup();
    let rev = a.revision().await;
    a.post(CONNECTIONS).by(ADMIN).json(erp()).await.expect(428);
    a.post(CONNECTIONS).by(ADMIN).at("old").json(erp()).await.expect(412);
    a.post(CONNECTIONS).by(ADMIN).at(&rev).body("{").await.expect(422);

    let made = a.post(CONNECTIONS).by(ADMIN).at(&rev).json(erp()).await;
    assert_eq!(made.header("Location"), "/api/v1/connections/erp");
    let made = made.expect(201);
    let rev = revision(&made);
    assert_eq!(made["files"], json!(["opentag.ui.env", "node.yaml"]));
    assert_eq!(
        made["data"]["secrets"],
        json!({"password": {"set": false, "kept_by": null}, "token": {"set": true, "kept_by": "ui"}})
    );
    a.post(CONNECTIONS).by(ADMIN).at(&rev).json(erp()).await.expect(409);

    // the secret is kept for this server and for no other
    let one = "/api/v1/connections/erp";
    let mut body = erp();
    body.as_object_mut().unwrap().shift_remove("token");
    body["timeout_ms"] = json!(2000);
    let changed = a.put(one).by(ADMIN).at(&rev).json(body.clone()).await.expect(200);
    assert_eq!((&changed["action"], &changed["files"]), (&json!("connection.update"), &json!(["node.yaml"])));
    let rev = revision(&changed);
    body["base_url"] = json!("https://elsewhere.example/in");
    let refused = a.put(one).by(ADMIN).at(&rev).json(body.clone()).await.expect(422);
    assert_eq!(refused["detail"][0]["loc"], json!(["body", "token"]), "{refused}");
    assert!(refused["message"].as_str().unwrap().contains("type the token again: base_url has changed"), "{refused}");
    body["token_env"] = json!("OPENTAG_API_TOKEN");
    let refused = a.put(one).by(ADMIN).at(&rev).json(body).await.expect(422);
    assert_eq!(refused["detail"][0]["loc"], json!(["body", "token_env"]), "{refused}");

    let refused = a.delete(HISTORIAN).by(ADMIN).at(&rev).await.expect(409);
    assert!(refused.to_string().contains("packing"), "{refused}");
    a.delete(one).by(ADMIN).await.expect(428);
    a.delete(one).by(ADMIN).at(&rev).await.expect(200);
    a.delete(one).by(ADMIN).at(&a.revision().await).await.expect(404);

    assert_eq!(d.actions(), ["connection.create", "connection.update", "connection.delete"]);
    for said in [json!(d.audited()), made, changed] {
        assert!(!said.to_string().contains(SECRET), "{said}");
    }
}

#[tokio::test]
async fn a_connection_is_tried_with_the_secrets_it_may_have_and_nothing_is_written() {
    let (d, a) = setup();
    let rev = a.revision().await;
    a.post(CONNECTIONS).by(ADMIN).at(&rev).json(erp()).await.expect(201);
    let before = (d.text("node.yaml"), d.text("opentag.ui.env"), d.actions());
    let test = |body: Value| a.post(TEST).by(ADMIN).json(body);

    // it does not work, which is no error of the request
    let answer = test(erp()).await.expect(200);
    assert_eq!((&answer["ok"], &answer["message"], &answer["secrets"]), (&json!(false), &json!("http"), &json!(1)));
    let mut kept = erp();
    kept.as_object_mut().unwrap().shift_remove("token");
    assert_eq!(test(kept.clone()).await.expect(200)["secrets"], 1, "that of the saved connection");
    kept["base_url"] = json!("https://elsewhere.example/in");
    let refused = test(kept).await.expect(422);
    assert_eq!(refused["detail"][0]["loc"], json!(["body", "token"]), "{refused}");
    let nowhere = json!({"type": "file", "directory": "/etc"});
    assert!(test(nowhere).await.expect(422)["message"].as_str().unwrap().contains("data/exports"));
    let busy = test(json!({"type": "file", "directory": "data/exports"})).await.expect(409);
    assert!(detail(&busy).contains("being tried"), "{busy}");
    assert_eq!((d.text("node.yaml"), d.text("opentag.ui.env"), d.actions()), before);
}
