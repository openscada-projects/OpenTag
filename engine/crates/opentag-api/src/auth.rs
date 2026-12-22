//! The tokens of the API and what each may do.
//!
//! - `api.token_env` names the environment variable of the token `default`, an admin. `api.tokens` adds named tokens
//!   with a role. The secrets are in the environment, never in the configuration.
//! - A `viewer` reads. An `operator` reads and does what [`paths::is_for_operators`] says. An `admin` does everything.
//! - Without any token the API only reads, and it answers only requests to a loopback host name: a page of another site
//!   that reaches this port sends its own name (DNS rebinding).

use std::sync::{Arc, RwLock};

use axum::http::{header, HeaderMap, Method, StatusCode};

use opentag_core::config::{ApiToken, Role};
use opentag_core::sync::{rlock, wlock};

use crate::answer::{quoted, Problem};
use crate::paths;

/// The name of the token of `api.token_env`, and of the one the first login sets.
pub(crate) const DEFAULT_TOKEN: &str = "default";

/// Whom the log and the audit log name when there is no token.
const ANONYMOUS: &str = "anonymous";

/// Why the API changes nothing while it has no token.
pub(crate) const OPEN_READ_ONLY: &str = "no API token is configured, so the API is read-only: \
                                         set api.tokens (or api.token_env) in poller.yaml to make changes";

/// Who is asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Principal {
    pub name: String,
    pub role: Role,
}

/// A request the tokens do not allow: the answer, and whom the log names for it (`None` = unknown).
#[derive(Debug)]
pub(crate) struct Refused {
    pub problem: Problem,
    pub who: Option<String>,
}

impl Refused {
    fn new(status: StatusCode, text: impl Into<String>, who: Option<&str>) -> Self {
        Self { problem: Problem::new(status, text), who: who.map(str::to_string) }
    }
}

#[derive(Debug, Clone)]
struct Token {
    secret: Vec<u8>,
    name: String,
    role: Role,
}

impl Token {
    fn new(secret: &str, name: &str, role: Role) -> Self {
        Self { secret: secret.as_bytes().to_vec(), name: name.to_string(), role }
    }
}

/// The tokens of the API, read once at the start.
#[derive(Debug, Clone, Default)]
pub struct Auth {
    /// Shared between clones: the first login adds the admin token while the server runs.
    tokens: Arc<RwLock<Vec<Token>>>,
}

impl Auth {
    /// `default` is the secret of `api.token_env`, if it is set. A listed token whose variable is not set, two tokens
    /// with one secret and two with one name are errors.
    pub fn new(
        default: Option<String>,
        listed: &[ApiToken],
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, String> {
        let mut tokens = Vec::new();
        if let Some(secret) = default.filter(|t| !t.is_empty()) {
            tokens.push(Token::new(&secret, DEFAULT_TOKEN, Role::Admin));
        }
        for (i, token) in listed.iter().enumerate() {
            let Some(secret) = env(&token.token_env).filter(|t| !t.is_empty()) else {
                return Err(format!("api.tokens[{i}] {}: env var {} is not set", quoted(&token.name), token.token_env));
            };
            tokens.push(Token::new(&secret, &token.name, token.role));
        }
        // the name of a token is who the audit log and the two-person rule mean: one name, one token
        let mut names: Vec<&str> = tokens.iter().map(|t| t.name.as_str()).collect();
        names.sort_unstable();
        if let Some(same) = names.windows(2).find(|w| w[0] == w[1]) {
            return Err(format!("api tokens: two tokens are named {}; each needs its own name", quoted(same[0])));
        }
        let mut secrets: Vec<&[u8]> = tokens.iter().map(|t| t.secret.as_slice()).collect();
        secrets.sort_unstable();
        if secrets.windows(2).any(|w| w[0] == w[1]) {
            return Err("api tokens: two tokens have the same secret; give each its own".into());
        }
        Ok(Self { tokens: Arc::new(RwLock::new(tokens)) })
    }

    /// One admin token (tests, tools).
    pub fn single(token: &str) -> Self {
        Self { tokens: Arc::new(RwLock::new(vec![Token::new(token, DEFAULT_TOKEN, Role::Admin)])) }
    }

    /// First login: the admin token `default`, only while there is no token (`false` = there is one).
    pub(crate) fn set_first_admin(&self, secret: &str) -> bool {
        let mut tokens = wlock(&self.tokens);
        if !tokens.is_empty() {
            return false;
        }
        tokens.push(Token::new(secret, DEFAULT_TOKEN, Role::Admin));
        true
    }

    pub fn token_count(&self) -> usize {
        rlock(&self.tokens).len()
    }

    /// There is no token: the API only reads, for this machine.
    pub fn is_open(&self) -> bool {
        rlock(&self.tokens).is_empty()
    }

    /// The token with this secret. Every token is compared, each in constant time.
    fn find(&self, secret: &str) -> Option<Principal> {
        let mut found = None;
        for token in rlock(&self.tokens).iter() {
            if same_bytes(secret.as_bytes(), &token.secret) && found.is_none() {
                found = Some(Principal { name: token.name.clone(), role: token.role });
            }
        }
        found
    }

    /// Who asks with these headers, if they may use `method` on `path`.
    pub(crate) fn principal(&self, method: &Method, path: &str, headers: &HeaderMap) -> Result<Principal, Refused> {
        if self.is_open() {
            return self.anonymous(method, headers);
        }
        let Some(principal) = bearer(headers).and_then(|secret| self.find(secret)) else {
            let mut refused = Refused::new(StatusCode::UNAUTHORIZED, "missing or bad bearer token", None);
            refused.problem = refused.problem.with_header(header::WWW_AUTHENTICATE, "Bearer");
            return Err(refused);
        };
        let may = paths::is_read(method)
            || match principal.role {
                Role::Admin => true,
                Role::Operator => paths::is_for_operators(method, path),
                Role::Viewer => false,
            };
        if !may {
            let text = format!("token {} has role {}: read-only", quoted(&principal.name), principal.role.as_str());
            return Err(Refused::new(StatusCode::FORBIDDEN, text, Some(&principal.name)));
        }
        Ok(principal)
    }

    /// Nobody has a token yet.
    fn anonymous(&self, method: &Method, headers: &HeaderMap) -> Result<Principal, Refused> {
        let refused = |text: &str| Refused::new(StatusCode::FORBIDDEN, text, Some(ANONYMOUS));
        if !is_for_this_machine(headers) {
            return Err(refused("no API token is configured: only requests to localhost are answered"));
        }
        if !paths::is_read(method) {
            return Err(refused(OPEN_READ_ONLY));
        }
        Ok(Principal { name: ANONYMOUS.into(), role: Role::Viewer })
    }
}

/// The secret of an `Authorization: Bearer` header.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, secret) = headers.get(header::AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    Some(secret.trim()).filter(|secret| scheme.eq_ignore_ascii_case("bearer") && !secret.is_empty())
}

/// Equal, in a time that says nothing about where they differ.
fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |differ, (x, y)| differ | (x ^ y)) == 0
}

/// Is the request addressed to a loopback name (its `Host` header)? Exactly these: the rest of 127.0.0.0/8 is not.
pub(crate) fn is_for_this_machine(headers: &HeaderMap) -> bool {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    matches!(host_name(host).as_str(), "127.0.0.1" | "localhost" | "::1")
}

/// The name in a `Host` header: `::1` of `[::1]:8080`, `localhost` of `localhost:8080`.
fn host_name(host: &str) -> String {
    let host = host.trim().to_ascii_lowercase();
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("").to_string();
    }
    match host.split_once(':') {
        Some((name, port)) if !port.contains(':') => name.to_string(),
        _ => host,
    }
}

/// The token in an environment variable; an empty one is none.
pub fn token_from_env(token_env: &str) -> Option<String> {
    std::env::var(token_env).ok().filter(|t| !t.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str, role: Role, token_env: &str) -> ApiToken {
        ApiToken { name: name.into(), role, token_env: token_env.into() }
    }

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| vars.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    }

    #[test]
    fn a_token_that_is_not_there_or_not_its_own_stops_the_start() {
        let e = Auth::new(None, &[spec("ops", Role::Admin, "UNSET")], env(&[])).unwrap_err();
        assert_eq!(e, "api.tokens[0] 'ops': env var UNSET is not set");
        let e = Auth::new(None, &[spec("ops", Role::Admin, "EMPTY")], env(&[("EMPTY", "")])).unwrap_err();
        assert!(e.contains("is not set"), "{e}");
        let e = Auth::new(Some("same".into()), &[spec("ops", Role::Admin, "A")], env(&[("A", "same")])).unwrap_err();
        assert_eq!(e, "api tokens: two tokens have the same secret; give each its own");
        assert!(Auth::new(Some(String::new()), &[], env(&[])).unwrap().is_open());
    }

    /// RFC 0002 (D-167): a principal is the name of its token, so a name is never shared.
    #[test]
    fn a_name_is_one_token() {
        let two = [spec("ops", Role::Admin, "A"), spec("ops", Role::Operator, "B")];
        let e = Auth::new(None, &two, env(&[("A", "x"), ("B", "y")])).unwrap_err();
        assert_eq!(e, "api tokens: two tokens are named 'ops'; each needs its own name");
        let e = Auth::new(Some("first".into()), &[spec("default", Role::Viewer, "A")], env(&[("A", "x")])).unwrap_err();
        assert!(e.contains("named 'default'"), "the token of api.token_env is called default: {e}");
    }

    #[test]
    fn the_name_in_a_host_header() {
        assert_eq!(host_name("[::1]:8080"), "::1");
        assert_eq!(host_name("localhost:8080"), "localhost");
        assert_eq!(host_name(" 127.0.0.1 "), "127.0.0.1");
        assert_eq!(host_name("::1"), "::1");
        assert_eq!(host_name(""), "");
    }

    #[test]
    fn the_secret_of_a_bearer_header() {
        let of = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, value.parse().unwrap());
            bearer(&headers).map(str::to_string)
        };
        assert_eq!(of("Bearer s3cret").as_deref(), Some("s3cret"));
        assert_eq!(of("bearer   s3cret ").as_deref(), Some("s3cret"));
        for none in ["", "Bearer", "Bearer ", "Basic s3cret", "s3cret"] {
            assert_eq!(of(none), None, "{none:?}");
        }
        assert_eq!(bearer(&HeaderMap::new()), None);
    }
}
