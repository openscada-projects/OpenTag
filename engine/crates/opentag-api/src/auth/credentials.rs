//! What a request brings to say who asks (RFC 0005 section 2).

use axum::http::{header, HeaderMap, HeaderName, HeaderValue};
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::Engine as _;

/// The header of a session.
const SESSION: HeaderName = HeaderName::from_static("x-opentag-session");

#[derive(PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub(crate) enum Credentials {
    Session(String),
    /// HTTP Basic.
    Basic {
        name: String,
        password: String,
    },
    /// `Authorization: Bearer`, as before there were accounts.
    Token,
    Nothing,
}

impl Credentials {
    /// With a session `Authorization` is not looked at: a proxy with a login of its own passes that on.
    pub fn of(headers: &HeaderMap) -> Self {
        if let Some(session) = headers.get(SESSION).filter(|value| !value.is_empty()) {
            return Self::Session(session.to_str().unwrap_or_default().to_string());
        }
        headers.get(header::AUTHORIZATION).map_or(Self::Nothing, Self::of_authorization)
    }

    fn of_authorization(value: &HeaderValue) -> Self {
        let value = value.to_str().unwrap_or_default().trim();
        let (scheme, rest) = value.split_once(' ').unwrap_or((value, ""));
        match scheme.to_ascii_lowercase().as_str() {
            "basic" => basic(rest.trim()).unwrap_or(Self::Nothing),
            "bearer" => Self::Token,
            _ => Self::Nothing,
        }
    }
}

/// The name is what comes before the first colon. `None`: this is no name with a password.
fn basic(encoded: &str) -> Option<Credentials> {
    let config = GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent);
    let pair = GeneralPurpose::new(&STANDARD, config).decode(encoded).ok()?;
    let pair = String::from_utf8_lossy(&pair);
    let (name, password) = pair.split_once(':')?;
    Some(Credentials::Basic { name: name.to_string(), password: password.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(headers: &[(&'static str, &str)]) -> Credentials {
        let headers = headers.iter().map(|(name, value)| (HeaderName::from_static(name), value.parse().unwrap()));
        Credentials::of(&headers.collect())
    }

    fn basic(name: &str, password: &str) -> Credentials {
        Credentials::Basic { name: name.into(), password: password.into() }
    }

    #[test]
    fn a_session_comes_before_what_a_proxy_passes_on() {
        let session = Credentials::Session("abc".into());
        assert_eq!(of(&[("x-opentag-session", "abc")]), session);
        assert_eq!(of(&[("authorization", "Basic YTpi"), ("x-opentag-session", "abc")]), session);
        assert_eq!(of(&[("authorization", "Basic YTpi"), ("x-opentag-session", "")]), basic("a", "b"), "an empty one");
    }

    #[test]
    fn a_name_and_a_password_come_out_of_the_authorization() {
        assert_eq!(of(&[("authorization", "Basic YW5uYTphOmI=")]), basic("anna", "a:b"));
        assert_eq!(of(&[("authorization", "basic   YW5uYTphOmI")]), basic("anna", "a:b"), "without its padding");
        assert_eq!(of(&[("authorization", "Basic YW5uYTrDvA==")]), basic("anna", "ü"));
        for token in ["Bearer abc", "bearer abc", "Bearer"] {
            assert_eq!(of(&[("authorization", token)]), Credentials::Token, "{token}");
        }
        for nothing in ["Basic", "Basic %%%", "Basic YW5uYQ==", "Negotiate YTpi", "YTpi", ""] {
            assert_eq!(of(&[("authorization", nothing)]), Credentials::Nothing, "{nothing:?}");
        }
        assert_eq!(of(&[]), Credentials::Nothing);
    }
}
