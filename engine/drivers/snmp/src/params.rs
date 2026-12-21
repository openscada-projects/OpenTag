//! Typed view of `Device.params` for snmp (docs/driver_params.md). Unknown keys are ignored; `null` means the default.
//!
//! **No secret is a parameter.** A community string, a user name and the passwords are read from environment
//! variables named in `community_env`, `username_env`, `auth_password_env` and `priv_password_env`; the plain keys
//! (`community`, `username`, `auth_password`, ...) are refused with the way to do it, as `opcua_client` does. Only the
//! names are in the project file; the values are read when the driver connects, never logged and never returned by the
//! API. A device with no `community_env` uses the community `public`, SNMP's well-known default, which is not a secret.

use serde_json::{Map, Value as Json};

use opentag_core::config::Device;
use opentag_core::pyfmt::py_repr_json;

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

fn get<'a>(p: &'a Map<String, Json>, key: &str) -> Option<&'a Json> {
    p.get(key).filter(|v| !v.is_null())
}

fn bad(key: &str, v: &Json, what: &str) -> String {
    format!("snmp param {key}={}: {what}", py_repr_json(v))
}

fn int(p: &Map<String, Json>, key: &str, lo: i64, hi: i64) -> Result<Option<i64>, String> {
    match get(p, key) {
        None => Ok(None),
        Some(v) => match v.as_i64() {
            Some(n) if (lo..=hi).contains(&n) => Ok(Some(n)),
            Some(_) => Err(bad(key, v, &format!("must be {lo}..{hi}"))),
            None => Err(bad(key, v, "expected an integer")),
        },
    }
}

fn boolean(p: &Map<String, Json>, key: &str, default: bool) -> Result<bool, String> {
    match get(p, key) {
        None => Ok(default),
        Some(Json::Bool(b)) => Ok(*b),
        Some(Json::Number(n)) if n.as_i64() == Some(0) || n.as_i64() == Some(1) => Ok(n.as_i64() == Some(1)),
        Some(v) => Err(bad(key, v, "expected true or false")),
    }
}

/// Text; an empty string means the default.
fn text<'a>(p: &'a Map<String, Json>, key: &str) -> Result<Option<&'a str>, String> {
    match get(p, key) {
        None => Ok(None),
        Some(Json::String(s)) => Ok(Some(s.trim()).filter(|s| !s.is_empty())),
        Some(v) => Err(bad(key, v, "expected text")),
    }
}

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
fn env_name(p: &Map<String, Json>, key: &str) -> Result<Option<String>, String> {
    let Some(s) = text(p, key)? else { return Ok(None) };
    let ok = !s.starts_with(|c: char| c.is_ascii_digit()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if ok {
        Ok(Some(s.to_string()))
    } else {
        Err(bad(
            key,
            &Json::from(s),
            "expected the NAME of an environment variable (letters, digits and underscores), not the secret itself",
        ))
    }
}

fn version_of(p: &Map<String, Json>) -> Result<Version, String> {
    match get(p, "version") {
        None => Ok(Version::V2c),
        Some(v) => {
            let s = match v {
                Json::String(s) => s.trim().to_ascii_lowercase(),
                Json::Number(n) => n.to_string(),
                _ => String::new(),
            };
            match s.trim_start_matches('v') {
                "1" => Ok(Version::V1),
                "2" | "2c" => Ok(Version::V2c),
                "3" => Ok(Version::V3),
                _ => Err(bad("version", v, "must be 1, 2c or 3")),
            }
        }
    }
}

fn level_of(s: Option<&str>) -> Result<SecurityLevel, String> {
    let Some(s) = s else { return Ok(SecurityLevel::AuthPriv) };
    match s.to_ascii_lowercase().replace(['-', '_'], "").as_str() {
        "noauthnopriv" | "none" => Ok(SecurityLevel::NoAuthNoPriv),
        "authnopriv" | "auth" => Ok(SecurityLevel::AuthNoPriv),
        "authpriv" | "priv" => Ok(SecurityLevel::AuthPriv),
        _ => Err(bad("security_level", &Json::from(s), "must be noAuthNoPriv, authNoPriv or authPriv")),
    }
}

fn auth_of(s: Option<&str>) -> Result<AuthProtocol, String> {
    let Some(s) = s else { return Ok(AuthProtocol::Sha1) };
    match s.to_ascii_lowercase().replace(['-', '_'], "").as_str() {
        "md5" => Ok(AuthProtocol::Md5),
        "sha" | "sha1" => Ok(AuthProtocol::Sha1),
        "sha224" => Ok(AuthProtocol::Sha224),
        "sha256" => Ok(AuthProtocol::Sha256),
        "sha384" => Ok(AuthProtocol::Sha384),
        "sha512" => Ok(AuthProtocol::Sha512),
        _ => Err(bad("auth_protocol", &Json::from(s), "must be md5, sha, sha224, sha256, sha384 or sha512")),
    }
}

fn priv_of(s: Option<&str>) -> Result<PrivProtocol, String> {
    let Some(s) = s else { return Ok(PrivProtocol::Aes128) };
    match s.to_ascii_lowercase().replace(['-', '_'], "").as_str() {
        "des" => Ok(PrivProtocol::Des),
        "aes" | "aes128" => Ok(PrivProtocol::Aes128),
        "aes192" => Ok(PrivProtocol::Aes192),
        "aes256" => Ok(PrivProtocol::Aes256),
        _ => Err(bad("priv_protocol", &Json::from(s), "must be des, aes (aes128), aes192 or aes256")),
    }
}

impl SnmpParams {
    pub fn from_device(device: &Device) -> Result<Self, String> {
        let p = &device.params;
        for (key, env_key) in SECRET_KEYS {
            if get(p, key).is_some() {
                return Err(format!(
                    "{}: snmp param '{key}' is not allowed: put the secret in an environment variable and name it in {env_key}",
                    device.id
                ));
            }
        }
        let version = version_of(p)?;
        let security_level = level_of(text(p, "security_level")?)?;
        let key_extension = match text(p, "key_extension")? {
            None => KeyExtension::Reeder,
            Some(s) if s.eq_ignore_ascii_case("reeder") => KeyExtension::Reeder,
            Some(s) if s.eq_ignore_ascii_case("blumenthal") => KeyExtension::Blumenthal,
            Some(s) => return Err(bad("key_extension", &Json::from(s), "must be reeder or blumenthal")),
        };
        let browse_root = match text(p, "browse_root")? {
            None => names::arcs_of("1.3.6.1.2.1").expect("a constant"),
            Some(s) => {
                let a = crate::address::parse_snmp_address(s)
                    .map_err(|e| bad("browse_root", &Json::from(s), &e.message))?;
                if a.next {
                    return Err(bad("browse_root", &Json::from(s), "expected an OID, without next:"));
                }
                a.oid
            }
        };
        let out = Self {
            version,
            community_env: env_name(p, "community_env")?,
            username_env: env_name(p, "username_env")?,
            auth_password_env: env_name(p, "auth_password_env")?,
            priv_password_env: env_name(p, "priv_password_env")?,
            security_level,
            auth_protocol: auth_of(text(p, "auth_protocol")?)?,
            priv_protocol: priv_of(text(p, "priv_protocol")?)?,
            key_extension,
            context: text(p, "context")?.unwrap_or("").to_string(),
            max_per_request: int(p, "max_per_request", 1, 60)?.unwrap_or(10) as usize,
            bulk_repetitions: int(p, "bulk_repetitions", 1, 100)?.unwrap_or(10) as u32,
            use_bulk: boolean(p, "use_bulk", true)?,
            max_walk: int(p, "max_walk", 100, 1_000_000)?.unwrap_or(20_000) as usize,
            browse_root,
            traps: boolean(p, "traps", false)?,
            trap_port: int(p, "trap_port", 0, 65_535)?.map_or(DEFAULT_TRAP_PORT, |n| n as u16),
            trap_bind: match text(p, "trap_bind")? {
                None => None,
                Some(s) if s.eq_ignore_ascii_case("auto") => None,
                Some(s) => Some(s.parse::<std::net::IpAddr>().map_err(|_| {
                    bad("trap_bind", &Json::from(s), "expected an IP address (0.0.0.0 for every interface) or auto")
                })?),
            },
            trap_community_env: env_name(p, "trap_community_env")?,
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
