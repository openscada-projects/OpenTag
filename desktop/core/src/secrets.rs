//! Where the passwords are kept: never in a file of the app.

use std::collections::HashMap;
use std::sync::Mutex;

use opentag_shared::sync::lock;

/// Passwords by the id of their engine. Every call may take long: the keychain may ask the person to unlock it.
pub trait Secrets: Send + Sync {
    fn get(&self, id: &str) -> Result<Option<String>, String>;
    fn set(&self, id: &str, secret: &str) -> Result<(), String>;
    /// It is no error when there is none.
    fn delete(&self, id: &str) -> Result<(), String>;
}

/// The keychain of the operating system: the Secret Service on Linux, the Credential Manager on Windows.
#[cfg(feature = "keychain")]
pub struct Keychain;

#[cfg(feature = "keychain")]
impl Keychain {
    fn entry(id: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(crate::IDENTIFIER, id).map_err(|e| e.to_string())
    }
}

#[cfg(feature = "keychain")]
impl Secrets for Keychain {
    fn get(&self, id: &str) -> Result<Option<String>, String> {
        match Self::entry(id)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn set(&self, id: &str, secret: &str) -> Result<(), String> {
        Self::entry(id)?.set_password(secret).map_err(|e| e.to_string())
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        match Self::entry(id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Passwords that are gone when the app ends: for its tests and its self-test, which leave the keychain alone.
#[derive(Default)]
pub struct Memory(Mutex<HashMap<String, String>>);

impl Secrets for Memory {
    fn get(&self, id: &str) -> Result<Option<String>, String> {
        Ok(lock(&self.0).get(id).cloned())
    }

    fn set(&self, id: &str, secret: &str) -> Result<(), String> {
        lock(&self.0).insert(id.to_owned(), secret.to_owned());
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        lock(&self.0).remove(id);
        Ok(())
    }
}
