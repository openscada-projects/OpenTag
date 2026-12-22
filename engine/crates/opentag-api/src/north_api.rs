//! The read-only north servers (`docs/northbound/`): what the Modbus TCP server, the IEC 60870-5-104 server and the DNP3
//! outstation report about themselves, and one summary of the four servers the node can run (those and the OPC UA server).
//!
//! - `GET /api/v1/modbus-server/status`, `/api/v1/iec104-server/status`, `/api/v1/dnp3-server/status` (any token): the
//!   server listens or why it does not, the port, the points it serves and the map entries that did not resolve, the
//!   connections (peer, since, requests, and what the protocol adds: the STARTDT state of IEC 104, the master address and the
//!   event buffer of DNP3), the requests answered and refused, the commands refused on their own, the protocol's own
//!   counters, the last error and when. A server that is off answers with its settings and zeros (`enabled: false`).
//! - `GET /api/v1/north-servers` (any token): `name`, `enabled`, `running`, `port`, `connections` of the four servers.
//!
//! The settings of these servers stay in `node.yaml`: there is no write route here. The OPC UA server has its own page
//! (`/api/v1/opcua-server`).

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};

use crate::config_api::{detail, PreviewView};

/// Every server has a route of its own, so that the contract (`api/openapi.json`) documents it by its path.
pub fn routes() -> Router {
    Router::new()
        .route("/api/v1/north-servers", get(list))
        .route("/api/v1/modbus-server/status", get(|view| status(view, "modbus")))
        .route("/api/v1/iec104-server/status", get(|view| status(view, "iec104")))
        .route("/api/v1/dnp3-server/status", get(|view| status(view, "dnp3")))
}

async fn list(Extension(view): Extension<PreviewView>) -> Response {
    Json(view.0.north_servers()).into_response()
}

async fn status(Extension(view): Extension<PreviewView>, kind: &'static str) -> Response {
    match view.0.north_server_status(kind) {
        Some(body) => Json(body).into_response(),
        None => detail(StatusCode::NOT_FOUND, format!("this engine has no {kind} server")),
    }
}
