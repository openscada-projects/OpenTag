//! Many tags in one change, from a pattern or from a browse (API-29, TAG-09).

use std::sync::Arc;

use serde_json::{json, Value};

use crate::client::{revision, Api, Dir, ADMIN, VIEWER};
use crate::engine::Engine;

const TAGS: &str = "/api/v1/devices/Site 001/PLC/tags";
const GENERATE: &str = "/api/v1/devices/Site 001/PLC/tags:generate";

fn setup() -> (Dir, Api) {
    let tag = |name: &str, address: &str, dtype: &str| json!({"name": name, "address": address, "dtype": dtype});
    let project = json!({"version": 2, "channels": [{"name": "Site 001", "devices": [
        {"id": "Site 001/PLC", "channel": "Site 001", "name": "PLC", "driver": "modbus_tcp", "host": "192.0.2.1",
         "port": 502, "tags": [tag("Count", "Count", "int32"), tag("R1", "1", "int16")]}]}]});
    let d = Dir::with_project(&project, "instance: t\n");
    let a = Api::of(Arc::new(Engine::default()), &d);
    (d, a)
}

#[tokio::test]
async fn a_pattern_is_tried_first_and_then_written_with_the_revision_of_the_trial() {
    let (d, a) = setup();
    let mut body = json!({"template": {"name": "Reg{n}", "address": [{"range": {"from": 1, "to": 4}}], "dtype": "int16",
                                       "group": "G"}});
    let post = |body: &Value| a.post(GENERATE).json(body.clone());
    let trial = post(&body).by(ADMIN).await.expect(200);
    assert_eq!((&trial["dry_run"], &trial["on_duplicate"]), (&json!(true), &json!("fail")));
    assert_eq!((&trial["summary"]["generated"], &trial["summary"]["new"]), (&json!(4), &json!(4)));
    assert_eq!((&trial["tags"][0]["name"], &trial["tags"][0]["status"]), (&json!("G.Reg1"), &json!("new")));
    assert_eq!(a.read(TAGS).await["total"], 2, "nothing is written");

    post(&body).by(VIEWER).await.expect(403);
    body["dry_run"] = json!(false);
    post(&body).by(ADMIN).await.expect(428);
    post(&body).by(ADMIN).at("old").await.expect(412);
    let made = post(&body).by(ADMIN).at(&revision(&trial)).await.expect(200);
    assert_eq!(made["data"]["added"].as_array().unwrap().len(), 4);
    assert_eq!(a.read(TAGS).await["total"], 6);
    assert_eq!(d.actions(), ["tag.generate"]);
}

#[tokio::test]
async fn what_a_browse_found_is_added_but_for_the_tags_that_are_there() {
    let (_d, a) = setup();
    let found = |on_duplicate: &str| {
        json!({"on_duplicate": on_duplicate, "dry_run": false, "tags": [
            {"name": "Count", "address": "Count", "dtype": "int32"}, {"name": "Depth", "address": "Depth", "dtype": "float32"}]})
    };
    let rev = a.revision().await;
    a.post(GENERATE).by(ADMIN).at(&rev).json(found("fail")).await.expect(409);
    let made = a.post(GENERATE).by(ADMIN).at(&rev).json(found("skip")).await.expect(200);
    assert_eq!((&made["data"]["added"], &made["data"]["skipped"]), (&json!(["Depth"]), &json!(["Count"])));
}

#[tokio::test]
async fn a_body_that_says_no_tags_is_refused() {
    let (_d, a) = setup();
    for body in [
        json!({}),
        json!([]),
        json!({"template": {}, "tags": []}),
        json!({"tags": []}),
        json!({"template": {"name": "X"}}),
        json!({"on_duplicate": "maybe", "tags": [{"name": "a", "address": "1", "dtype": "int16"}]}),
    ] {
        let refused = a.post(GENERATE).by(ADMIN).json(body.clone()).await.expect(422);
        assert_eq!(refused["detail"][0]["loc"][0], "body", "{body}: {refused}");
        assert_eq!(refused["message"], refused["detail"][0]["msg"], "{body}");
    }
    let template =
        json!({"template": {"name": "R{n}", "address": [{"range": {"from": 1, "to": 2}}], "dtype": "int16"}});
    a.post("/api/v1/devices/Site 001/NOPE/tags:generate").by(ADMIN).json(template).await.expect(404);
}
