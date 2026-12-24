//! How the app gets into the saved engines (RFC 0005 section 9): one session for each of them, in memory only, for the check of the
//! launcher and for all windows.
//!
//! - **It signs in again only when the engine says that the session has ended.** A sign-in at each check would be a line in the
//!   engine's audit log every ten seconds.
//! - **A password that was refused is not tried again until the entry changes,** and an engine that asks to wait is left alone
//!   that long. Otherwise this computer would always be one with too many wrong tries, and the person at it could not sign in by
//!   hand either.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use opentag_shared::sync::lock;
use serde_json::{json, Value};

use crate::client::Client;

/// How many seconds to wait after too many wrong tries when the engine does not say it, and at most: it forgets them after that.
const WAIT: u64 = 60;
const WAIT_AT_MOST: u64 = 15 * 60;

/// A saved engine, and who signs in there.
#[derive(Clone)]
pub struct Entry {
    pub id: String,
    /// `http(s)://host[:port]`
    pub address: String,
    pub user: String,
    /// None: the person types it in the window. An error says why the keychain did not give it.
    pub password: Result<Option<String>, String>,
}

/// What came of it.
pub enum Access {
    SignedIn {
        session: String,
        name: String,
        role: String,
        /// Somebody else chose the password: the web UI asks for another one first.
        has_to_choose: bool,
    },
    /// There is no password to sign in with.
    ByHand,
    /// The engine did not take this user name with this password, now or before.
    Refused,
    /// There were too many wrong tries from here.
    Wait { seconds: u64 },
    /// There is no account. `is_open`: whoever is on that computer may read.
    NoAccounts { is_open: bool, first_login: String },
    /// The engine cannot read its accounts; why.
    Unreadable(String),
    /// An engine from before the accounts: it takes API tokens. `is_open`: it has none, and whoever is on that computer may read.
    Older { is_open: bool },
    /// Something is in the way.
    Failed(String),
}

#[derive(Default)]
pub struct Sessions {
    /// By the id of the entry. Each is locked while its engine is asked, so that a check and a window do not both sign in.
    engines: Mutex<HashMap<String, Arc<Mutex<Held>>>>,
}

/// What is known about an engine. It counts for this address, user and password.
#[derive(Default)]
struct Held {
    address: String,
    user: String,
    password: String,
    state: State,
}

#[derive(Default)]
enum State {
    #[default]
    Out,
    In(String),
    Refused,
    WaitUntil(Instant),
}

impl Sessions {
    /// Get into the engine of `entry`, with the session there is or by signing in. It sends nothing but questions to an engine that
    /// has no accounts, or none it can read. Four questions at most.
    pub fn enter(&self, client: &Client, entry: &Entry) -> Access {
        self.try_enter(client, entry).unwrap_or_else(Access::Failed)
    }

    fn try_enter(&self, client: &Client, entry: &Entry) -> Result<Access, String> {
        let info = client.ask(&format!("{}/api/v1/auth-info", entry.address), None, None)?;
        if info.status != 200 {
            return Err(format!("/api/v1/auth-info: {}", info.refusal()));
        }
        let is_open = info.body["open"] == true;
        match info.body["accounts"].as_bool() {
            None => return Ok(Access::Older { is_open }),
            Some(false) => return Ok(Access::NoAccounts { is_open, first_login: text(&info.body["first_login"]) }),
            Some(true) => {}
        }
        if let Some(why) = info.body["problem"].as_str() {
            return Ok(Access::Unreadable(why.to_owned()));
        }
        let Some(password) = entry.password.clone()? else { return Ok(Access::ByHand) };

        let engine = lock(&self.engines).entry(entry.id.clone()).or_default().clone();
        let mut held = lock(&engine);
        if held.address != entry.address || held.user != entry.user || held.password != password {
            let (address, user) = (entry.address.clone(), entry.user.clone());
            *held = Held { address, user, password, state: State::Out };
        }
        held.enter(client)
    }

    /// The person gave the password of this entry again: try it, even if it is the one that was refused.
    pub fn try_again(&self, id: &str) {
        lock(&self.engines).remove(id);
    }

    /// End every session, as far as the engines answer. It waits for them.
    pub fn sign_out(&self, client: &Client) {
        let engines: Vec<_> = lock(&self.engines).drain().map(|(_, engine)| engine).collect();
        thread::scope(|all| {
            for engine in engines {
                all.spawn(move || {
                    let held = lock(&engine);
                    if let State::In(session) = &held.state {
                        // an engine that does not answer forgets it after 12 hours
                        let _ = client.ask(&format!("{}/api/v1/logout", held.address), Some(session), Some(&json!({})));
                    }
                });
            }
        });
    }
}

impl Held {
    fn enter(&mut self, client: &Client) -> Result<Access, String> {
        match &self.state {
            State::Out => {}
            State::In(session) => {
                let me = client.ask(&format!("{}/api/v1/whoami", self.address), Some(session), None)?;
                match me.status {
                    200 => return Ok(signed_in(session, &me.body)),
                    401 if me.body["reason"] == "session_ended" => self.state = State::Out,
                    _ => return Err(format!("/api/v1/whoami: {}", me.refusal())),
                }
            }
            State::Refused => return Ok(Access::Refused),
            State::WaitUntil(then) => {
                let left = then.saturating_duration_since(Instant::now());
                if !left.is_zero() {
                    return Ok(Access::Wait { seconds: left.as_millis().div_ceil(1000) as u64 });
                }
            }
        }
        let login = json!({"name": self.user, "password": self.password});
        let answer = client.ask(&format!("{}/api/v1/login", self.address), None, Some(&login))?;
        match (answer.status, answer.body["session"].as_str()) {
            (200, Some(session)) => {
                self.state = State::In(session.to_owned());
                Ok(signed_in(session, &answer.body))
            }
            (401, _) => {
                self.state = State::Refused;
                Ok(Access::Refused)
            }
            (429, _) => {
                let seconds = answer.wait.unwrap_or(WAIT).min(WAIT_AT_MOST);
                self.state = State::WaitUntil(Instant::now() + Duration::from_secs(seconds));
                Ok(Access::Wait { seconds })
            }
            _ => Err(format!("/api/v1/login: {}", answer.refusal())),
        }
    }
}

/// `me` is the answer of `/api/v1/login` or `/api/v1/whoami`: both say who it is in the same words.
fn signed_in(session: &str, me: &Value) -> Access {
    Access::SignedIn {
        session: session.to_owned(),
        name: text(&me["name"]),
        role: text(&me["role"]),
        has_to_choose: me["change_password"] == true,
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or("?").to_owned()
}
