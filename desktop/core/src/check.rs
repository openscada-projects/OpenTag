//! Is there an engine at this address, how is it, and does it let the person in? The answer is a few words for the launcher, and the
//! session for the window.

use serde::Serialize;
use serde_json::Value;

use crate::client::Client;
pub use crate::sessions::Entry;
use crate::sessions::{Access, Sessions};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    /// It was not asked yet.
    Unknown,
    Fine,
    /// It answers, and something is for the person to look at.
    Attention,
    Down,
}

/// What came out, in words for the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    pub health: Health,
    pub text: String,
}

/// Asks the engines. There is one, since it keeps their sessions and its connections to them.
#[derive(Default)]
pub struct Checker {
    client: Client,
    sessions: Sessions,
}

impl Checker {
    /// Ask an engine how it is, and get into it. The second value is the session that is valid there now, if there is one. That is
    /// four questions at most.
    pub fn check(&self, entry: &Entry) -> (Check, Option<String>) {
        let how_it_is = match self.how_it_is(&entry.address) {
            Ok(health) => health,
            // whatever this is, it gets no password
            Err(text) => return (Check { health: Health::Down, text }, None),
        };
        let access = self.sessions.enter(&self.client, entry);
        let (is_well, who) = words(&access);
        let check = Check {
            health: if is_well && how_it_is.0 { Health::Fine } else { Health::Attention },
            text: format!("{} · {who}", how_it_is.1),
        };
        let session = if let Access::SignedIn { session, .. } = access { Some(session) } else { None };
        (check, session)
    }

    /// See [`Sessions::try_again`].
    pub fn try_again(&self, id: &str) {
        self.sessions.try_again(id);
    }

    /// See [`Sessions::sign_out`].
    pub fn sign_out(&self) {
        self.sessions.sign_out(&self.client);
    }

    /// Whether the engine and all its devices are well, and that in words.
    fn how_it_is(&self, address: &str) -> Result<(bool, String), String> {
        let answer =
            self.client.ask(&format!("{address}/health"), None, None).map_err(|e| format!("No answer: {e}"))?;
        let (status, health) = (answer.status, answer.body);
        if status != 200 || !health["devices"].is_object() {
            return Err(format!("This is no opentag engine (/health: HTTP {status})."));
        }
        let count = |state: &str| health["devices"][state].as_u64().unwrap_or(0);
        let (ok, offline, demoted) = (count("ok"), count("offline"), count("demoted"));
        let mut parts = vec![format!("{} {}", text(&health["instance"]), text(&health["version"]))];
        parts.push(match ok + offline + demoted {
            0 => "no devices".into(),
            1 if ok == 1 => "1 device answers".into(),
            all if ok == all => format!("all {all} devices answer"),
            all => format!("{ok} of {all} devices answer"),
        });
        if health["status"] == "degraded" {
            parts.push("degraded".into());
        }
        Ok((offline + demoted == 0 && health["status"] == "ok", parts.join(" · ")))
    }
}

/// Whether the person can work with this engine as it is, and that in words.
fn words(access: &Access) -> (bool, String) {
    match access {
        Access::SignedIn { name, role, has_to_choose: false, .. } => (true, format!("signed in as {name} ({role})")),
        Access::SignedIn { name, role, .. } => {
            (false, format!("signed in as {name} ({role}), who has to choose a password"))
        }
        Access::ByHand => (true, "it asks for the password when it is opened".into()),
        Access::Refused => (false, "it does not take this user name and password: change them here".into()),
        Access::Wait { seconds } => (false, format!("too many wrong passwords: signing in again after {seconds} s")),
        Access::NoAccounts { is_open, first_login } => {
            let first = match first_login.as_str() {
                "here" => ": open it to make the first one",
                "elsewhere" => ": the first one is made on that computer",
                _ => "",
            };
            (*is_open, format!("it has no accounts yet{first}"))
        }
        Access::Unreadable(why) => (false, format!("nobody can sign in: {why}")),
        Access::Older { is_open: false } => {
            (false, "it is older than this app and asks for its API token when it is opened".into())
        }
        Access::Older { is_open: true } => (true, "it is older than this app and has no API token: read-only".into()),
        Access::Failed(why) => (false, why.clone()),
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("?")
}
