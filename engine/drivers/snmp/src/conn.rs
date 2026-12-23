//! The one place the `snmp2` session is used, and the read-only gate: this module calls `get_many`, `getnext` and
//! `getbulk` of the session and nothing else. The crate also has `set`; `tests/read_only.rs` fails if any file of
//! this driver names it (ADR-0008, ADR-0004 section 5). Everything that comes back is copied out of the session's
//! buffer into [`Reply`], so no borrow outlives a call.
//!
//! UDP has no connection. A request that times out may still be answered later, and `snmp2` then matches that late
//! reply to the next request and fails it; so after a timeout or a mismatch the socket is thrown away and a fresh
//! one (and, for v3, a fresh engine discovery) is made before the next request.

use std::time::Duration;

use snmp2::v3::{Auth, AuthProtocol as WireAuth, Cipher, KeyExtension as WireExt, Security};
use snmp2::{AsyncSession, Error as SnmpError, Oid, Value};

use crate::params::{AuthProtocol, KeyExtension, PrivProtocol, SecurityLevel, SnmpParams, Version};
use crate::value::Raw;

/// The secrets of a device, read from the environment when the driver connects. Never logged.
pub struct Credentials {
    pub community: Vec<u8>,
    pub username: Vec<u8>,
    pub auth_password: Vec<u8>,
    pub priv_password: Vec<u8>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credentials(..)")
    }
}

/// One request.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Get(Vec<Vec<u32>>),
    GetNext(Vec<u32>),
    GetBulk { oid: Vec<u32>, max_repetitions: u32 },
}

/// The answer to a request: the PDU's error and the variable bindings, copied.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub error_status: u32,
    pub error_index: u32,
    pub varbinds: Vec<(Vec<u32>, Raw)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnError {
    /// No answer in time.
    Timeout,
    /// The socket is gone or could not be made.
    Lost(String),
    /// The agent refused our credentials or the security parameters do not match (v3).
    Auth(String),
    /// An answer that is not SNMP, or not the one asked for.
    Bad(String),
}

impl std::fmt::Display for ConnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnError::Timeout => f.write_str("no answer"),
            ConnError::Lost(e) | ConnError::Auth(e) | ConnError::Bad(e) => f.write_str(e),
        }
    }
}

fn map_error(e: SnmpError) -> ConnError {
    match e {
        SnmpError::Send | SnmpError::Receive => ConnError::Lost(e.to_string()),
        SnmpError::AuthFailure(_) | SnmpError::Crypto(_) => ConnError::Auth(e.to_string()),
        other => ConnError::Bad(other.to_string()),
    }
}

fn oid_of(arcs: &[u32]) -> Result<Oid<'static>, ConnError> {
    let wide: Vec<u64> = arcs.iter().map(|a| u64::from(*a)).collect();
    Oid::from(&wide).map_err(|_| ConnError::Bad(format!("{} is not an OID", crate::names::dotted(arcs))))
}

pub(crate) fn arcs_of(oid: &Oid<'_>) -> Vec<u32> {
    oid.iter().map(|it| it.filter_map(|a| u32::try_from(a).ok()).collect()).unwrap_or_default()
}

pub(crate) fn raw_of(v: Value<'_>) -> Raw {
    match v {
        Value::Boolean(b) => Raw::Boolean(b),
        Value::Null => Raw::Null,
        Value::Integer(i) => Raw::Integer(i),
        Value::OctetString(b) => Raw::Octets(b.to_vec()),
        Value::ObjectIdentifier(o) => Raw::Oid(arcs_of(&o)),
        Value::IpAddress(a) => Raw::IpAddress(a),
        Value::Counter32(n) => Raw::Counter32(n),
        Value::Unsigned32(n) => Raw::Gauge32(n),
        Value::Timeticks(n) => Raw::TimeTicks(n),
        Value::Opaque(b) => Raw::Opaque(b.to_vec()),
        Value::Counter64(n) => Raw::Counter64(n),
        Value::EndOfMibView => Raw::EndOfMibView,
        Value::NoSuchObject => Raw::NoSuchObject,
        Value::NoSuchInstance => Raw::NoSuchInstance,
        _ => Raw::Other,
    }
}

/// The reply in a datagram of SNMPv1 or v2c, for the frames captured from other agents. (A v3 message needs the
/// session's keys: it is read inside the session.)
pub fn parse_reply(datagram: &[u8]) -> Result<Reply, ConnError> {
    let pdu = snmp2::Pdu::from_bytes(datagram).map_err(map_error)?;
    Ok(Reply {
        error_status: pdu.error_status,
        error_index: pdu.error_index,
        varbinds: pdu.varbinds.map(|(name, value)| (arcs_of(&name), raw_of(value))).collect(),
    })
}

enum Kind {
    Community(Vec<u8>),
    V3(Box<Security>),
}

pub struct Conn {
    target: String,
    version: Version,
    kind: Kind,
    timeout: Duration,
    session: Option<AsyncSession>,
}

impl std::fmt::Debug for Conn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Conn({} v{})", self.target, self.version.as_str())
    }
}

fn security_of(p: &SnmpParams, c: &Credentials) -> Security {
    let auth_protocol = match p.auth_protocol {
        AuthProtocol::Md5 => WireAuth::Md5,
        AuthProtocol::Sha1 => WireAuth::Sha1,
        AuthProtocol::Sha224 => WireAuth::Sha224,
        AuthProtocol::Sha256 => WireAuth::Sha256,
        AuthProtocol::Sha384 => WireAuth::Sha384,
        AuthProtocol::Sha512 => WireAuth::Sha512,
    };
    let auth = match p.security_level {
        SecurityLevel::NoAuthNoPriv => Auth::NoAuthNoPriv,
        SecurityLevel::AuthNoPriv => Auth::AuthNoPriv,
        SecurityLevel::AuthPriv => Auth::AuthPriv {
            cipher: match p.priv_protocol {
                PrivProtocol::Des => Cipher::Des,
                PrivProtocol::Aes128 => Cipher::Aes128,
                PrivProtocol::Aes192 => Cipher::Aes192,
                PrivProtocol::Aes256 => Cipher::Aes256,
            },
            privacy_password: c.priv_password.clone(),
        },
    };
    let mut s = Security::new(&c.username, &c.auth_password)
        .with_auth(auth)
        .with_auth_protocol(auth_protocol)
        .with_key_extension_method(match p.key_extension {
            KeyExtension::Reeder => WireExt::Reeder,
            KeyExtension::Blumenthal => WireExt::Blumenthal,
        });
    if !p.context.is_empty() {
        s = s.with_context_name(&p.context);
    }
    s
}

impl Conn {
    /// Make the socket (and for v3 find the agent's engine). Nothing is sent for v1 and v2c.
    pub async fn open(
        host: &str,
        port: u16,
        p: &SnmpParams,
        c: &Credentials,
        timeout: Duration,
    ) -> Result<Self, ConnError> {
        let kind = match p.version {
            Version::V3 => Kind::V3(Box::new(security_of(p, c))),
            _ => Kind::Community(c.community.clone()),
        };
        let mut conn = Self { target: format!("{host}:{port}"), version: p.version, kind, timeout, session: None };
        conn.rebuild().await?;
        Ok(conn)
    }

    async fn rebuild(&mut self) -> Result<(), ConnError> {
        self.session = None;
        let target = self.target.as_str();
        let mut session = match (&self.kind, self.version) {
            (Kind::V3(sec), _) => AsyncSession::new_v3(target, 1, (**sec).clone()).await,
            (Kind::Community(c), Version::V1) => AsyncSession::new_v1(target, c, 1).await,
            (Kind::Community(c), _) => AsyncSession::new_v2c(target, c, 1).await,
        }
        .map_err(|e| ConnError::Lost(format!("cannot open a socket to {}: {e}", self.target)))?;
        if self.version == Version::V3 {
            match tokio::time::timeout(self.timeout, session.init()).await {
                Err(_) => return Err(ConnError::Timeout),
                Ok(Err(e)) => return Err(map_error(e)),
                Ok(Ok(())) => {}
            }
        }
        self.session = Some(session);
        Ok(())
    }

    async fn exec(session: &mut AsyncSession, op: &Op) -> Result<Reply, SnmpError> {
        let oid = |a: &[u32]| oid_of(a).map_err(|_| SnmpError::AsnParse);
        let pdu = match op {
            Op::Get(oids) => {
                let list = oids.iter().map(|o| oid(o)).collect::<Result<Vec<_>, _>>()?;
                let refs: Vec<&Oid<'_>> = list.iter().collect();
                session.get_many(&refs).await?
            }
            Op::GetNext(o) => session.getnext(&oid(o)?).await?,
            Op::GetBulk { oid: o, max_repetitions } => session.getbulk(&[&oid(o)?], 0, *max_repetitions).await?,
        };
        Ok(Reply {
            error_status: pdu.error_status,
            error_index: pdu.error_index,
            varbinds: pdu.varbinds.map(|(name, value)| (arcs_of(&name), raw_of(value))).collect(),
        })
    }

    /// One request, with the device's timeout. After a failure that leaves the socket in doubt the next request makes
    /// a fresh one.
    pub async fn request(&mut self, op: &Op) -> Result<Reply, ConnError> {
        if matches!(op, Op::GetBulk { .. }) && self.version == Version::V1 {
            return Err(ConnError::Bad("GETBULK does not exist in SNMPv1".into()));
        }
        if self.session.is_none() {
            self.rebuild().await?;
        }
        for attempt in 0..2 {
            let session = self.session.as_mut().expect("a session");
            let answer = tokio::time::timeout(self.timeout, Self::exec(session, op)).await;
            match answer {
                Err(_) => {
                    self.session = None;
                    return Err(ConnError::Timeout);
                }
                Ok(Ok(reply)) => return Ok(reply),
                // the agent's clock or boot count moved: the session has taken the new ones, ask again
                Ok(Err(SnmpError::AuthUpdated)) if attempt == 0 => continue,
                Ok(Err(e)) => {
                    if matches!(e, SnmpError::RequestIdMismatch | SnmpError::Send | SnmpError::Receive) {
                        self.session = None;
                        // A one-off socket error (on Windows a late datagram for a closed socket comes back as a
                        // connection reset on the next receive) is retried once on a fresh socket: reads are
                        // idempotent, and a real outage fails the second attempt too.
                        if attempt == 0 && matches!(e, SnmpError::Send | SnmpError::Receive) {
                            self.rebuild().await?;
                            continue;
                        }
                    }
                    return Err(map_error(e));
                }
            }
        }
        Err(ConnError::Bad("the security parameters keep changing".into()))
    }
}
