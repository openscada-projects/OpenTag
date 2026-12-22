//! The servers a SCADA system reads the node with (`docs/northbound/`): what the Modbus TCP server, the IEC 60870-5-104
//! server and the DNP3 outstation say about themselves, and a summary of them and the OPC UA server
//! ([`opcua`](super::opcua)).
//!
//! A status has the settings, whether the server listens or why not, the points it serves and the entries of its map that
//! lead nowhere, the connections, the requests it answered and refused, and what the protocol adds: the STARTDT
//! state of IEC 104, the event buffer of DNP3. The settings are in `node.yaml`: no route changes them.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;

use crate::answer::{self, Answer, Problem};
use crate::state::App;

/// Each server has its own route, so the contract describes it at its path.
pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/v1/north-servers", get(list))
        .route("/api/v1/modbus-server/status", get(|app| status(app, "modbus")))
        .route("/api/v1/iec104-server/status", get(|app| status(app, "iec104")))
        .route("/api/v1/dnp3-server/status", get(|app| status(app, "dnp3")))
}

async fn list(State(app): State<App>) -> Answer {
    answer::json(app.view.north_servers())
}

async fn status(State(app): State<App>, kind: &'static str) -> Answer {
    let none = || Problem::new(StatusCode::NOT_FOUND, format!("this engine has no {kind} server"));
    answer::json(app.view.north_server_status(kind).ok_or_else(none)?)
}
