//! Typed view of `Device.params` for snmp (docs/driver_params.md). Unknown keys are ignored; `null` means the default.
//!
//! **No secret is a parameter.** A community string, a user name and the passwords are read from environment
//! variables named in `community_env`, `username_env`, `auth_password_env` and `priv_password_env`; the plain keys
//! (`community`, `username`, `auth_password`, ...) are refused with the way to do it, as `opcua_client` does. Only the
//! names are in the project file; the values are read when the driver connects, never logged and never returned by the
//! API. A device with no `community_env` uses the community `public`, SNMP's well-known default, which is not a secret.

use serde_json::Value as Json;

use opentag_core::config::Device;
use opentag_core::params::Params;

use crate::names;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    V1,
    V2c,
    V3,
}

impl Version {
    pub fn as_str(&self) -> &'static str {
        match self {
            Version::V1 => "1",
            Version::V2c => "2c",
            Version::V3 => "3",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityLevel {
    NoAuthNoPriv,
    AuthNoPriv,
    AuthPriv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthProtocol {
    Md5,
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivProtocol {
    Des,
    Aes128,
    Aes192,
    Aes256,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyExtension {
    Reeder,
    Blumenthal,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SnmpParams {
    pub version: Version,
    /// The environment variable that holds the community (v1, v2c); `None` = `public`.
    pub community_env: Option<String>,
    /// The environment variables of the user name and the passwords (v3).
    pub username_env: Option<String>,
    pub auth_password_env: Option<String>,
    pub priv_password_env: Option<String>,
    pub security_level: SecurityLevel,
    pub auth_protocol: AuthProtocol,
    pub priv_protocol: PrivProtocol,
    pub key_extension: KeyExtension,
    /// The v3 context name; empty = the default context.
    pub context: String,
    /// OIDs in one GET.
    pub max_per_request: usize,
    /// GETBULK max-repetitions of a walk.
    pub bulk_repetitions: u32,
    /// Walk with GETBULK (v2c and v3); false = GETNEXT.
    pub use_bulk: bool,
    /// The most objects one browse reads from the device.
    pub max_walk: usize,
    /// Where a browse starts.
    pub browse_root: Vec<u32>,
    /// Receive notifications (v1 and v2c traps, informs) from this device on the push path (D-500). Off by default;
    /// no socket is opened for a device that does not ask.
    pub traps: bool,
    /// The UDP port of the listener (shared by every device that names the same address and port); 0 = a port of the
    /// operating system's choosing, one listener for this device alone (tests).
    pub trap_port: u16,
    /// The address the listener binds; `None` = the local address the operating system uses to reach the device.
    pub trap_bind: Option<std::net::IpAddr>,
    /// The environment variable that holds the community notifications from this device carry; `None` = the
    /// device's `community_env`, else `public`.
    pub trap_community_env: Option<String>,
}

/// The default port of the notification listener: 162 is the registered one but needs a privilege on Unix, and the
/// engine does not run as root (D-500).
pub const DEFAULT_TRAP_PORT: u16 = 1162;

/// `(key a project file must not hold, key that names the environment variable)`.
const SECRET_KEYS: [(&str, &str); 11] = [
    ("community", "community_env"),
    ("community_string", "community_env"),
    ("read_community", "community_env"),
    ("username", "username_env"),
    ("user", "username_env"),
    ("user_name", "username_env"),
    ("password", "auth_password_env"),
    ("auth_password", "auth_password_env"),
    ("auth_key", "auth_password_env"),
    ("priv_password", "priv_password_env"),
    ("privacy_password", "priv_password_env"),
];

/// An environment variable name: letters, digits and underscores, not starting with a digit.
fn env_name(p: &Params, key: &str) -> Result<Option<String>, String> {
    let Some(s) = p.text(key)? else { return Ok(None) };
    let ok = !s.starts_with(|c: char| c.is_ascii_digit()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    ok.then(|| Some(s.to_string())).ok_or_else(|| {
        p.bad(
            key,
            "expected the NAME of an environment variable (letters, digits and underscores), not the secret itself",
        )
    })
}

fn version_of(p: &Params) -> Result<Version, String> {
    let name = match p.get("version") {
        None => return Ok(Version::V2c),
        Some(Json::String(s)) => s.trim().to_ascii_lowercase(),
        Some(v) => v.to_string(),
    };
    match name.trim_start_matches('v') {
        "1" => Ok(Version::V1),
        "2" | "2c" => Ok(Version::V2c),
        "3" => Ok(Version::V3),
        _ => Err(p.bad("version", "must be 1, 2c or 3")),
    }
}

/// One of the names of the protocol, written with or without `-` and `_`.
fn named<T: Copy>(p: &Params, key: &str, names: &[(&str, T)], what: &str) -> Result<Option<T>, String> {
    let Some(s) = p.text(key)? else { return Ok(None) };
    let s = s.replace(['-', '_'], "");
    let found = names.iter().find(|(name, _)| name.eq_ignore_ascii_case(&s));
    found.map(|(_, value)| Some(*value)).ok_or_else(|| p.bad(key, what))
}

const LEVELS: [(&str, SecurityLevel); 6] = [
    ("noauthnopriv", SecurityLevel::NoAuthNoPriv),
    ("none", SecurityLevel::NoAuthNoPriv),
    ("authnopriv", SecurityLevel::AuthNoPriv),
    ("auth", SecurityLevel::AuthNoPriv),
    ("authpriv", SecurityLevel::AuthPriv),
    ("priv", SecurityLevel::AuthPriv),
];

const AUTH_PROTOCOLS: [(&str, AuthProtocol); 7] = [
    ("md5", AuthProtocol::Md5),
    ("sha", AuthProtocol::Sha1),
    ("sha1", AuthProtocol::Sha1),
    ("sha224", AuthProtocol::Sha224),
    ("sha256", AuthProtocol::Sha256),
    ("sha384", AuthProtocol::Sha384),
    ("sha512", AuthProtocol::Sha512),
];

const PRIV_PROTOCOLS: [(&str, PrivProtocol); 5] = [
    ("des", PrivProtocol::Des),
    ("aes", PrivProtocol::Aes128),
    ("aes128", PrivProtocol::Aes128),
    ("aes192", PrivProtocol::Aes192),
    ("aes256", PrivProtocol::Aes256),
];

impl SnmpParams {
    pub fn from_device(device: &Device) -> Result<Self, String> {
        let p = Params::new("snmp", &device.params);
        for (key, env_key) in SECRET_KEYS {
            if p.get(key).is_some() {
                return Err(format!(
                    "{}: snmp param '{key}' is not allowed: put the secret in an environment variable and name it in {env_key}",
                    device.id
                ));
            }
        }
        let browse_root = match p.text("browse_root")? {
            None => names::arcs_of("1.3.6.1.2.1").expect("a constant"),
            Some(s) => {
                let a = crate::address::parse_snmp_address(s).map_err(|e| p.bad("browse_root", e.message))?;
                if a.next {
                    return Err(p.bad("browse_root", "expected an OID, without next:"));
                }
                a.oid
            }
        };
        let trap_bind = p.text("trap_bind")?.filter(|s| !s.eq_ignore_ascii_case("auto")).map(|s| {
            s.parse().map_err(|_| p.bad("trap_bind", "expected an IP address (0.0.0.0 for every interface) or auto"))
        });
        let extensions = [("reeder", KeyExtension::Reeder), ("blumenthal", KeyExtension::Blumenthal)];
        let out = Self {
            version: version_of(&p)?,
            community_env: env_name(&p, "community_env")?,
            username_env: env_name(&p, "username_env")?,
            auth_password_env: env_name(&p, "auth_password_env")?,
            priv_password_env: env_name(&p, "priv_password_env")?,
            security_level: named(&p, "security_level", &LEVELS, "must be noAuthNoPriv, authNoPriv or authPriv")?
                .unwrap_or(SecurityLevel::AuthPriv),
            auth_protocol: named(
                &p,
                "auth_protocol",
                &AUTH_PROTOCOLS,
                "must be md5, sha, sha224, sha256, sha384 or sha512",
            )?
            .unwrap_or(AuthProtocol::Sha1),
            priv_protocol: named(&p, "priv_protocol", &PRIV_PROTOCOLS, "must be des, aes (aes128), aes192 or aes256")?
                .unwrap_or(PrivProtocol::Aes128),
            key_extension: p
                .choice("key_extension", &extensions, "must be reeder or blumenthal")?
                .unwrap_or(KeyExtension::Reeder),
            context: p.text("context")?.unwrap_or("").to_string(),
            max_per_request: p.int("max_per_request", 1..=60)?.unwrap_or(10),
            bulk_repetitions: p.int("bulk_repetitions", 1..=100)?.unwrap_or(10),
            use_bulk: p.flag("use_bulk", true)?,
            max_walk: p.int("max_walk", 100..=1_000_000)?.unwrap_or(20_000),
            browse_root,
            traps: p.flag("traps", false)?,
            trap_port: p.int("trap_port", 0..=u16::MAX)?.unwrap_or(DEFAULT_TRAP_PORT),
            trap_bind: trap_bind.transpose()?,
            trap_community_env: env_name(&p, "trap_community_env")?,
        };
        if out.traps && out.version == Version::V3 {
            return Err(format!(
                "{}: snmp param traps is not available with version 3 yet (receiving SNMPv3 notifications needs the USM of the receiving side, which this driver does not have): use version 1 or 2c for the notifications, or poll",
                device.id
            ));
        }
        if out.version == Version::V3 {
            if out.username_env.is_none() {
                return Err(format!("{}: snmp version 3 needs params.username_env (the name of the environment variable that holds the user name)", device.id));
            }
            if out.security_level != SecurityLevel::NoAuthNoPriv && out.auth_password_env.is_none() {
                return Err(format!(
                    "{}: snmp security_level {} needs params.auth_password_env",
                    device.id,
                    level_name(out.security_level)
                ));
            }
            if out.security_level == SecurityLevel::AuthPriv && out.priv_password_env.is_none() {
                return Err(format!("{}: snmp security_level authPriv needs params.priv_password_env", device.id));
            }
        } else if out.username_env.is_some() || out.auth_password_env.is_some() || out.priv_password_env.is_some() {
            return Err(format!("{}: snmp params username_env, auth_password_env and priv_password_env are for version 3; version {} uses community_env", device.id, out.version.as_str()));
        }
        Ok(out)
    }

    /// Walks may use GETBULK.
    pub fn bulk(&self) -> bool {
        self.use_bulk && self.version != Version::V1
    }
}

pub fn level_name(l: SecurityLevel) -> &'static str {
    match l {
        SecurityLevel::NoAuthNoPriv => "noAuthNoPriv",
        SecurityLevel::AuthNoPriv => "authNoPriv",
        SecurityLevel::AuthPriv => "authPriv",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn params(v: Json) -> Result<SnmpParams, String> {
        let mut d = Device::new("S/D", "S", "D", "snmp", "192.0.2.10", 161, vec![]);
        d.params = v.as_object().unwrap().clone();
        SnmpParams::from_device(&d)
    }

    #[test]
    fn defaults() {
        let p = params(json!({})).unwrap();
        assert_eq!((p.version, p.max_per_request, p.bulk_repetitions, p.use_bulk), (Version::V2c, 10, 10, true));
        assert_eq!((p.community_env, p.max_walk), (None, 20_000));
        assert_eq!(p.browse_root, vec![1, 3, 6, 1, 2, 1]);
        let p = params(json!({"version": null, "community_env": "", "max_per_request": null})).unwrap();
        assert_eq!((p.version, p.community_env), (Version::V2c, None));
        for (v, want) in
            [(json!(1), Version::V1), (json!("2c"), Version::V2c), (json!("v3"), Version::V3), (json!(2), Version::V2c)]
        {
            let mut j = json!({"version": v});
            if want == Version::V3 {
                j["username_env"] = json!("U");
                j["auth_password_env"] = json!("A");
                j["priv_password_env"] = json!("P");
            }
            assert_eq!(params(j).unwrap().version, want, "{v}");
        }
    }

    #[test]
    fn notification_params_default_to_off_and_to_a_port_that_needs_no_privilege() {
        let p = params(json!({})).unwrap();
        assert_eq!((p.traps, p.trap_port, p.trap_bind, p.trap_community_env), (false, 1162, None, None));
        let p =
            params(json!({"traps": true, "trap_port": 162, "trap_bind": "192.0.2.5", "trap_community_env": "TRAP_C"}))
                .unwrap();
        assert_eq!((p.traps, p.trap_port), (true, 162));
        assert_eq!(p.trap_bind, Some("192.0.2.5".parse().unwrap()));
        assert_eq!(p.trap_community_env.as_deref(), Some("TRAP_C"));
        assert_eq!(params(json!({"trap_bind": "auto"})).unwrap().trap_bind, None);
        assert_eq!(params(json!({"trap_port": 0})).unwrap().trap_port, 0);
        for bad in [
            json!({"trap_port": 70000}),
            json!({"trap_port": -1}),
            json!({"trap_bind": "everything"}),
            json!({"traps": "yes"}),
        ] {
            assert!(params(bad.clone()).is_err(), "{bad}");
        }
        let e = params(json!({"trap_community_env": "not a name"})).unwrap_err();
        assert!(e.contains("NAME of an environment variable"), "{e}");
    }

    #[test]
    fn notifications_with_version_3_are_refused_with_the_reason() {
        let e = params(json!({"version": 3, "traps": true, "username_env": "U", "security_level": "noAuthNoPriv"}))
            .unwrap_err();
        assert!(e.contains("traps is not available with version 3"), "{e}");
        assert!(params(json!({"version": 3, "username_env": "U", "security_level": "noAuthNoPriv"})).is_ok());
    }

    #[test]
    fn a_secret_in_the_project_file_is_refused() {
        for key in ["community", "username", "user", "password", "auth_password", "priv_password", "privacy_password"] {
            let e = params(json!({ key: "hunter2" })).unwrap_err();
            assert!(e.contains(&format!("'{key}' is not allowed")) && e.contains("_env"), "{key}: {e}");
            assert!(!e.contains("hunter2"), "the secret must not be echoed: {e}");
        }
        // an environment variable's name is checked, so a secret pasted there is refused too, without echoing it
        let e = params(json!({"community_env": "s3cret value!"})).unwrap_err();
        assert!(e.contains("NAME of an environment variable"), "{e}");
    }

    #[test]
    fn version_three_needs_what_its_level_needs() {
        let v3 = |extra: Json| {
            let mut j = json!({"version": 3});
            j.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            params(j)
        };
        assert!(v3(json!({})).unwrap_err().contains("username_env"));
        assert!(v3(json!({"username_env": "U"})).unwrap_err().contains("authPriv needs params.auth_password_env"));
        assert!(v3(json!({"username_env": "U", "auth_password_env": "A"})).unwrap_err().contains("priv_password_env"));
        let p = v3(json!({"username_env": "U", "security_level": "noAuthNoPriv"})).unwrap();
        assert_eq!(p.security_level, SecurityLevel::NoAuthNoPriv);
        let p = v3(json!({"username_env": "U", "auth_password_env": "A", "security_level": "authNoPriv", "auth_protocol": "SHA-256"})).unwrap();
        assert_eq!((p.security_level, p.auth_protocol), (SecurityLevel::AuthNoPriv, AuthProtocol::Sha256));
        assert!(params(json!({"username_env": "U"})).unwrap_err().contains("for version 3"));
        for bad in [
            json!({"security_level": "x"}),
            json!({"auth_protocol": "crc"}),
            json!({"priv_protocol": "rot13"}),
            json!({"key_extension": "x"}),
        ] {
            let mut j = json!({"version": 3, "username_env": "U", "auth_password_env": "A", "priv_password_env": "P"});
            j.as_object_mut().unwrap().extend(bad.as_object().unwrap().clone());
            assert!(params(j).unwrap_err().starts_with("snmp param"), "{bad}");
        }
    }

    #[test]
    fn ranges_and_the_browse_root() {
        for bad in [
            json!({"version": "4"}),
            json!({"max_per_request": 0}),
            json!({"max_per_request": 61}),
            json!({"bulk_repetitions": 101}),
            json!({"max_walk": 99}),
            json!({"use_bulk": "yes"}),
            json!({"browse_root": "next:1.3.6"}),
            json!({"browse_root": "x.y"}),
        ] {
            let e = params(bad.clone()).unwrap_err();
            assert!(e.starts_with("snmp param"), "{bad}: {e}");
        }
        assert_eq!(
            params(json!({"browse_root": "enterprises.8072"})).unwrap().browse_root,
            vec![1, 3, 6, 1, 4, 1, 8072]
        );
        assert!(!params(json!({"version": 1})).unwrap().bulk());
        assert!(params(json!({})).unwrap().bulk());
        assert!(!params(json!({"use_bulk": false})).unwrap().bulk());
    }
}
