//! Is the page that makes a request one of the engine's own? A browser says in `Origin` where the page is from.

use axum::http::{header, HeaderMap};

/// No `Origin` (no browser), the one of the `Host` the request was sent to, or one of `api.cors_origins`.
pub(crate) fn is_our_origin(headers: &HeaderMap, cors_origins: &[String]) -> bool {
    let of = |name| headers.get(name).map(|value| value.to_str().unwrap_or("").trim());
    let Some(origin) = of(header::ORIGIN) else { return true };
    let origin = origin.trim_end_matches('/');
    if cors_origins.iter().any(|allowed| allowed.trim_end_matches('/') == origin) {
        return true;
    }
    let Some((scheme, rest)) = origin.split_once("://") else { return false };
    matches!(scheme, "http" | "https")
        && !rest.is_empty()
        && !rest.contains('/')
        && rest.eq_ignore_ascii_case(of(header::HOST).unwrap_or(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_ours_when_it_is_of_this_host_or_its_origin_is_listed() {
        let listed = ["https://app.example/".to_string()];
        let is_ours = |origin: Option<&str>, host: Option<&str>| {
            let mut headers = HeaderMap::new();
            for (name, value) in [(header::ORIGIN, origin), (header::HOST, host)] {
                headers.extend(value.map(|value| (name, value.parse().unwrap())));
            }
            is_our_origin(&headers, &listed)
        };
        let allowed = |origin| is_ours(origin, Some("node.example:8080"));
        assert!(allowed(None), "no browser");
        for own in ["http://node.example:8080", "https://Node.Example:8080", "https://app.example"] {
            assert!(allowed(Some(own)), "{own}");
        }
        for other in
            ["http://node.example", "https://evil.example", "http://node.example:8080/x", "null", "http://", ""]
        {
            assert!(!allowed(Some(other)), "{other}");
        }
        assert!(!is_ours(Some("http://"), None));
    }
}
