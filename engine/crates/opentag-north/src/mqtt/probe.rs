//! Is the broker there, and does it take the login? For a connection that somebody tries: it logs in and out again, and
//! publishes nothing.

use rumqttc::{AsyncClient, ConnectReturnCode, ConnectionError, Event, Outgoing, Packet};

use opentag_core::config::MqttCfg;

use super::{client_options, credentials_missing, password_with, set_nodelay};

/// Log in with the password that `env` has. `client_id` is one that nobody uses, or the broker throws out whoever does. There
/// is no limit on the time; an error is a text for a person.
pub async fn log_in(cfg: &MqttCfg, client_id: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<(), String> {
    let password = password_with(cfg, env);
    if credentials_missing(cfg, password.as_deref()) {
        return Err("there is a user name and no password, and the engine sends nothing without one".into());
    }
    let (client, mut events) = AsyncClient::new(client_options(cfg, client_id, password.as_deref())?, 1);
    set_nodelay(&mut events, None);
    loop {
        match events.poll().await {
            Ok(Event::Incoming(Packet::ConnAck(_))) => break,
            Ok(_) => {}
            Err(ConnectionError::ConnectionRefused(
                ConnectReturnCode::BadUserNamePassword | ConnectReturnCode::NotAuthorized,
            )) => return Err("the broker refuses the login: check the user name and the password".into()),
            Err(e) => return Err(e.to_string()),
        }
    }
    // the answer is known; the goodbye is for the broker's log
    let _ = client.disconnect().await;
    while let Ok(event) = events.poll().await {
        if matches!(event, Event::Outgoing(Outgoing::Disconnect)) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    /// A broker that answers the login with `code`: what the client said until it was gone, and how the login went.
    async fn asked(code: u8) -> (Vec<u8>, Result<(), String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let broker = tokio::spawn(async move {
            let (mut client, _) = listener.accept().await.unwrap();
            let mut said = vec![0; 1024];
            let n = client.read(&mut said).await.unwrap();
            said.truncate(n);
            client.write_all(&[0x20, 2, 0, code]).await.unwrap();
            let _ = client.read_to_end(&mut said).await;
            said
        });
        let cfg = json!({"host": "127.0.0.1", "port": port, "username": "tags", "password_env": "PW"});
        let cfg: MqttCfg = serde_json::from_value(cfg).unwrap();
        let env = |name: &str| (name == "PW").then(|| "s3cret".to_string());
        let answer = log_in(&cfg, "opentag-test-1", &env).await;
        (broker.await.unwrap(), answer)
    }

    fn has(said: &[u8], text: &str) -> bool {
        said.windows(text.len()).any(|w| w == text.as_bytes())
    }

    #[tokio::test]
    async fn it_logs_in_under_its_own_name_and_out_again_and_publishes_nothing() {
        let (said, answer) = asked(0).await;
        assert_eq!(answer, Ok(()));
        assert!(has(&said, "opentag-test-1") && has(&said, "tags") && has(&said, "s3cret"));
        let login = 2 + usize::from(said[1]);
        assert_eq!((said[0], &said[login..]), (0x10, &[0xE0, 0][..]), "a login, a goodbye and nothing in between");
    }

    #[tokio::test]
    async fn a_refused_login_says_what_to_check() {
        for code in [4, 5] {
            let e = asked(code).await.1.unwrap_err();
            assert!(e.contains("refuses the login") && !e.contains("s3cret"), "{e}");
        }
        assert!(asked(3).await.1.unwrap_err().contains("ServiceUnavailable"));
    }

    #[tokio::test]
    async fn a_user_without_a_password_is_no_login() {
        let cfg: MqttCfg = serde_json::from_value(json!({"host": "127.0.0.1", "port": 1, "username": "u"})).unwrap();
        assert!(log_in(&cfg, "t", &|_| None).await.unwrap_err().contains("no password"));
    }
}
