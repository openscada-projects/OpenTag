//! docs/spec/derived-tags.md over HTTP: the derived tags of the project, and the reset of a total.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::client::{detail, empty_project, Api, Dir, ADMIN, VIEWER};
use crate::engine::Engine;

const DERIVED: &str = "/api/v1/derived";

fn project() -> Value {
    json!({"version": 2, "revision": 1, "name": "p", "channels": [{"name": "Plant A", "devices": [
        {"id": "Plant A/PLC1", "channel": "Plant A", "name": "PLC1", "driver": "simulator", "host": "192.0.2.1",
         "port": 502, "tags": [{"name": "FLOW_1", "address": "1", "dtype": "int16"}]}]}]})
}

/// Twice the value of `input`.
fn twice(id: &str, input: &str) -> Value {
    json!({"id": id, "path": format!("Derived/Calc/{id}"), "dtype": "float64", "inputs": {"a": input},
           "expression": "a * 2"})
}

#[tokio::test]
async fn they_are_read_and_edited_with_the_rules_of_every_edit() {
    let d = Dir::with_project(&project(), "instance: t\n");
    let a = Api::of(Arc::new(Engine::default()), &d);
    let list = a.read(DERIVED).await;
    assert_eq!((&list["derived"], &list["supported"]), (&json!([]), &json!(true)));

    let (new, rev) = (twice("twice", "Plant A/PLC1/FLOW_1"), a.revision().await);
    let post = |body: &Value| a.post(DERIVED).json(body.clone());
    post(&new).by(VIEWER).at(&rev).await.expect(403);
    post(&new).by(ADMIN).await.expect(428);
    post(&new).by(ADMIN).at("0000").await.expect(412);
    let refused = post(&twice("bad", "Plant A/PLC1/NOPE")).by(ADMIN).at(&rev).await.expect(422);
    assert_eq!(refused["detail"][0]["loc"], json!(["derived", "bad", "inputs", "a"]), "{refused}");
    let made = post(&new).by(ADMIN).at(&rev).await;
    assert_eq!(made.header("Location"), "/api/v1/derived/twice");
    assert_eq!(made.expect(201)["action"], "derived.create");
    a.edit("POST", DERIVED, new).await.expect(409);

    let one = "/api/v1/derived/twice";
    assert_eq!(a.read(one).await["path"], "Derived/Calc/twice");
    a.get("/api/v1/derived/nope").by(VIEWER).await.expect(404);
    let patch = json!({"expression": "a * 3", "unit": "x"});
    a.edit("PATCH", one, patch).await.expect(200);
    let stored = a.read(one).await;
    assert_eq!((&stored["expression"], &stored["unit"]), (&json!("a * 3"), &json!("x")));
    assert_eq!(d.project()["channels"], project()["channels"], "the rest of the project is as it was");
    a.edit("DELETE", one, None).await.expect(200);
    assert_eq!(d.actions(), ["derived.create", "derived.update", "derived.delete"]);
}

/// An expression that does not compile is refused with its place, whichever edit brings it.
#[tokio::test]
async fn one_that_does_not_compile_is_not_stored() {
    let d = Dir::with_project(&project(), "instance: t\n");
    let a = Api::of(Arc::new(Engine::default()), &d);
    let good = twice("twice", "Plant A/PLC1/FLOW_1");
    let mut bad = good.clone();
    bad["expression"] = json!("a *");
    let one = "/api/v1/derived/twice";
    a.edit("POST", DERIVED, good.clone()).await.expect(201);
    let rev = a.revision().await;
    let mut without_id = bad.clone();
    without_id.as_object_mut().unwrap().shift_remove("id");
    for ask in [
        a.post(DERIVED).json(bad.clone()),
        a.put(one).json(bad),
        a.put(one).json(without_id),
        a.patch(one).json(json!({"expression": "a *"})),
    ] {
        let refused = ask.by(ADMIN).at(&rev).await.expect(422);
        assert_eq!(refused["detail"][0]["loc"], json!(["derived", "twice", "expression"]), "{refused}");
    }
    assert_eq!((a.revision().await, a.read(one).await), (rev, with_defaults(&a, good).await));
}

/// `entry` as the API answers it.
async fn with_defaults(a: &Api, entry: Value) -> Value {
    let list = a.read(DERIVED).await;
    let stored = list["derived"].as_array().unwrap().iter().find(|stored| stored["id"] == entry["id"]).unwrap().clone();
    for (field, value) in entry.as_object().unwrap() {
        assert_eq!(&stored[field], value, "{field}");
    }
    stored
}

/// D-601: an action of an admin. It does not change the project, so it needs no `If-Match`.
#[tokio::test]
async fn the_total_of_a_totalizer_is_reset_and_that_is_recorded_first() {
    let d = Dir::with_project(&empty_project(), "instance: t\n");
    let a = Api::of(Arc::new(Engine::default()), &d);
    let reset = |id: &str| a.post(&format!("/api/v1/derived/{id}/reset-total"));
    reset("total").by(VIEWER).await.expect(403);
    assert_eq!(d.audited().len(), 0);
    // nothing, a document without a value and spaces are 0
    for body in ["", "{}", "  \n"] {
        let done = reset("total").by(ADMIN).body(body).await.expect(200);
        assert_eq!((&done["id"], &done["value"], &done["previous"]), (&json!("total"), &json!(0.0), &json!(12.5)));
    }
    let done = reset("total").by(ADMIN).json(json!({"value": 250.5})).await.expect(200);
    assert_eq!((&done["value"], &done["saved"]), (&json!(250.5), &json!(true)));
    assert_eq!(reset("total").by(ADMIN).json(json!({"value": -3})).await.expect(200)["value"], -3.0);
    let log = d.audited();
    assert_eq!(log.len(), 5);
    let last = &log[4];
    assert_eq!(
        (&last["action"], &last["target"], &last["who"]),
        (&json!("derived.reset_total"), &json!("total"), &json!("boss"))
    );
    assert!(last.to_string().contains("12.5"), "with what the total was: {last}");

    for body in [
        r#"{"value": "5"}"#,
        r#"{"value": null}"#,
        r#"{"value": true}"#,
        r#"{"value": 1e999}"#,
        r#"{"total": 5}"#,
        r#"[1]"#,
        r#"{"value": "#,
    ] {
        let refused = reset("total").by(ADMIN).body(body).await.expect(422);
        assert_eq!(refused["detail"][0]["loc"][0], "body", "{body}: {refused}");
    }
    reset("nope").by(ADMIN).await.expect(404);
    let refused = reset("calc").by(ADMIN).await.expect(409);
    assert!(detail(&refused).contains("not a totalizer"), "{refused}");
    let failed = reset("stuck").by(ADMIN).await.expect(500);
    assert!(detail(&failed).contains("could not be written"), "{failed}");
    assert_eq!(d.audited().len(), 5, "nothing of a refusal is recorded");

    // the record comes first: when it cannot be written, nothing is done
    std::fs::remove_file(d.join("audit.jsonl")).unwrap();
    std::fs::create_dir(d.join("audit.jsonl")).unwrap();
    let refused = reset("total").by(ADMIN).await.expect(503);
    assert!(detail(&refused).contains("nothing was done"), "{refused}");
}
