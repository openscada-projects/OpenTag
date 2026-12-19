//! `/api/v1/opcua-server` (IF-07, IF-08): the OPC UA server's settings and live status, its limits (changed by an
//! admin with `If-Match`; the security settings are read only, a node setting), and the certificate trust list: the
//! server's own certificate, the trusted client certificates and the rejected ones, with trust, reject and delete
//! (the page KEPServerEX calls Trusted Clients). Every certificate decision is audited.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use serde_json::json;

use opencap_core::config::audit::{Actor, AuditLog, Change};

use crate::config_api::{detail, json_body, reader, run_write, with_rev, write_failure, PreviewView, Reader, Writes};
use crate::{Caller, CertAction, CertFailure, Principal};

async fn settings(State(r): State<Reader>, Extension(view): Extension<PreviewView>) -> Response {
    crate::off_runtime(move || {
        let rd = match reader(&r) {
            Ok(rd) => rd,
            Err(e) => return e,
        };
        match opencap_core::config::opcua_edit::read_settings(rd.dir()) {
            Ok(mut body) => {
                body["status"] = view.0.opcua_server();
                with_rev(body)
            }
            Err(f) => write_failure(f),
        }
    })
    .await
}

async fn status(Extension(view): Extension<PreviewView>) -> Response {
    Json(view.0.opcua_server()).into_response()
}

async fn put_limits(
    Extension(w): Extension<Writes>,
    Extension(audit): Extension<Arc<AuditLog>>,
    principal: Option<Extension<Principal>>,
    caller: Option<Extension<Caller>>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Response {
    let body = match json_body(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    run_write(&w, audit, principal, caller, &headers, StatusCode::OK, move |w, a, who, im| {
        w.put_opcua_limits(a, who, &body, im)
    })
    .await
}

async fn certificates(Extension(view): Extension<PreviewView>) -> Response {
    match view.0.opcua_certificates() {
        Ok(body) => Json(body).into_response(),
        Err(why) => detail(StatusCode::CONFLICT, why),
    }
}

fn actor_of(principal: Option<Extension<Principal>>, caller: Option<Extension<Caller>>) -> Actor {
    let (who, role) =
        principal.map_or(("unknown".to_string(), "viewer"), |Extension(p)| (p.name, crate::role_name(p.role)));
    let via = caller.map_or("api", |Extension(c)| c.via);
    Actor { who, role: role.into(), via: via.into() }
}

async fn act(
    view: Arc<dyn crate::EngineView>,
    audit: Arc<AuditLog>,
    actor: Actor,
    thumbprint: String,
    action: CertAction,
) -> Response {
    let name = match action {
        CertAction::Trust => "opcua_server.certificate.trust",
        CertAction::Reject => "opcua_server.certificate.reject",
        CertAction::Delete => "opcua_server.certificate.delete",
    };
    let tp = thumbprint.clone();
    let result = tokio::task::spawn_blocking(move || view.opcua_certificate_action(&tp, action)).await;
    let result = match result {
        Ok(r) => r,
        Err(e) => return detail(StatusCode::INTERNAL_SERVER_ERROR, format!("the change failed: {e}")),
    };
    match result {
        Ok(body) => {
            let entry = Change {
                action: name.into(),
                target: thumbprint,
                detail: Some(json!({"subject": body["subject"]})),
                ..Default::default()
            };
            if let Err(e) = audit.record(&actor, &entry) {
                // the decision is made and cannot be undone silently: say that it was not logged
                return (
                    StatusCode::OK,
                    Json(json!({"ok": true, "certificate": body, "warning": format!("not written to the audit log: {e}")})),
                )
                    .into_response();
            }
            Json(json!({"ok": true, "certificate": body})).into_response()
        }
        Err(CertFailure::NotFound) => {
            detail(StatusCode::NOT_FOUND, "no certificate with this thumbprint in the list this action needs")
        }
        Err(CertFailure::BadThumbprint) => {
            detail(StatusCode::UNPROCESSABLE_ENTITY, "a thumbprint is 40 hexadecimal digits")
        }
        Err(CertFailure::Conflict(why)) => detail(StatusCode::CONFLICT, why),
        Err(CertFailure::Failed(why)) => detail(StatusCode::INTERNAL_SERVER_ERROR, why),
    }
}

async fn trust(
    Extension(view): Extension<PreviewView>,
    Extension(audit): Extension<Arc<AuditLog>>,
    principal: Option<Extension<Principal>>,
    caller: Option<Extension<Caller>>,
    Path(thumbprint): Path<String>,
) -> Response {
    act(view.0, audit, actor_of(principal, caller), thumbprint, CertAction::Trust).await
}

async fn reject(
    Extension(view): Extension<PreviewView>,
    Extension(audit): Extension<Arc<AuditLog>>,
    principal: Option<Extension<Principal>>,
    caller: Option<Extension<Caller>>,
    Path(thumbprint): Path<String>,
) -> Response {
    act(view.0, audit, actor_of(principal, caller), thumbprint, CertAction::Reject).await
}

async fn remove(
    Extension(view): Extension<PreviewView>,
    Extension(audit): Extension<Arc<AuditLog>>,
    principal: Option<Extension<Principal>>,
    caller: Option<Extension<Caller>>,
    Path(thumbprint): Path<String>,
) -> Response {
    act(view.0, audit, actor_of(principal, caller), thumbprint, CertAction::Delete).await
}

pub fn routes(reader: Reader) -> Router {
    Router::new()
        .route("/api/v1/opcua-server", get(settings))
        .route("/api/v1/opcua-server/status", get(status))
        .route("/api/v1/opcua-server/limits", put(put_limits))
        .route("/api/v1/opcua-server/certificates", get(certificates))
        .route("/api/v1/opcua-server/certificates/{thumbprint}", delete(remove))
        .route("/api/v1/opcua-server/certificates/{thumbprint}/trust", post(trust))
        .route("/api/v1/opcua-server/certificates/{thumbprint}/reject", post(reject))
        .with_state(reader)
}
