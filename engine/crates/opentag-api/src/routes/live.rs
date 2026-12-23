//! `/api/v1/ws`: the live values over a WebSocket. What goes over it is in [`live`](crate::live); here is who may open it.
//!
//! The rules are those of every read, checked before the upgrade. A browser cannot send `Authorization` with a WebSocket, so
//! it offers its token as a second subprotocol, `opentag.bearer.<base64url>`, next to `opentag.v1`. And it sends the
//! `Origin` of its page, which must be the API's own or one of `api.cors_origins` (D-067).

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::{State, WebSocketUpgrade};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;

use crate::answer::Problem;
use crate::live;
use crate::state::App;

pub(crate) const PATH: &str = "/api/v1/ws";
const PROTOCOL: &str = "opentag.v1";
const BEARER_PREFIX: &str = "opentag.bearer.";

pub(crate) fn routes() -> Router<App> {
    Router::new().route("/api/v1/ws", get(open))
}

async fn open(
    State(app): State<App>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, Problem> {
    let header = |name| headers.get(name).and_then(|v| v.to_str().ok());
    if !origin_allowed(header(header::ORIGIN), header(header::HOST), &app.cors_origins) {
        return Err(Problem::new(StatusCode::FORBIDDEN, "this Origin may not open the live feed"));
    }
    let mut credentials = headers.clone();
    let offered = header(header::SEC_WEBSOCKET_PROTOCOL).unwrap_or("").split(',').map(str::trim);
    if let Some(token) = offered.into_iter().find_map(bearer) {
        if let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) {
            credentials.insert(header::AUTHORIZATION, value);
        }
    }
    let principal = app.auth.principal(&Method::GET, PATH, &credentials).map_err(|refused| refused.problem)?;
    let not_one = "this is a WebSocket endpoint: send an Upgrade request";
    let upgrade = upgrade.map_err(|_| Problem::new(StatusCode::BAD_REQUEST, not_one))?;
    let hub = app.live.clone();
    let full = || {
        let text = format!("at most {} live connections", hub.max_connections());
        Problem::new(StatusCode::SERVICE_UNAVAILABLE, text)
    };
    let place = hub.place().ok_or_else(full)?;
    Ok(upgrade
        .protocols([PROTOCOL])
        .max_message_size(live::MAX_MESSAGE)
        .max_frame_size(live::MAX_MESSAGE)
        .on_upgrade(move |socket| live::serve(hub, socket, principal.name, place)))
}

/// The token of a subprotocol `opentag.bearer.<base64url>`; an empty one, which no token is, when it does not decode.
fn bearer(protocol: &str) -> Option<String> {
    let encoded = protocol.strip_prefix(BEARER_PREFIX)?;
    let token = base64url(encoded).and_then(|bytes| String::from_utf8(bytes).ok());
    Some(token.unwrap_or_default())
}

fn base64url(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.trim_end_matches('=').bytes() {
        let six = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(six);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// No `Origin` (no browser), the API's own, or one of `cors_origins`.
fn origin_allowed(origin: Option<&str>, host: Option<&str>, cors_origins: &[String]) -> bool {
    let Some(origin) = origin else { return true };
    let origin = origin.trim().trim_end_matches('/');
    if cors_origins.iter().any(|allowed| allowed.trim_end_matches('/') == origin) {
        return true;
    }
    let Some((scheme, rest)) = origin.split_once("://") else { return false };
    matches!(scheme, "http" | "https")
        && !rest.is_empty()
        && !rest.contains('/')
        && rest.eq_ignore_ascii_case(host.unwrap_or("").trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_comes_out_of_the_subprotocol() {
        assert_eq!(bearer("opentag.bearer.dG9r").as_deref(), Some("tok"));
        // with and without the padding, and with the two characters that base64 and base64url write differently
        assert_eq!(bearer("opentag.bearer.dG9rZQ==").as_deref(), Some("toke"));
        assert_eq!(bearer("opentag.bearer.dG9rZQ").as_deref(), Some("toke"));
        assert_eq!(base64url("-_-_"), base64url("+/+/"));
        assert_eq!(base64url("-_-_").unwrap(), [0xfb, 0xff, 0xbf]);
        // what does not decode is an offered token that is wrong, not the absence of one
        for wrong in ["opentag.bearer.%%%", "opentag.bearer._w", "opentag.bearer."] {
            assert_eq!(bearer(wrong).as_deref(), Some(""), "{wrong}");
        }
        assert_eq!(bearer("opentag.v1"), None);
    }

    #[test]
    fn a_page_opens_the_feed_of_its_own_host_or_when_its_origin_is_listed() {
        let listed = ["https://app.example/".to_string()];
        let allowed = |origin| origin_allowed(origin, Some("node.example:8080"), &listed);
        assert!(allowed(None), "no browser");
        for own in ["http://node.example:8080", "https://Node.Example:8080", "https://app.example"] {
            assert!(allowed(Some(own)), "{own}");
        }
        for other in
            ["http://node.example", "https://evil.example", "http://node.example:8080/x", "null", "http://", ""]
        {
            assert!(!allowed(Some(other)), "{other}");
        }
        assert!(!origin_allowed(Some("http://"), None, &[]));
    }
}
