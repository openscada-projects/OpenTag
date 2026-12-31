//! Is the broker there, and does it take the login? For a connection that somebody tries: it logs in and out again, and
//! publishes nothing.

use rumqttc::{AsyncClient, ConnectReturnCode, ConnectionError, Event, Outgoing, Packet};

use opentag_core::config::MqttCfg;

use super::{client_options, connection_failed, credentials_missing, password_with, set_nodelay};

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
            Err(e) => return Err(connection_failed(cfg, &e)),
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
    use opentag_testkit::pki::{Authority, Signed};
    use rustls::version::{TLS12, TLS13};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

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

    /// How the login goes at a broker that lets nobody in without a certificate of `ca`.
    async fn asked_for_a_certificate(
        ca: &Authority,
        version: usize,
        trusts: &str,
        own: Option<&Signed>,
    ) -> Result<(), String> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = TlsAcceptor::from(ca.server(&ca.sign("broker"), [&TLS12, &TLS13][version]));
        let broker = tokio::spawn(async move {
            let (client, _) = listener.accept().await.unwrap();
            let Ok(mut client) = acceptor.accept(client).await else { return };
            let _ = client.read(&mut [0; 1024]).await;
            let _ = client.write_all(&[0x20, 2, 0, 0]).await;
            let _ = client.read_to_end(&mut Vec::new()).await;
        });
        let cfg = json!({"host": "127.0.0.1", "port": port, "tls": true, "ca_file": trusts,
                         "certificate": own.map(|o| &o.certificate), "private_key": own.map(|o| &o.private_key)});
        let answer = log_in(&serde_json::from_value(cfg).unwrap(), "t", &|_| None).await;
        broker.await.unwrap();
        answer
    }

    #[tokio::test]
    async fn a_broker_that_asks_for_a_certificate_gets_the_one_of_the_settings() {
        let (ca, other) = (Authority::new(), Authority::new());
        let (mine, strange) = (ca.sign("line"), other.sign("stranger"));
        for version in [0, 1] {
            assert_eq!(asked_for_a_certificate(&ca, version, &ca.ca_file, Some(&mine)).await, Ok(()));
            // the reason of a server that closes at once can be lost on the way
            let lost = "the server ended the connection: it may want a certificate";
            for (own, says) in [(None, "certificate"), (Some(&strange), "does not accept the certificate")] {
                let why = asked_for_a_certificate(&ca, version, &ca.ca_file, own).await.unwrap_err();
                assert!(why.contains(says) || why.contains(lost), "{why}");
            }
            let why = asked_for_a_certificate(&ca, version, &other.ca_file, Some(&mine)).await.unwrap_err();
            assert!(why.contains("name the file of the right one in ca_file"), "{why}");
        }
    }

    #[tokio::test]
    async fn without_its_files_there_is_no_connection_and_the_error_names_them() {
        let ca = Authority::new();
        let (mine, another) = (ca.sign("line"), ca.sign("another"));
        let missing = Signed { certificate: mine.certificate.clone(), private_key: "/no/such.key".into() };
        let mixed = Signed { certificate: mine.certificate.clone(), private_key: another.private_key };
        for (own, says) in [(missing, "private_key /no/such.key: "), (mixed, "certificate ")] {
            let cfg = json!({"host": "127.0.0.1", "port": 1, "tls": true, "ca_file": ca.ca_file,
                             "certificate": own.certificate, "private_key": own.private_key});
            let why = log_in(&serde_json::from_value(cfg).unwrap(), "t", &|_| None).await.unwrap_err();
            assert!(why.starts_with(says) && !why.contains("refused"), "{why}");
        }
    }

    #[tokio::test]
    async fn a_user_without_a_password_is_no_login() {
        let cfg: MqttCfg = serde_json::from_value(json!({"host": "127.0.0.1", "port": 1, "username": "u"})).unwrap();
        assert!(log_in(&cfg, "t", &|_| None).await.unwrap_err().contains("no password"));
    }
}
