//! The client's own certificate and private key at the paths the device names (`certificate`, `private_key`).
//!
//! Both files missing: a self-signed pair is generated there, as `docs/drivers/opcua-client` says (the stack itself
//! only does that for its own `pki/` folder, so a configured path used to fail with "Cannot read cert"). One of the
//! two missing is an error, never a replacement of the other: a key is not made to fit an existing certificate.

use std::path::Path;
use std::sync::Mutex;

use opcua::crypto::{CertificateStore, X509Data};
use opcua::types::{ApplicationDescription, UAString};

/// Two devices that name the same paths must not both generate.
static GENERATING: Mutex<()> = Mutex::new(());

/// Make sure `cert` and `key` exist: generate the pair when neither does.
pub fn ensure_keypair(cert: &str, key: &str, application_uri: &str) -> Result<(), String> {
    let _one_at_a_time = GENERATING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (c, k) = (Path::new(cert), Path::new(key));
    match (c.exists(), k.exists()) {
        (true, true) => Ok(()),
        (false, false) => {
            let app = ApplicationDescription {
                application_uri: UAString::from(application_uri),
                application_name: "opentag".into(),
                ..Default::default()
            };
            let data = X509Data::from(app);
            CertificateStore::create_certificate_and_key(&data, false, c, k)
                .map_err(|e| format!("cannot generate the client certificate {cert} and key {key}: {e}"))?;
            restrict(k);
            Ok(())
        }
        (true, false) => Err(format!("the private key {key} is missing while the certificate {cert} exists")),
        (false, true) => Err(format!("the certificate {cert} is missing while the private key {key} exists")),
    }
}

/// A private key is for its owner only.
fn restrict(key: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(key, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = key;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("opentag-ua-keys-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_missing_pair_is_generated_once_and_then_kept() {
        let d = scratch("gen");
        let (c, k) = (d.join("client/cert.der"), d.join("client/key.pem"));
        let (cs, ks) = (c.to_str().unwrap(), k.to_str().unwrap());
        ensure_keypair(cs, ks, "urn:opentag:test").unwrap();
        let (der, pem) = (std::fs::read(&c).unwrap(), std::fs::read(&k).unwrap());
        assert!(!der.is_empty() && pem.starts_with(b"-----BEGIN"));
        // the stack can read what was made
        assert!(CertificateStore::read_cert(&c).is_ok() && CertificateStore::read_pkey(&k).is_ok());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&k).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // a second call changes nothing
        ensure_keypair(cs, ks, "urn:opentag:test").unwrap();
        assert_eq!((std::fs::read(&c).unwrap(), std::fs::read(&k).unwrap()), (der, pem));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn half_a_pair_is_an_error_and_is_not_completed() {
        let d = scratch("half");
        std::fs::create_dir_all(&d).unwrap();
        let (c, k) = (d.join("cert.der"), d.join("key.pem"));
        std::fs::write(&c, b"x").unwrap();
        let e = ensure_keypair(c.to_str().unwrap(), k.to_str().unwrap(), "urn:t").unwrap_err();
        assert!(e.contains("private key") && e.contains("missing"), "{e}");
        assert!(!k.exists());
        std::fs::remove_file(&c).unwrap();
        std::fs::write(&k, b"x").unwrap();
        assert!(ensure_keypair(c.to_str().unwrap(), k.to_str().unwrap(), "urn:t").unwrap_err().contains("certificate"));
        assert!(!c.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
