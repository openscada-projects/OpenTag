//! The certificates of a connection. `opentag-tls` reads and checks the files and its errors do not say what is in them; a
//! client that takes a certificate as PEM text only (HTTP and MySQL) gets the text and never the file.

use base64::Engine as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// The settings of a connection that is encrypted.
pub fn client(
    ca_file: &Option<String>,
    trust: bool,
    certificate: &Option<String>,
    private_key: &Option<String>,
) -> opentag_tls::Client {
    let (ca_file, certificate, private_key) = (ca_file.clone(), certificate.clone(), private_key.clone());
    opentag_tls::Client { ca_file, trust, certificate, private_key }
}

fn pem(kind: &str, der: &[u8]) -> String {
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    format!("-----BEGIN {kind}-----\n{body}\n-----END {kind}-----\n")
}

pub fn key_as_pem(key: &PrivateKeyDer<'_>) -> Result<String, String> {
    let kind = match key {
        PrivateKeyDer::Pkcs8(_) => "PRIVATE KEY",
        PrivateKeyDer::Pkcs1(_) => "RSA PRIVATE KEY",
        PrivateKeyDer::Sec1(_) => "EC PRIVATE KEY",
        _ => return Err("private_key: a key of this kind is not supported".into()),
    };
    Ok(pem(kind, key.secret_der()))
}

pub fn chain_as_pem(chain: &[CertificateDer<'_>]) -> String {
    chain.iter().map(|certificate| pem("CERTIFICATE", certificate)).collect()
}
