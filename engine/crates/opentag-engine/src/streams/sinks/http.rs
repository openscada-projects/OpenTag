//! The HTTP sink (RFC 0006 §6): a request per message to the connection's `base_url` and the rendered path.

use std::sync::Arc;

use base64::Engine as _;
use opentag_core::config::streams::{http_header_reserved, HttpAuth, HttpConnection, HttpSink, SinkSpec};
use tracing::warn;

use super::{millis, required};
use crate::streams::out::{Item, SendError, Sender};

pub struct HttpSender {
    cfg: HttpConnection,
    /// `base_url` without a `/` at its end.
    base: String,
    agent: ureq::Agent,
}

impl HttpSender {
    pub fn new(cfg: &HttpConnection) -> HttpSender {
        let agent = ureq::Agent::config_builder()
            .tls_config(tls(&cfg.base_url))
            .timeout_global(Some(millis(cfg.timeout_ms)))
            // an answer is judged here, and a redirect would leave the one host the stream may reach
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        HttpSender { base: cfg.base_url.trim_end_matches('/').to_string(), cfg: cfg.clone(), agent }
    }

    fn authorization(&self) -> Result<Option<String>, String> {
        Ok(match self.cfg.auth {
            HttpAuth::None => None,
            HttpAuth::BearerEnv => Some(format!("Bearer {}", required(&self.cfg.token_env)?)),
            HttpAuth::BasicEnv => {
                let user = self.cfg.username.as_deref().unwrap_or_default();
                let pair = format!("{user}:{}", required(&self.cfg.password_env)?);
                Some(format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(pair)))
            }
        })
    }
}

/// The operating system's trust store, so that a private CA that the node's host trusts works for HTTPS as it does for the
/// browser.
fn tls(base_url: &str) -> ureq::tls::TlsConfig {
    if !base_url.starts_with("https://") {
        return ureq::tls::TlsConfig::default();
    }
    let roots = rustls_native_certs::load_native_certs();
    if roots.certs.is_empty() {
        warn!(errors = roots.errors.len(), "stream.no_system_roots");
    }
    let certs: Vec<ureq::tls::Certificate<'static>> =
        roots.certs.iter().map(|c| ureq::tls::Certificate::from_der(c.as_ref()).to_owned()).collect();
    ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::Specific(Arc::new(certs))).build()
}

/// What an answer means (RFC 0006 §6): 2xx accepted; 401, 403, 408, 425, 429 and 5xx wait (a wrong token or a busy
/// service is not the message's fault); any other 4xx and a redirect reject the message for good.
fn classify(status: u16) -> Result<(), SendError> {
    match status {
        200..=299 => Ok(()),
        401 | 403 | 408 | 425 | 429 | 500..=599 => Err(SendError::Retry(format!("HTTP {status}"))),
        300..=399 => Err(SendError::Declined(format!("HTTP {status}: redirects are not followed"))),
        _ => Err(SendError::Declined(format!("HTTP {status}"))),
    }
}

impl Sender for HttpSender {
    fn send(&self, item: &Item, sink: &SinkSpec) -> Result<(), SendError> {
        let SinkSpec::Http(HttpSink { method, headers, .. }) = sink else { return Err(item.orphaned()) };
        let url = format!("{}/{}", self.base, item.target.trim_start_matches('/'));
        let mut request = ureq::http::Request::builder().method(method.as_str()).uri(&url);
        // the stream's own and the message's headers never replace what the connection and the engine set (a shape
        // that returns an Authorization header must not add a second one)
        let content_type = item.env.content_type.as_ref();
        for (name, value) in headers.iter().chain(item.env.headers.iter().map(|(k, v)| (k, v))) {
            let ours = content_type.is_some() && name.eq_ignore_ascii_case("content-type");
            if !ours && !http_header_reserved(name) {
                request = request.header(name, value);
            }
        }
        if let Some(content_type) = content_type {
            request = request.header("Content-Type", content_type);
        }
        request = request.header("Idempotency-Key", &item.key);
        if let Some(authorization) = self.authorization().map_err(SendError::Retry)? {
            request = request.header("Authorization", authorization);
        }
        let request = request
            .body(item.payload.clone())
            .map_err(|e| SendError::Reject(format!("not a valid request ({url}): {e}")))?;
        match self.agent.run(request) {
            Ok(answer) => classify(answer.status().as_u16()),
            Err(e) => Err(SendError::Retry(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::Ordering;
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;
    use crate::streams::out::Envelope;
    use crate::streams::samples::{read, Drain};

    /// A web server on a loopback port: answers each request with the next status of `statuses` (the last one
    /// repeats) and records `METHOD path | headers | body`.
    fn server(statuses: Vec<u16>) -> (String, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for (n, c) in l.incoming().enumerate() {
                let Ok(mut c) = c else { break };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let (head_end, want) = loop {
                    let k = c.read(&mut chunk).unwrap_or(0);
                    if k == 0 {
                        break (buf.len(), 0);
                    }
                    buf.extend_from_slice(&chunk[..k]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                        let len = head
                            .lines()
                            .find_map(|l| {
                                l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        break (i + 4, len);
                    }
                };
                while buf.len() < head_end + want {
                    let k = c.read(&mut chunk).unwrap_or(0);
                    if k == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..k]);
                }
                let text = String::from_utf8_lossy(&buf).into_owned();
                let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
                let mut lines = head.lines();
                let first = lines.next().unwrap_or("");
                let req = first.split(' ').take(2).collect::<Vec<_>>().join(" ");
                let hs: Vec<String> = lines.map(str::to_string).collect();
                log.lock().unwrap().push(format!("{req} | {} | {body}", hs.join(";")));
                let status = statuses[n.min(statuses.len() - 1)];
                let _ = c.write_all(
                    format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes(),
                );
            }
        });
        (format!("http://{addr}/api/"), seen)
    }

    fn sender(base: &str) -> HttpSender {
        HttpSender::new(&read(json!({"base_url": base, "timeout_ms": 1000})))
    }

    fn sink() -> SinkSpec {
        read(json!({"type": "http", "connection": "erp", "path": "p"}))
    }

    #[test]
    fn answers_are_judged_as_the_rfc_says() {
        for ok in [200, 201, 204, 299] {
            assert!(classify(ok).is_ok());
        }
        for retry in [401, 403, 408, 425, 429, 500, 502, 503] {
            assert!(matches!(classify(retry), Err(SendError::Retry(_))), "{retry}");
        }
        for reject in [301, 302, 400, 404, 409, 413, 422] {
            assert!(matches!(classify(reject), Err(SendError::Declined(_))), "{reject}");
        }
    }

    #[tokio::test]
    async fn http_waits_on_a_5xx_rejects_a_4xx_and_keeps_the_order() {
        let (base, seen) = server(vec![503, 503, 200, 422, 200]);
        let sink =
            json!({"type": "http", "connection": "erp", "path": "v1/in", "method": "PUT", "headers": {"X-Site": "a"}});
        let d = Drain::new("http", sink);
        let env = Envelope { content_type: Some("application/json".into()), ..Item::sample("", b"").env };
        for i in 0..3 {
            d.out.put("v1/in?n=1", &env, format!("{{\"i\":{i}}}").as_bytes()).unwrap();
        }
        d.empty(Arc::new(sender(&base))).await;
        let seen = seen.lock().unwrap().clone();
        // message 0: 503, 503, then 200; message 1: 422 (rejected, not retried); message 2: 200
        assert_eq!(seen.len(), 5, "{seen:#?}");
        assert!(seen[0].starts_with("PUT /api/v1/in?n=1 |"), "{}", seen[0]);
        let low = seen[0].to_lowercase();
        assert!(low.contains("x-site: a") && low.contains("content-type: application/json"), "{low}");
        assert!(low.contains("idempotency-key: s:inst:"), "{low}");
        assert!(
            seen[0].ends_with("| {\"i\":0}") && seen[3].ends_with("| {\"i\":1}") && seen[4].ends_with("| {\"i\":2}"),
            "{seen:#?}"
        );
        assert_eq!(d.out.delivered(), 2);
        assert_eq!(d.stats.rejected.load(Ordering::Relaxed), 1);
        assert_eq!(d.dead.count("s"), 1);
        assert!(d.dead.list("s", 5)[0]["reason"].as_str().unwrap().contains("422"));
        assert_eq!(d.out.connected(), Some(true));
    }

    #[tokio::test]
    async fn an_answer_of_no_for_good_proves_the_connection_works() {
        // the service is down (503), then comes back answering 422 to the only message
        let (base, _seen) = server(vec![503, 422]);
        let d = Drain::new("http", json!({"type": "http", "connection": "erp", "path": "p"}));
        d.queue(&["x"]);
        d.empty(Arc::new(sender(&base))).await;
        assert_eq!(d.dead.count("s"), 1);
        assert_eq!((d.out.connected(), d.out.last_error()), (Some(true), None));
    }

    #[test]
    fn a_connection_refused_is_a_retry() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let sender = sender(&format!("http://127.0.0.1:{port}"));
        assert!(matches!(sender.send(&Item::sample("p", b"x"), &sink()), Err(SendError::Retry(_))));
    }

    #[test]
    fn bearer_and_basic_auth_come_from_the_environment_never_the_config() {
        let (base, seen) = server(vec![200]);
        let bearer = |variable: &str| {
            let cfg = read(json!({"base_url": base, "auth": "bearer_env", "token_env": variable}));
            HttpSender::new(&cfg).send(&Item::sample("p", b"x"), &sink())
        };
        let e = bearer("OPENTAG_TEST_NO_SUCH_TOKEN_VAR").unwrap_err();
        assert!(matches!(&e, SendError::Retry(m) if m.contains("OPENTAG_TEST_NO_SUCH_TOKEN_VAR is not set")), "{e:?}");
        assert!(seen.lock().unwrap().is_empty(), "nothing was sent without the token");
        std::env::set_var("OPENTAG_TEST_TOKEN_VAR", "s3cret");
        bearer("OPENTAG_TEST_TOKEN_VAR").unwrap();
        assert!(seen.lock().unwrap()[0].to_lowercase().contains("authorization: bearer s3cret"));
        let cfg = read(json!({"base_url": base, "auth": "basic_env", "username": "u",
                              "password_env": "OPENTAG_TEST_TOKEN_VAR"}));
        HttpSender::new(&cfg).send(&Item::sample("p", b"x"), &sink()).unwrap();
        assert!(seen.lock().unwrap()[1].contains("Basic dTpzM2NyZXQ="), "u:s3cret");
    }

    #[test]
    fn a_header_from_a_message_cannot_add_a_second_authorization_or_key() {
        std::env::set_var("OPENTAG_TEST_TOKEN_VAR2", "real");
        let (base, seen) = server(vec![200]);
        let mut item = Item::sample("p", b"x");
        item.env.content_type = Some("text/plain".into());
        item.env.headers = [
            ("Authorization", "Bearer forged"),
            ("idempotency-key", "forged"),
            ("Content-Type", "text/forged"),
            ("X-Ok", "1"),
        ]
        .map(|(k, v)| (k.into(), v.into()))
        .into();
        let cfg = read(json!({"base_url": base, "auth": "bearer_env", "token_env": "OPENTAG_TEST_TOKEN_VAR2"}));
        HttpSender::new(&cfg).send(&item, &sink()).unwrap();
        let low = seen.lock().unwrap()[0].to_lowercase();
        assert_eq!(low.matches("authorization:").count(), 1, "{low}");
        assert!(low.contains("authorization: bearer real") && low.contains("idempotency-key: s:node:7"), "{low}");
        assert!(
            low.contains("content-type: text/plain") && !low.contains("forged") && low.contains("x-ok: 1"),
            "{low}"
        );
    }
}
