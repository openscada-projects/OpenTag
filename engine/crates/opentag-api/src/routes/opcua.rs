//! `/api/v1/opcua-server` (IF-07, IF-08): the OPC UA server of the node. Its settings, of which an admin can change the
//! limits (its security is for the node to say, in `node.yaml`); how it does; and the certificates it trusts, which
//! KEPServerEX calls Trusted Clients.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::Router;
use serde_json::json;

use opentag_core::config::opcua_edit::read_settings;

use crate::answer::{self, Answer, Problem};
use crate::extract::{Act, Edit, JsonBody};
use crate::state::App;
use crate::view::{CertAction, CertFailure};
use crate::work::{blocking, off_runtime};

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/v1/opcua-server", get(settings))
        .route("/api/v1/opcua-server/status", get(status))
        .route("/api/v1/opcua-server/limits", put(limits))
        .route("/api/v1/opcua-server/certificates", get(certificates))
        .route("/api/v1/opcua-server/certificates/{thumbprint}", delete(remove))
        .route("/api/v1/opcua-server/certificates/{thumbprint}/trust", post(trust))
        .route("/api/v1/opcua-server/certificates/{thumbprint}/reject", post(reject))
}

async fn settings(State(app): State<App>) -> Answer {
    off_runtime(move || {
        let mut body = read_settings(app.reader()?.dir())?;
        body["status"] = app.view.opcua_server();
        answer::revised(body)
    })
    .await
}

async fn status(State(app): State<App>) -> Answer {
    answer::json(app.view.opcua_server())
}

async fn limits(edit: Edit, JsonBody(body): JsonBody) -> Answer {
    edit.make(move |writer, audit, actor, if_match| writer.put_opcua_limits(audit, actor, &body, if_match)).await
}

// ----------------------------------------------------------------------------------------------- certificates

/// The server's own certificate, the ones it trusts and the ones it has rejected.
async fn certificates(State(app): State<App>) -> Answer {
    let found = blocking("the read of the certificates", move || app.view.opcua_certificates()).await?;
    answer::json(found.map_err(|why| Problem::new(StatusCode::CONFLICT, why))?)
}

impl From<CertFailure> for Problem {
    fn from(failure: CertFailure) -> Self {
        match failure {
            CertFailure::NotFound => {
                Self::new(StatusCode::NOT_FOUND, "no certificate with this thumbprint in the list this action needs")
            }
            CertFailure::BadThumbprint => {
                Self::new(StatusCode::UNPROCESSABLE_ENTITY, "a thumbprint is 40 hexadecimal digits")
            }
            CertFailure::Conflict(why) => Self::new(StatusCode::CONFLICT, why),
            CertFailure::Failed(why) => Self::new(StatusCode::INTERNAL_SERVER_ERROR, why),
        }
    }
}

/// Move a certificate from one list to another, or delete it, and record that. The record comes after: it has the
/// subject, which is only known then. The move is not taken back when it cannot be written; the answer says so.
async fn decide(act: Act, thumbprint: String, action: CertAction) -> Answer {
    let name = match action {
        CertAction::Trust => "opcua_server.certificate.trust",
        CertAction::Reject => "opcua_server.certificate.reject",
        CertAction::Delete => "opcua_server.certificate.delete",
    };
    let done = blocking("the change", move || {
        let certificate = act.engine().opcua_certificate_action(&thumbprint, action)?;
        let recorded = act.record(name, &thumbprint, json!({"subject": certificate["subject"]}));
        let mut body = json!({"ok": true, "certificate": certificate});
        if let Err(why) = recorded {
            body["warning"] = json!(format!("not written to the audit log: {why}"));
        }
        Ok::<_, CertFailure>(body)
    });
    answer::json(done.await??)
}

async fn trust(Path(thumbprint): Path<String>, act: Act) -> Answer {
    decide(act, thumbprint, CertAction::Trust).await
}

async fn reject(Path(thumbprint): Path<String>, act: Act) -> Answer {
    decide(act, thumbprint, CertAction::Reject).await
}

async fn remove(Path(thumbprint): Path<String>, act: Act) -> Answer {
    decide(act, thumbprint, CertAction::Delete).await
}
