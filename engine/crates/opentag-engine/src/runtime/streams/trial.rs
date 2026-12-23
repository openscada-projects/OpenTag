//! Trying a connection that may not be saved yet (`POST /api/v1/connections/_test`): is the service there, and does it take
//! the login? Nothing is sent and nothing is changed. The clients block, so each trial has a thread of its own.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::Semaphore;
use tracing::warn;

use opentag_core::config::connection_edit::Trial;
use opentag_core::config::streams::ConnectionCfg;
use opentag_north::mqtt::probe;

use super::links::mqtt_settings;
use crate::streams::sinks::{no_answer, sender_for, wait, Secrets};

/// How long somebody waits for the answer.
const LIMIT: Duration = Duration::from_secs(5);

/// The trials that run at once, whoever asks for them.
static AT_ONCE: Semaphore = Semaphore::const_new(2);

/// `{ok, message, elapsed_ms}`. A connection that does not work is a result and no error; `Err` when there are too many
/// trials already.
pub(in crate::runtime) async fn try_connection(trial: Trial) -> Result<Value, String> {
    within(LIMIT, &AT_ONCE, trial).await
}

async fn within(limit: Duration, at_once: &'static Semaphore, trial: Trial) -> Result<Value, String> {
    let Ok(permit) = at_once.try_acquire() else {
        return Err("other connections are being tried right now; try again in a few seconds".into());
    };
    let Trial { connection, secrets } = trial;
    let (kind, started) = (connection.kind(), Instant::now());
    let known = secrets.clone();
    let work = tokio::task::spawn_blocking(move || {
        // until the thread is done, which can be later than the answer
        let _permit = permit;
        ask(&connection, secrets, limit)
    });
    // a folder of a server that is away blocks for as long as the system likes
    let found = match tokio::time::timeout(limit + Duration::from_secs(1), work).await {
        Ok(Ok(found)) => found,
        Ok(Err(_panic)) => {
            warn!(kind, "connection.test_failed");
            Err("the test itself failed; the log of the engine has more".into())
        }
        Err(_) => Err(no_answer(limit)),
    };
    let (ok, text) = match found {
        Ok(text) => (true, text),
        Err(text) => (false, text),
    };
    let text = text.strip_prefix(&format!("{kind}: ")).unwrap_or(&text);
    let elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(json!({"ok": ok, "message": without(&known, text), "elapsed_ms": elapsed_ms}))
}

fn ask(connection: &ConnectionCfg, secrets: BTreeMap<String, String>, limit: Duration) -> Result<String, String> {
    if let ConnectionCfg::Mqtt(broker) = connection {
        // short enough for a broker that takes 23 characters
        let client_id = format!("opentag-test-{:010x}", rand::random::<u64>() >> 24);
        let env = |name: &str| secrets.get(name).cloned();
        wait(limit, probe::log_in(&mqtt_settings("", broker, ""), &client_id, &env))?;
        let logs_in = broker.username.as_ref().is_some_and(|user| !user.is_empty());
        return Ok(if logs_in { "the broker takes the login" } else { "the broker answers" }.into());
    }
    sender_for(connection, &Secrets::of(secrets)).ok_or("a connection of this kind cannot be tried")?.probe(limit)
}

/// `text` with none of the secrets in it: servers and libraries like to repeat what they were given.
fn without(secrets: &BTreeMap<String, String>, text: &str) -> String {
    let mut words: Vec<String> =
        secrets.values().filter(|s| !s.is_empty()).flat_map(|s| [s.clone(), s.escape_debug().to_string()]).collect();
    // the longest first: one may be a part of another
    words.sort_by_key(|word| std::cmp::Reverse(word.len()));
    words.iter().fold(text.to_string(), |text, word| text.replace(word, "***"))
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use opentag_testkit::mqtt::FakeBroker;
    use opentag_testkit::wait::eventually;

    use super::*;

    fn trial(connection: Value, secrets: &[(&str, &str)]) -> Trial {
        let secrets = secrets.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
        Trial { connection: serde_json::from_value(connection).unwrap(), secrets }
    }

    fn semaphore(n: usize) -> &'static Semaphore {
        Box::leak(Box::new(Semaphore::new(n)))
    }

    /// A connection of each kind that a server has, to `port` of this computer.
    fn servers(port: u16) -> Vec<Value> {
        let database = |kind: &str| {
            json!({"type": kind, "host": "127.0.0.1", "port": port, "database": "d", "tls": false,
                   "user_env": "USER", "password_env": "PASSWORD"})
        };
        vec![
            json!({"type": "mqtt", "host": "127.0.0.1", "port": port, "username": "u", "password_env": "PASSWORD"}),
            json!({"type": "http", "base_url": format!("http://127.0.0.1:{port}"), "auth": "bearer_env", "token_env": "PASSWORD"}),
            database("postgres"),
            database("mysql"),
            database("sqlserver"),
            json!({"type": "kafka", "brokers": [format!("127.0.0.1:{port}")]}),
            json!({"type": "nats", "servers": [format!("nats://127.0.0.1:{port}")]}),
        ]
    }

    const SECRETS: [(&str, &str); 2] = [("USER", "the-user"), ("PASSWORD", "s3cret")];

    #[tokio::test]
    async fn a_service_that_is_not_there_is_a_result_with_a_reason() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        for connection in servers(port) {
            let answer = within(LIMIT, semaphore(1), trial(connection.clone(), &SECRETS)).await.unwrap();
            assert_eq!(answer["ok"], false, "{connection}: {answer}");
            let message = answer["message"].as_str().unwrap();
            assert!(!message.is_empty() && !message.contains("cannot be tried"), "{connection}: {message}");
            assert!(answer["elapsed_ms"].is_u64());
        }
    }

    #[tokio::test]
    async fn a_broker_that_takes_the_login_gets_nothing_else() {
        let broker = FakeBroker::start().await;
        let mqtt = &servers(broker.port())[0];
        let answer = within(LIMIT, semaphore(1), trial(mqtt.clone(), &SECRETS)).await.unwrap();
        assert_eq!((&answer["ok"], &answer["message"]), (&json!(true), &json!("the broker takes the login")));
        assert_eq!((broker.connects(), broker.count()), (1, 0));
    }

    #[tokio::test]
    async fn a_service_that_says_nothing_is_given_up_after_the_limit() {
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        for connection in servers(silent.local_addr().unwrap().port()) {
            let limit = Duration::from_millis(200);
            let answer = within(limit, semaphore(1), trial(connection.clone(), &SECRETS)).await.unwrap();
            assert_eq!(answer["ok"], false, "{connection}: {answer}");
            assert!(answer["elapsed_ms"].as_u64().unwrap() < 1200, "{connection}: {answer}");
        }
    }

    #[tokio::test]
    async fn a_third_trial_is_refused_until_one_of_two_is_done() {
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let mqtt = json!({"type": "mqtt", "host": "127.0.0.1", "port": silent.local_addr().unwrap().port()});
        let folder = json!({"type": "file", "directory": std::env::temp_dir()});
        let two = semaphore(2);
        let start = || tokio::spawn(within(Duration::from_millis(300), two, trial(mqtt.clone(), &[])));
        let running = [start(), start()];
        eventually("both run", 10, || two.available_permits() == 0).await;
        let refused = within(LIMIT, two, trial(folder.clone(), &[])).await.unwrap_err();
        assert!(refused.contains("try again"), "{refused}");
        for one in running {
            assert_eq!(one.await.unwrap().unwrap()["ok"], false);
        }
        assert_eq!(within(LIMIT, two, trial(folder, &[])).await.unwrap()["ok"], true);
    }

    #[test]
    fn no_secret_is_in_the_text() {
        let secrets = |values: &[&str]| values.iter().map(|v| (v.to_string(), v.to_string())).collect();
        let text = r#"login of "the-user" with "s3cret-and-more" and "a\"b" failed"#;
        let clean = without(&secrets(&["s3cret", "s3cret-and-more", "the-user", "a\"b", ""]), text);
        assert_eq!(clean, r#"login of "***" with "***" and "***" failed"#);
    }
}
