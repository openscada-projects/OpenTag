//! `/api/v1/{modbus,iec104,dnp3}-server/status` and `/api/v1/north-servers` over HTTP (D-610): any authenticated role reads,
//! nothing writes, an engine without the server answers 404. The engine is faked here; the servers themselves and the numbers
//! they report are tested in `engine/north/*/tests` and `engine/crates/opentag-engine/tests`.

use std::sync::Arc;

use opentag_api::EngineView;
use serde_json::{json, Value};

use crate::client::{detail, people, Api, ADMIN, OPERATOR, VIEWER};

/// A Modbus server that runs, an IEC 104 server that failed to start, and no DNP3 server.
struct Servers;

impl EngineView for Servers {
    fn north_server_status(&self, name: &str) -> Option<Value> {
        match name {
            "modbus" => {
                Some(json!({"name": "modbus", "enabled": true, "running": true, "port": 1502, "last_error": null,
                "points": {"mapped": 3, "unresolved": 0, "unresolved_list": []},
                "connections": {"current": 1, "max": 16, "listed": [{"peer": "192.0.2.7:50000", "requests": 12}]},
                "requests": {"answered": 11, "refused": 1, "refused_commands": 1}}))
            }
            "iec104" => Some(json!({"name": "iec104", "enabled": true, "running": false, "port": 2404,
                "last_error": "cannot listen on 0.0.0.0:2404: Address already in use (os error 98)"})),
            _ => None,
        }
    }

    fn north_servers(&self) -> Value {
        json!({"items": [
            {"name": "opcua", "enabled": false, "running": false, "port": 4840, "connections": 0},
            {"name": "modbus", "enabled": true, "running": true, "port": 1502, "connections": 1, "points": 3},
            {"name": "iec104", "enabled": true, "running": false, "port": 2404, "connections": 0},
            {"name": "dnp3", "enabled": false, "running": false, "port": 20000, "connections": 0}]})
    }
}

fn api() -> Api {
    Api::bare(Arc::new(Servers), people())
}

#[tokio::test]
async fn every_role_reads_the_status_of_a_server() {
    let a = api();
    for who in [VIEWER, OPERATOR, ADMIN] {
        let status = a.get("/api/v1/modbus-server/status").by(who).await.expect(200);
        assert_eq!(status["running"], true);
        assert_eq!(status["connections"]["listed"][0]["peer"], "192.0.2.7:50000");
        assert_eq!(status["requests"]["refused_commands"], 1);
    }
    // a server that failed to start says why
    let status = a.read("/api/v1/iec104-server/status").await;
    assert_eq!(status["running"], false);
    assert!(status["last_error"].as_str().unwrap().contains("Address already in use"), "{status}");
}

#[tokio::test]
async fn a_server_the_engine_does_not_have_is_a_404_that_names_it() {
    let refused = api().get("/api/v1/dnp3-server/status").by(VIEWER).await.expect(404);
    assert!(detail(&refused).contains("dnp3"), "{refused}");
}

#[tokio::test]
async fn the_list_has_the_four_servers_in_order() {
    let list = api().read("/api/v1/north-servers").await;
    let names: Vec<&str> = list["items"].as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["opcua", "modbus", "iec104", "dnp3"]);
    assert_eq!(list["items"][1]["connections"], 1);
    assert_eq!(list["items"][0]["port"], 4840);
}

#[tokio::test]
async fn somebody_has_to_be_signed_in_and_nothing_can_be_written() {
    let a = api();
    for path in [
        "/api/v1/modbus-server/status",
        "/api/v1/iec104-server/status",
        "/api/v1/dnp3-server/status",
        "/api/v1/north-servers",
    ] {
        a.get(path).await.expect(401);
        a.get(path).in_session("gone").await.expect(401);
        // the settings of these servers are in node.yaml: a write finds no route, and a non-admin is refused first
        for method in ["PUT", "POST", "PATCH", "DELETE"] {
            a.ask(method, path).by(VIEWER).await.expect(403);
            a.ask(method, path).by(OPERATOR).await.expect(403);
            a.ask(method, path).by(ADMIN).await.expect(405);
        }
    }
}
