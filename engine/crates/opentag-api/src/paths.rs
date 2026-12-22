//! What the guard has to know of a path before a handler sees the request: who may ask, and what it is about. A new
//! route that is not a read for every token is looked at here.

use axum::http::Method;

/// Answered without a token: health and metrics, what the login page needs, the web UI.
const OPEN: [&str; 9] = [
    "/health",
    "/health/ready",
    "/health/live",
    "/metrics",
    "/api/v1/auth-info",
    "/api/v1/about",
    "/api/v1/setup",
    "/",
    "/ui",
];
const OPEN_BELOW: &str = "/ui/";

/// A method that changes nothing: every role may use it.
pub(crate) fn is_read(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

pub(crate) fn is_open(path: &str) -> bool {
    OPEN.contains(&path) || path.starts_with(OPEN_BELOW)
}

/// The routes that take the export of a whole plant as their body.
pub(crate) fn is_import(method: &Method, path: &str) -> bool {
    *method == Method::POST && is_at_or_below(path, "/api/v1/project/import")
}

/// What an `operator` may do besides reading: acknowledge an alarm, and ask for the write of a value (where the pipeline
/// decides, RFC 0002). Everything else that is not a read takes an admin.
pub(crate) fn is_for_operators(method: &Method, path: &str) -> bool {
    let writes = cfg!(feature = "writes") && is_at_or_below(path, "/api/v1/writes");
    writes || acknowledges(method, path)
}

fn acknowledges(method: &Method, path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/api/v1/alarms/").filter(|_| *method == Method::POST) else { return false };
    match rest.split('/').collect::<Vec<_>>().as_slice() {
        ["ack-all"] => true,
        [key, "ack"] => !key.is_empty() && *key != "definitions",
        _ => false,
    }
}

/// Does this request change the project (`project.json`, which a standby copies from the active node)? What acts on this
/// node only is no edit: an outbox, a paused stream, a test message, a preview, a browse, the total of a totalizer.
pub(crate) fn is_project_edit(method: &Method, path: &str) -> bool {
    if is_read(method) {
        return false;
    }
    let below = |collection: &str| is_at_or_below(path, collection);
    let ends = |with: &[&str]| with.iter().any(|end| path.ends_with(end));
    if below("/api/v1/derived") {
        return !ends(&["/_preview", "/reset-total"]);
    }
    if below("/api/v1/streams") {
        return !ends(&["/pause", "/resume", "/test-publish", "/_preview", "/dead"]);
    }
    if below("/api/v1/devices") {
        return matches!(*method, Method::PUT | Method::PATCH | Method::DELETE);
    }
    below("/api/v1/channels")
        || below("/api/v1/project/import")
        || below("/api/v1/alarms/definitions")
        || below("/api/v1/logger/groups")
}

fn is_at_or_below(path: &str, collection: &str) -> bool {
    path.strip_prefix(collection).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_open_paths_are_a_short_list() {
        for open in ["/health", "/health/live", "/health/ready", "/api/v1/about", "/ui/app.js"] {
            assert!(is_open(open), "{open}");
        }
        assert!(!is_open("/uix") && !is_open("/channels") && !is_open("/api/v1/support"));
    }

    #[test]
    fn only_the_two_acknowledgements_of_the_alarms_are_open_to_an_operator() {
        for path in ["/api/v1/alarms/ack-all", "/api/v1/alarms/level:hi/ack"] {
            assert!(is_for_operators(&Method::POST, path), "{path}");
            assert!(!is_for_operators(&Method::DELETE, path), "{path}");
        }
        for path in [
            "/api/v1/alarms",
            "/api/v1/alarms/definitions",
            "/api/v1/alarms/definitions/ack",
            "/api/v1/alarms/definitions/x/ack",
            "/api/v1/alarms//ack",
            "/api/v1/streams/x/ack",
            "/api/v1/reload",
        ] {
            assert!(!is_for_operators(&Method::POST, path), "{path}");
        }
    }

    /// The reset of a total acts on this node's own state, so a standby (which copies the project) takes it; every other change
    /// of a derived tag is a project edit.
    #[test]
    fn a_reset_of_a_total_is_not_a_project_edit() {
        let post = Method::POST;
        assert!(!is_project_edit(&post, "/api/v1/derived/total/reset-total"));
        assert!(!is_project_edit(&post, "/api/v1/derived/_preview"));
        assert!(is_project_edit(&post, "/api/v1/derived"));
        assert!(is_project_edit(&Method::PUT, "/api/v1/derived/total"));
        assert!(is_project_edit(&Method::DELETE, "/api/v1/derived/total"));
        assert!(is_project_edit(&Method::PATCH, "/api/v1/derived/total"));
    }
}
