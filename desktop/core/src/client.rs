//! What the app asks an engine: small questions with a time limit, and answers in JSON.

use std::sync::OnceLock;
use std::time::Duration;

use opentag_shared::https::{self, Agent};
use serde_json::Value;

/// For each question.
const LIMIT: Duration = Duration::from_secs(4);
/// The header that says who asks (RFC 0005 section 2).
const SESSION: &str = "X-OpenTag-Session";

/// It keeps its connections between two questions to the same engine.
#[derive(Default)]
pub struct Client {
    open: OnceLock<Agent>,
    secure: OnceLock<Agent>,
}

pub struct Answer {
    pub status: u16,
    /// Null when it is no JSON.
    pub body: Value,
    /// How many seconds the engine wants to be left alone (`Retry-After`).
    pub wait: Option<u64>,
}

impl Answer {
    /// It is not what was asked for: what the engine says about that.
    pub fn refusal(&self) -> String {
        match self.body["detail"].as_str() {
            Some(detail) => format!("HTTP {}: {detail}", self.status),
            None => format!("HTTP {}", self.status),
        }
    }
}

impl Client {
    /// `GET`, or `POST` when there is something to send.
    pub fn ask(&self, url: &str, session: Option<&str>, send: Option<&Value>) -> Result<Answer, String> {
        let kept = if url.starts_with("https://") { &self.secure } else { &self.open };
        // without certificates every engine with https is one that cannot be trusted, which is what the person reads then
        let agent = kept.get_or_init(|| https::agent(url, LIMIT, |_| ()));
        let answer = match send {
            None => session.iter().fold(agent.get(url), |ask, session| ask.header(SESSION, *session)).call(),
            Some(body) => {
                let ask = agent.post(url).content_type("application/json");
                session.iter().fold(ask, |ask, session| ask.header(SESSION, *session)).send(body.to_string())
            }
        };
        let mut answer = answer.map_err(|e| e.to_string())?;
        let wait = answer.headers().get("Retry-After").and_then(|wait| wait.to_str().ok()?.parse().ok());
        let body = answer.body_mut().with_config().limit(1 << 20).read_to_vec().unwrap_or_default();
        Ok(Answer { status: answer.status().as_u16(), body: serde_json::from_slice(&body).unwrap_or_default(), wait })
    }
}
