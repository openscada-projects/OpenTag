//! The driver against net-snmp's `snmpd`, an independent SNMP stack (D-361): v1, v2c and every v3 security level, typed
//! values, noSuchName / noSuchObject, GETNEXT, GETBULK walks, browse, wrong credentials. The agent is started here, on a
//! loopback port, with a configuration written to a temporary directory; the objects under 1.3.6.1.4.1.54321 come from a
//! `pass` script, so their types and values are known.
//!
//! Without `snmpd` on the machine the tests print that they are skipped and pass, unless `OPENTAG_REQUIRE_SNMPD` is set:
//! `.github/workflows/snmp-peer.yml` installs net-snmp and sets it, so the peer is never silently missing in CI.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::{BrowseRequest, Driver, DriverError};
use opentag_core::value::{Quality, TagValue, Value};
use opentag_driver_snmp::{EnvFn, SnmpDriver};
use serde_json::json;

const COMMUNITY: &str = "peer-community";

/// `(user, authentication, privacy)` of the v3 users in the agent's configuration.
const USERS: [(&str, &str, &str); 5] = [
    ("peernoauth", "", ""),
    ("peerauth", "SHA", ""),
    ("peerauthmd5", "MD5", ""),
    ("peerpriv", "SHA", "AES"),
    ("peerprivdes", "MD5", "DES"),
];
const AUTH_PASS: &str = "peer-auth-pass-1234";
const PRIV_PASS: &str = "peer-priv-pass-5678";

struct Peer {
    child: Child,
    port: u16,
    dir: PathBuf,
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn find(binary: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(["/usr/sbin", "/usr/local/sbin", "/usr/bin"].map(PathBuf::from))
        .map(|d| d.join(binary))
        .find(|p| p.is_file())
}

/// The agent's objects: one `oid|type|value` per line, sorted by OID (the `pass` script answers GETNEXT from the order).
fn data() -> Vec<(Vec<u32>, &'static str, String)> {
    let base = [1, 3, 6, 1, 4, 1, 54321];
    let at = |tail: &[u32]| -> Vec<u32> { base.iter().chain(tail).copied().collect() };
    let mut rows = vec![
        (at(&[1, 0]), "integer", "42".to_string()),
        (at(&[2, 0]), "gauge", "4000000000".to_string()),
        (at(&[3, 0]), "counter", "123456".to_string()),
        (at(&[4, 0]), "string", "21.5".to_string()),
        (at(&[5, 0]), "timeticks", "360000".to_string()),
        (at(&[6, 0]), "ipaddress", "192.0.2.7".to_string()),
        (at(&[7, 0]), "objectid", ".1.3.6.1.4.1.8072.3.2.10".to_string()),
        (at(&[8, 0]), "integer", "-7".to_string()),
        (at(&[9, 0]), "string", "Peer text".to_string()),
    ];
    for i in 1..=300u32 {
        rows.push((at(&[20, i]), "integer", i.to_string()));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

const AWK: &str = r#"
function gt(a, b,   x, y, n, m, i, xi, yi) {
  n = split(a, x, "."); m = split(b, y, ".")
  for (i = 1; i <= (n > m ? n : m); i++) {
    xi = (i <= n) ? x[i] + 0 : -1; yi = (i <= m) ? y[i] + 0 : -1
    if (xi > yi) return 1
    if (xi < yi) return 0
  }
  return 0
}
BEGIN { FS = "|"; sub(/^\./, "", req) }
{
  oid = $1
  if (mode == "-g" && oid == req) { print "." oid; print $2; print $3; exit }
  if (mode == "-n" && gt(oid, req)) { print "." oid; print $2; print $3; exit }
}
"#;

impl Peer {
    fn start() -> Option<Peer> {
        let Some(snmpd) = find("snmpd") else {
            assert!(
                std::env::var_os("OPENTAG_REQUIRE_SNMPD").is_none(),
                "OPENTAG_REQUIRE_SNMPD is set and snmpd is not installed"
            );
            eprintln!("skipped: net-snmp's snmpd is not installed");
            return None;
        };
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "opentag-snmpd-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(dir.join("persist")).unwrap();
        let rows: String = data()
            .iter()
            .map(|(o, t, v)| format!("{}|{t}|{v}\n", o.iter().map(u32::to_string).collect::<Vec<_>>().join(".")))
            .collect();
        std::fs::write(dir.join("data.txt"), rows).unwrap();
        std::fs::write(dir.join("pass.awk"), AWK).unwrap();
        std::fs::write(
            dir.join("pass.sh"),
            format!(
                "#!/bin/sh\nexec awk -v mode=\"$1\" -v req=\"$2\" -f '{0}/pass.awk' '{0}/data.txt'\n",
                dir.display()
            ),
        )
        .unwrap();
        let mut conf =
            format!("rocommunity {COMMUNITY} 127.0.0.1\nsysLocation Peer rack\nsysContact peer@example.invalid\n");
        for (user, auth, privacy) in USERS {
            conf.push_str(&format!("createUser {user}"));
            if !auth.is_empty() {
                conf.push_str(&format!(" {auth} \"{AUTH_PASS}\""));
            }
            if !privacy.is_empty() {
                conf.push_str(&format!(" {privacy} \"{PRIV_PASS}\""));
            }
            let level = match (auth.is_empty(), privacy.is_empty()) {
                (true, _) => "noauth",
                (false, true) => "auth",
                _ => "priv",
            };
            conf.push_str(&format!("\nrouser {user} {level}\n"));
        }
        conf.push_str(&format!("pass .1.3.6.1.4.1.54321 /bin/sh {}/pass.sh\n", dir.display()));
        std::fs::write(dir.join("snmpd.conf"), conf).unwrap();
        let port = {
            let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            s.local_addr().unwrap().port()
        };
        let child = Command::new(snmpd)
            .args(["-f", "-C", "-c"])
            .arg(dir.join("snmpd.conf"))
            .arg("-Lf")
            .arg(dir.join("snmpd.log"))
            .arg("-p")
            .arg(dir.join("snmpd.pid"))
            .arg(format!("udp:127.0.0.1:{port}"))
            .env("SNMP_PERSISTENT_DIR", dir.join("persist"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start snmpd");
        Some(Peer { child, port, dir })
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("snmpd.log")).unwrap_or_default()
    }
}

fn env() -> EnvFn {
    let mut m: HashMap<String, String> = HashMap::new();
    m.insert("PEER_COMMUNITY".into(), COMMUNITY.into());
    for (user, _, _) in USERS {
        m.insert(format!("PEER_USER_{}", user.to_uppercase()), user.into());
    }
    m.insert("PEER_AUTH".into(), AUTH_PASS.into());
    m.insert("PEER_PRIV".into(), PRIV_PASS.into());
    m.insert("PEER_WRONG".into(), "not-the-password-1".into());
    Arc::new(move |n| m.get(n).cloned())
}

fn device(port: u16, params: serde_json::Value) -> Device {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let name = format!("P{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let mut d = Device::new(&format!("PEER/{name}"), "PEER", &name, "snmp", "127.0.0.1", i64::from(port), vec![]);
    d.params = params.as_object().unwrap().clone();
    (d.scan_ms, d.min_scan_ms, d.timeout_ms) = (1000, 100, 3000);
    d
}

/// Connect, retrying while the agent starts.
async fn connect(peer: &Peer, params: serde_json::Value) -> SnmpDriver {
    let mut last = String::new();
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(15) {
        let mut d = SnmpDriver::with_env(&device(peer.port, params.clone()), env()).unwrap();
        match d.connect().await {
            Ok(()) => return d,
            Err(e) => last = e.to_string(),
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("no connection to snmpd with {params}: {last}\n{}", peer.log());
}

fn v2c() -> serde_json::Value {
    json!({"community_env": "PEER_COMMUNITY"})
}

fn v3(user: &str, level: &str, auth: &str, privacy: &str) -> serde_json::Value {
    json!({"version": 3, "username_env": format!("PEER_USER_{}", user.to_uppercase()), "security_level": level,
           "auth_protocol": auth, "auth_password_env": "PEER_AUTH", "priv_protocol": privacy, "priv_password_env": "PEER_PRIV"})
}

async fn read_all(d: &mut SnmpDriver, tags: &[Tag]) -> Result<HashMap<String, TagValue>, DriverError> {
    let refs: Vec<&Tag> = tags.iter().collect();
    let plan = d.plan(&refs);
    assert!(plan.invalid.is_empty(), "{:?}", plan.invalid);
    let mut out = HashMap::new();
    for b in &plan.blocks {
        out.extend(d.read(b.as_ref()).await?);
    }
    Ok(out)
}

fn typed_tags() -> Vec<Tag> {
    let b = "1.3.6.1.4.1.54321";
    vec![
        Tag::new("Int", &format!("{b}.1.0"), DType::Int32),
        Tag::new("Gauge", &format!("{b}.2.0"), DType::Uint32),
        Tag::new("Counter", &format!("{b}.3.0"), DType::Uint32),
        Tag::new("Float", &format!("{b}.4.0"), DType::Float32),
        Tag::new("Ticks", &format!("{b}.5.0"), DType::Uint32),
        Tag::new("Ip", &format!("{b}.6.0"), DType::String),
        Tag::new("Oid", &format!("{b}.7.0"), DType::String),
        Tag::new("Neg", &format!("{b}.8.0"), DType::Int16),
        Tag::new("Text", &format!("{b}.9.0"), DType::String),
        Tag::new("Location", "sysLocation.0", DType::String),
        Tag::new("Octets64", "next:ifHCInOctets", DType::Uint64),
        Tag::new("Missing", &format!("{b}.99.0"), DType::Int32),
        Tag::new("MissingInstance", &format!("{b}.1.7"), DType::Int32),
    ]
}

fn check_typed(m: &HashMap<String, TagValue>, version: &str) {
    let v = |n: &str| m[n].value.clone();
    assert_eq!(v("Int"), Some(Value::Int(42)), "{version}");
    assert_eq!(v("Gauge"), Some(Value::Int(4_000_000_000)));
    assert_eq!(v("Counter"), Some(Value::Int(123_456)));
    assert_eq!(v("Float"), Some(Value::Float(21.5)));
    assert_eq!(v("Ticks"), Some(Value::Int(360_000)));
    assert_eq!(v("Ip"), Some(Value::Str("192.0.2.7".into())));
    assert_eq!(v("Oid"), Some(Value::Str("1.3.6.1.4.1.8072.3.2.10".into())));
    assert_eq!(v("Neg"), Some(Value::Int(-7)));
    assert_eq!(v("Text"), Some(Value::Str("Peer text".into())));
    assert_eq!(v("Location"), Some(Value::Str("Peer rack".into())));
    for n in ["Int", "Gauge", "Counter", "Float", "Ticks", "Ip", "Oid", "Neg", "Text", "Location"] {
        assert_eq!(m[n].quality, Quality::Good, "{version} {n}");
    }
    assert_eq!(m["Missing"].quality, Quality::BadConfig, "{version}");
    assert_eq!(m["MissingInstance"].quality, Quality::BadConfig, "{version}");
}

#[tokio::test(flavor = "multi_thread")]
async fn v2c_reads_typed_values_from_snmpd() {
    let Some(peer) = Peer::start() else { return };
    let tags = typed_tags();
    let mut d = connect(&peer, v2c()).await;
    let m = read_all(&mut d, &tags).await.unwrap();
    check_typed(&m, "2c");
    // Counter64 comes from snmpd's own interface table (the loopback interface is always there)
    assert_eq!(m["Octets64"].quality, Quality::Good, "{:?}\n{}", m["Octets64"], peer.log());
}

#[tokio::test(flavor = "multi_thread")]
async fn v1_reads_typed_values_and_pins_no_such_name() {
    let Some(peer) = Peer::start() else { return };
    let mut tags = typed_tags();
    tags.retain(|t| t.name != "Octets64"); // Counter64 does not exist in SNMPv1
    let mut d = connect(&peer, json!({"version": 1, "community_env": "PEER_COMMUNITY"})).await;
    let m = read_all(&mut d, &tags).await.unwrap();
    check_typed(&m, "1");
}

#[tokio::test(flavor = "multi_thread")]
async fn v3_reads_at_every_security_level() {
    let Some(peer) = Peer::start() else { return };
    let tags = typed_tags();
    for (user, level, auth, privacy) in [
        ("peernoauth", "noAuthNoPriv", "sha", "aes"),
        ("peerauth", "authNoPriv", "sha", "aes"),
        ("peerauthmd5", "authNoPriv", "md5", "aes"),
        ("peerpriv", "authPriv", "sha", "aes"),
        ("peerprivdes", "authPriv", "md5", "des"),
    ] {
        let mut d = connect(&peer, v3(user, level, auth, privacy)).await;
        let m =
            read_all(&mut d, &tags).await.unwrap_or_else(|e| panic!("{level} {auth}/{privacy}: {e}\n{}", peer.log()));
        check_typed(&m, &format!("3 {level} {auth}/{privacy}"));
        // a second read: the session keeps its engine time and boots
        let again = read_all(&mut d, &tags).await.unwrap();
        assert_eq!(again["Int"].value, Some(Value::Int(42)));
        let id = d.identity().await;
        assert_eq!(id["location"], "Peer rack", "{level}");
        assert_eq!(id["snmp_version"], "3");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn v3_credentials_that_the_agent_refuses_fail_the_connect_without_echoing_a_secret() {
    let Some(peer) = Peer::start() else { return };
    // make sure it is up
    connect(&peer, v2c()).await;
    let cases = [
        (
            "a wrong authentication password",
            json!({"version": 3, "username_env": "PEER_USER_PEERAUTH", "security_level": "authNoPriv", "auth_password_env": "PEER_WRONG"}),
        ),
        (
            "a wrong privacy password",
            json!({"version": 3, "username_env": "PEER_USER_PEERPRIV", "security_level": "authPriv", "auth_password_env": "PEER_AUTH", "priv_password_env": "PEER_WRONG"}),
        ),
        (
            "a user the agent does not have",
            json!({"version": 3, "username_env": "PEER_COMMUNITY", "security_level": "authNoPriv", "auth_password_env": "PEER_AUTH"}),
        ),
        (
            "a level the user does not have",
            json!({"version": 3, "username_env": "PEER_USER_PEERNOAUTH", "security_level": "authNoPriv", "auth_password_env": "PEER_AUTH"}),
        ),
    ];
    for (what, params) in cases {
        let mut d = SnmpDriver::with_env(&device(peer.port, params), env()).unwrap();
        let e = d.connect().await.expect_err(what);
        assert!(matches!(e, DriverError::ConnectionLost(_)), "{what}: {e:?}");
        let text = e.to_string();
        for secret in [AUTH_PASS, PRIV_PASS, "not-the-password-1", COMMUNITY] {
            assert!(!text.contains(secret), "{what}: the message holds a secret: {text}");
        }
        assert!(!d.connected(), "{what}");
    }
    // a wrong community: no answer at all
    let mut d = SnmpDriver::with_env(&device(peer.port, json!({"community_env": "PEER_WRONG"})), env()).unwrap();
    let e = d.connect().await.unwrap_err().to_string();
    assert!(e.contains("no answer"), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn walks_agree_with_net_snmps_snmpwalk() {
    let Some(peer) = Peer::start() else { return };
    let root = [1, 3, 6, 1, 4, 1, 54321, 20];
    let mut bulk = connect(&peer, json!({"community_env": "PEER_COMMUNITY", "bulk_repetitions": 40})).await;
    let (a, truncated) = bulk.walk(&root, 10_000).await.unwrap();
    assert!(!truncated);
    assert_eq!(a.len(), 300);
    assert!(a.windows(2).all(|w| w[0].0 < w[1].0));
    let mut next = connect(&peer, json!({"community_env": "PEER_COMMUNITY", "use_bulk": false})).await;
    let (b, _) = next.walk(&root, 10_000).await.unwrap();
    assert_eq!(a, b);
    let mut v1 = connect(&peer, json!({"version": 1, "community_env": "PEER_COMMUNITY"})).await;
    let (c, _) = v1.walk(&root, 10_000).await.unwrap();
    assert_eq!(a, c);
    let mut v3 = connect(&peer, v3("peerpriv", "authPriv", "sha", "aes")).await;
    let (d, _) = v3.walk(&root, 10_000).await.unwrap();
    assert_eq!(a, d);
    // the same walk by the reference tool
    if let Some(snmpwalk) = find("snmpwalk") {
        let out = Command::new(snmpwalk)
            .args(["-v2c", "-c", COMMUNITY, "-On", &format!("127.0.0.1:{}", peer.port), ".1.3.6.1.4.1.54321.20"])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert_eq!(text.lines().count(), 300, "{text}");
        assert!(text.contains(".1.3.6.1.4.1.54321.20.300 = INTEGER: 300"));
    } else {
        eprintln!("snmpwalk is not installed: the comparison with it is skipped");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn browse_of_snmpd_names_the_system_group_and_the_pass_objects() {
    let Some(peer) = Peer::start() else { return };
    let mut d = connect(&peer, v2c()).await;
    let root = d.browse(&BrowseRequest::default()).await.unwrap();
    let names: Vec<&str> = root.nodes.iter().map(|n| n.name.as_str()).collect();
    assert!(names.contains(&"system") && names.contains(&"interfaces"), "{names:?}");
    let sys = d.browse(&BrowseRequest { parent: Some("1.3.6.1.2.1.1".into()), depth: 1, limit: 100 }).await.unwrap();
    let tag = |n: &str| {
        sys.nodes
            .iter()
            .find(|x| x.name == n)
            .unwrap_or_else(|| panic!("{n} in {:?}", sys.nodes.iter().map(|x| &x.name).collect::<Vec<_>>()))
            .clone()
    };
    assert_eq!(
        (tag("sysLocation").dtype.as_deref(), tag("sysLocation").address.as_deref()),
        (Some("string"), Some("1.3.6.1.2.1.1.6.0"))
    );
    assert_eq!(tag("sysUpTime").dtype.as_deref(), Some("uint32"));
    assert_eq!(tag("sysLocation").description.as_deref(), Some("OCTET STRING: Peer rack"));
    let own =
        d.browse(&BrowseRequest { parent: Some("1.3.6.1.4.1.54321".into()), depth: 3, limit: 1000 }).await.unwrap();
    let folder_20 = own.nodes.iter().find(|n| n.id == "1.3.6.1.4.1.54321.20").expect("the table folder");
    assert!(folder_20.has_children);
    assert_eq!(own.nodes.iter().filter(|n| n.parent.as_deref() == Some("1.3.6.1.4.1.54321.20")).count(), 300);
    let scalar = own.nodes.iter().find(|n| n.address.as_deref() == Some("1.3.6.1.4.1.54321.4.0")).unwrap();
    assert_eq!(scalar.dtype.as_deref(), Some("string"));
    assert_eq!(scalar.name, "enterprises_54321_4");
}

/// Notifications from net-snmp's own `snmptrap` and `snmpinform` (D-500): a v1 trap, a v2c trap and a v2c inform reach the
/// driver's tags, and `snmpinform`, which waits for the acknowledgement and fails without it, is the independent check that
/// the Response is one a real manager would accept. The poll side is `snmpd`; localhost only.
#[tokio::test(flavor = "multi_thread")]
async fn net_snmp_traps_and_informs_reach_the_tags() {
    use opentag_core::driver::{SubscribeGroup, SubscribeRequest};
    use opentag_core::push::PushQueue;
    let (Some(trap_tool), Some(inform_tool)) = (find("snmptrap"), find("snmpinform")) else {
        assert!(
            std::env::var_os("OPENTAG_REQUIRE_SNMPD").is_none(),
            "OPENTAG_REQUIRE_SNMPD is set and snmptrap/snmpinform are not installed (apt package snmp)"
        );
        eprintln!("skipped: net-snmp's snmptrap and snmpinform are not installed");
        return;
    };
    let Some(peer) = Peer::start() else { return };
    let tags = vec![
        Tag::new("Int", "1.3.6.1.4.1.54321.1.0", DType::Int32),
        Tag::new("Text", "1.3.6.1.4.1.54321.9.0", DType::String),
        Tag::new("Last", "trap.last_oid", DType::String),
        Tag::new("Count", "trap.count", DType::Uint32),
    ];
    let mut params = v2c();
    let p = params.as_object_mut().unwrap();
    p.insert("traps".into(), json!(true));
    p.insert("trap_port".into(), json!(0));
    p.insert("trap_bind".into(), json!("127.0.0.1"));
    p.insert("trap_community_env".into(), json!("PEER_TRAP_COMMUNITY"));
    let mut dev = device(peer.port, params);
    dev.tags = tags;
    let env_fn: EnvFn = {
        let base = env();
        Arc::new(move |n| if n == "PEER_TRAP_COMMUNITY" { Some("peer-trap".into()) } else { base(n) })
    };
    let mut d = SnmpDriver::with_env(&dev, env_fn).unwrap();
    let started = Instant::now();
    while d.connect().await.is_err() {
        assert!(started.elapsed() < Duration::from_secs(15), "no connection to snmpd\n{}", peer.log());
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let refs: Vec<&Tag> = dev.tags.iter().collect();
    let plan = d.plan(&refs);
    let blocks = plan.blocks.iter().filter(|b| b.subscribed()).cloned().collect();
    let queue = PushQueue::new(1024);
    let request = SubscribeRequest { groups: vec![SubscribeGroup { rate_ms: 60_000, blocks }] };
    let out = d.subscribe(&request, queue.open()).await.unwrap();
    assert!(out.refused.is_empty(), "{:?}", out.refused);
    let target = format!("127.0.0.1:{}", d.trap_addr().expect("a listener").port());
    let run = |tool: &PathBuf, args: &[&str]| {
        let out = Command::new(tool).args(["-c", "peer-trap"]).args(args).output().expect("net-snmp tool");
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let updates = |n: usize| {
        let queue = queue.clone();
        async move {
            let mut got: Vec<(String, TagValue)> = Vec::new();
            let t0 = Instant::now();
            while got.len() < n {
                got.extend(queue.take().into_iter().map(|u| (u.tag, u.value)));
                assert!(t0.elapsed() < Duration::from_secs(10), "waited for {n} updates, have {got:?}");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            got.into_iter().collect::<HashMap<_, _>>()
        }
    };
    updates(1).await; // the count at 0
                      // v1: enterprise-specific trap 17 with an INTEGER and a string
    let (ok, err) = run(
        &trap_tool,
        &[
            "-v1",
            &target,
            "1.3.6.1.4.1.54321",
            "192.0.2.7",
            "6",
            "17",
            "360000",
            "1.3.6.1.4.1.54321.1.0",
            "i",
            "42",
            "1.3.6.1.4.1.54321.9.0",
            "s",
            "Peer text",
        ],
    );
    assert!(ok, "snmptrap -v1: {err}");
    let got = updates(4).await;
    assert_eq!(got["Int"].value, Some(Value::Int(42)));
    assert_eq!(got["Text"].value, Some(Value::Str("Peer text".into())));
    assert_eq!(got["Last"].value, Some(Value::Str("1.3.6.1.4.1.54321.0.17".into())));
    // v2c trap
    let (ok, err) =
        run(&trap_tool, &["-v2c", &target, "5000", "1.3.6.1.4.1.54321.0.1", "1.3.6.1.4.1.54321.1.0", "i", "-7"]);
    assert!(ok, "snmptrap -v2c: {err}");
    let got = updates(3).await;
    assert_eq!((got["Int"].value.clone(), got["Count"].value.clone()), (Some(Value::Int(-7)), Some(Value::Int(2))));
    // v2c inform: the tool exits 0 only when the manager's Response came back
    let (ok, err) =
        run(&inform_tool, &["-v2c", &target, "5000", "1.3.6.1.4.1.54321.0.2", "1.3.6.1.4.1.54321.1.0", "i", "43"]);
    assert!(ok, "snmpinform got no acknowledgement: {err}");
    let got = updates(3).await;
    assert_eq!(got["Int"].value, Some(Value::Int(43)));
    assert_eq!(got["Count"].value, Some(Value::Int(3)), "applied once");
    // the wrong community gets no acknowledgement: the tool times out (one try, one second)
    let wrong = Command::new(&inform_tool)
        .args(["-v2c", "-c", "guess", "-r", "0", "-t", "1", &target, "5000", "1.3.6.1.4.1.54321.0.2"])
        .output()
        .expect("snmpinform");
    assert!(!wrong.status.success(), "an inform with the wrong community must not be acknowledged");
    assert!(queue.take().is_empty());
    d.close().await;
}
