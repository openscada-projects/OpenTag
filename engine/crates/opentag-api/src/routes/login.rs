//! Signing in and out (RFC 0005 section 2): `/api/v1/login`, `/logout`, and the password somebody gives themselves,
//! `/api/v1/account/password`.

use axum::body::Bytes;
use axum::extract::State;
use axum::routing::{post, put};
use axum::{Extension, Router};
use opentag_core::accounts::{Account, Refused};
use serde_json::{json, Value};

use crate::answer::{self, Answer};
use crate::auth::{Client, Who};
use crate::fields::{required, Fields};
use crate::state::App;

pub(crate) const PATH: &str = "/api/v1/login";

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/v1/login", post(login))
        .route("/api/v1/logout", post(logout))
        .route("/api/v1/account/password", put(own_password))
}

/// What a login answers. The secret of the session is shown here and never again.
pub(super) fn signed_in(session: &str, account: &Account) -> Value {
    json!({"session": session, "name": account.name, "role": account.role.as_str(),
           "change_password": account.change_password})
}

/// `{name, password}`. The answer is the same for a wrong password, a name nobody has and an account that is disabled.
async fn login(State(app): State<App>, Extension(client): Extension<Client>, body: Bytes) -> Answer {
    let mut fields = Fields::of(&body)?;
    let (name, password) = (fields.text("name")?, fields.text("password")?);
    fields.end()?;
    let (name, password) = (required("name", name)?, required("password", password)?);
    let (session, account) = app.auth.sign_in(name, password, &client, &app.audit).await?;
    answer::json(signed_in(&session, &account))
}

/// Ends the session that asks. With HTTP Basic there is none, and nothing to do.
async fn logout(State(app): State<App>, Extension(who): Extension<Who>) -> Answer {
    if matches!(who, Who::Desktop) {
        return Err(Refused::OwnAccount.into());
    }
    app.auth.sign_out(&who);
    answer::json(json!({"ok": true}))
}

/// `{current, new}`. The other sessions of the account end.
async fn own_password(
    State(app): State<App>,
    Extension(who): Extension<Who>,
    Extension(client): Extension<Client>,
    body: Bytes,
) -> Answer {
    let mut fields = Fields::of(&body)?;
    let (current, new) = (fields.text("current")?, fields.text("new")?);
    fields.end()?;
    let (current, new) = (required("current", current)?, required("new", new)?);
    app.auth.change_own_password(who, current, new, &client, &app.audit).await?;
    answer::json(json!({"ok": true}))
}
