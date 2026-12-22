//! Is there an engine at this address, how is it, and does it take the token? Two requests: `/health` and `/api/v1/whoami`.

use std::sync::OnceLock;
use std::time::Duration;

use opentag_shared::https;
use serde::Serialize;
use serde_json::Value;

/// For each of the two requests.
const LIMIT: Duration = Duration::from_secs(4);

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

/// The clients. They keep their connections between two checks of the same engine.
#[derive(Default)]
pub struct Checker {
    open: OnceLock<https::Agent>,
    secure: OnceLock<https::Agent>,
}

impl Checker {
    /// Ask the engine at `base_url`. It takes 8 s at most.
    pub fn check(&self, base_url: &str, token: Option<&str>) -> Check {
        let (health, text) = self.ask(base_url, token).unwrap_or_else(|why| (Health::Down, why));
        Check { health, text }
    }

    fn ask(&self, base_url: &str, token: Option<&str>) -> Result<(Health, String), String> {
        let (status, health) = self.get(&format!("{base_url}/health"), None).map_err(|e| format!("No answer: {e}"))?;
        let health = health.filter(|h| status == 200 && h["devices"].is_object());
        let health = health.ok_or_else(|| format!("This is no opentag engine (/health: HTTP {status})."))?;
        let (known, who) = match self.get(&format!("{base_url}/api/v1/whoami"), token) {
            Ok((200, Some(me))) if me["open"] == true => (true, "no token is set on the engine: read-only".into()),
            Ok((200, Some(me))) => (true, format!("signed in as {} ({})", text(&me["name"]), text(&me["role"]))),
            Ok((401, _)) if token.is_none() => (false, "it needs a token".into()),
            Ok((401, _)) => (false, "it does not take the token".into()),
            Ok((status, _)) => (false, format!("/api/v1/whoami: HTTP {status}")),
            Err(e) => (false, e),
        };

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
        parts.push(who);
        let fine = known && offline + demoted == 0 && health["status"] == "ok";
        Ok((if fine { Health::Fine } else { Health::Attention }, parts.join(" · ")))
    }

    /// The status and the JSON of an answer.
    fn get(&self, url: &str, token: Option<&str>) -> Result<(u16, Option<Value>), String> {
        let kept = if url.starts_with("https://") { &self.secure } else { &self.open };
        // without certificates every engine with https is one that cannot be trusted, which is what the person reads then
        let mut request = kept.get_or_init(|| https::agent(url, LIMIT, |_| ())).get(url);
        if let Some(token) = token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let mut answer = request.call().map_err(|e| e.to_string())?;
        let body = answer.body_mut().with_config().limit(1 << 20).read_to_vec().unwrap_or_default();
        Ok((answer.status().as_u16(), serde_json::from_slice(&body).ok()))
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("?")
}
