//! The side that connects, where only the server has to show a certificate: whom it trusts, and what it shows of itself when it
//! is asked. For the brokers, web services and databases that the node sends to.
//!
//! The files are read when a connection is made, so a renewed certificate needs no restart, and an error names the file and
//! never what is in it. Whatever is wrong with one of them, there is no connection: none is ever tried without it.

use std::io::ErrorKind;
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};

use crate::files::{certificates, identity, Identity};

/// The settings, as the configuration's check leaves them: at most one of `ca_file` and `trust`, a certificate with its key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Client {
    /// Verify the server with the authorities in this file and no other; without it with those of the operating system.
    pub ca_file: Option<String>,
    /// `trust_server_certificate`: do not verify it at all.
    pub trust: bool,
    pub certificate: Option<String>,
    pub private_key: Option<String>,
}

impl Client {
    /// The certificate for a server that asks for one.
    pub fn identity(&self) -> Result<Option<Identity>, String> {
        let (Some(certificate), Some(key)) = (&self.certificate, &self.private_key) else { return Ok(None) };
        identity(certificate, key).map(Some)
    }

    /// The authorities of `ca_file`.
    pub fn authorities(&self) -> Result<Option<Vec<CertificateDer<'static>>>, String> {
        self.ca_file.as_deref().map(|path| certificates("ca_file", path)).transpose()
    }

    /// What the server is verified with: the authorities in `ca_file` alone, or without it those of the operating system. One
    /// that cannot be used is left out.
    pub fn trusted(&self) -> Result<Vec<CertificateDer<'static>>, String> {
        let mut found = match self.authorities()? {
            Some(authorities) => authorities,
            None => rustls_native_certs::load_native_certs().certs,
        };
        found.retain(|authority| RootCertStore::empty().add(authority.clone()).is_ok());
        if found.is_empty() {
            return Err("no certificate authority to verify the server with".into());
        }
        Ok(found)
    }

    fn roots(&self) -> Result<RootCertStore, String> {
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(self.trusted()?);
        Ok(roots)
    }

    /// All of it for a client that is built on rustls.
    pub fn config(&self) -> Result<ClientConfig, String> {
        let provider = Arc::new(crate::provider());
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?;
        let builder = if self.trust {
            builder.dangerous().with_custom_certificate_verifier(Arc::new(AnyServer(provider)))
        } else {
            builder.with_root_certificates(self.roots()?)
        };
        match self.identity()? {
            Some((chain, key)) => builder.with_client_auth_cert(chain, key).map_err(|e| e.to_string()),
            None => Ok(builder.with_no_client_auth()),
        }
    }
}

/// How the operating system says that a connection ended, if `error` or a cause of it does.
pub fn ended(error: &(dyn std::error::Error + 'static)) -> Option<ErrorKind> {
    let causes = std::iter::successors(Some(error), |e| e.source());
    causes.filter_map(|e| e.downcast_ref::<std::io::Error>()).last().map(std::io::Error::kind)
}

/// An error of an encrypted connection with what a person can do about it, where the words of the TLS library do not say that.
/// `ended`: how the connection ended, when the operating system reported it ([`ended`]).
pub fn explained(error: String, ended: Option<ErrorKind>) -> String {
    use ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset};
    let hint = if error.contains("UnknownIssuer") {
        "no authority that this connection trusts has signed the certificate of the server: name the file of the right one in ca_file"
    } else if error.contains("CertificateRequired") {
        "the server asks for a certificate of the client: set certificate and private_key"
    } else if ["UnknownCA", "BadCertificate", "CertificateUnknown", "CertificateExpired", "CertificateRevoked"]
        .iter()
        .any(|alert| {
            [format!("fatal alert: {alert}"), format!("AlertReceived({alert})")].iter().any(|a| error.contains(a))
        })
    {
        "the server does not accept the certificate that this connection shows, or wants one"
    } else if matches!(ended, Some(BrokenPipe | ConnectionAborted | ConnectionReset)) {
        // the server says why, but what it said is lost when we were still sending
        "the server ended the connection: it may want a certificate of the client, or not accept the one that this connection shows"
    } else {
        return error;
    };
    format!("{error} ({hint})")
}

/// `trust_server_certificate`: whoever answers is the server. That it has the key of the certificate it shows is still
/// checked.
#[derive(Debug)]
struct AnyServer(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyServer {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(ca_file: &str) -> Client {
        Client { ca_file: Some(ca_file.into()), ..Client::default() }
    }

    #[test]
    fn an_error_names_the_file_and_never_shows_what_is_in_it() {
        let dir = std::env::temp_dir().join(format!("opentag-ca-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let certificate = |body: &str| format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n");
        for (name, text, why) in [
            ("hosts", "OPENTAG_API_TOKEN=s3cret\n".to_string(), "not a certificate"),
            ("line.pem", "-----BEGIN s3cret\nOPENTAG_API_TOKEN=s3cret\n".into(), "not a valid PEM file"),
            ("open.pem", "-----BEGIN s3cret-----\nOPENTAG_API_TOKEN=s3cret\n".into(), "not a valid PEM file"),
            ("base64.pem", certificate("s3cret!"), "not a valid PEM file"),
            ("other.pem", certificate("czNjcmV0"), "not a certificate"),
            ("key.pem", "-----BEGIN PRIVATE KEY-----\nczNjcmV0\n-----END PRIVATE KEY-----\n".into(), "no certificate"),
            ("empty.pem", String::new(), "no certificate"),
        ] {
            let path = dir.join(name).display().to_string();
            std::fs::write(&path, text).unwrap();
            for error in [client(&path).authorities().unwrap_err(), client(&path).config().unwrap_err()] {
                assert!(error.starts_with(&format!("ca_file {path}: {why}")), "{error}");
                assert!(!error.contains("s3cret") && !error.contains("TOKEN") && !error.contains("115, 51"), "{error}");
            }
        }
        for (path, why) in [(dir.join("missing.pem"), ""), (dir.clone(), "not a file of certificates")] {
            let error = client(&path.display().to_string()).authorities().unwrap_err();
            assert!(error.contains(&format!("ca_file {}: {why}", path.display())), "{error}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
