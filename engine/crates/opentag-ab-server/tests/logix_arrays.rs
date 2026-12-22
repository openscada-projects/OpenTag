//! The `ab_logix` driver reading multi-dimensional arrays from libplctag's `ab_server` in ControlLogix mode (D-509).
//!
//! What this is, and is not. `ab_server` is a Logix simulator written by the author of libplctag, not by this project, and
//! the `ab_logix` driver is a native CIP client that shares no code with libplctag, so the server's idea of where
//! `Grid[r,c]` lives is not the driver's. It can define arrays of up to three dimensions (`--tag=Grid:DINT[3,4]`) and
//! computes the element of an index path as `i0 * d1 + i1` (`i0 * d1 * d2 + i1 * d2 + i2` for three): the last index
//! varies fastest (`src/tools/ab_server/cip.c`, `calculate_request_start_and_end_offsets`).
//!
//! The values are put in by libplctag's CLIENT, writing each element by its index path (`Grid[1,2]`), a client that is
//! used against real controllers. So the test says: an element that an independent client addressed as `[r,c]` is found
//! by the driver at row r, column c of a block read, and by the driver's own `Grid[r,c]` read, and a sub-range that starts
//! at `Grid[1,0]` continues in the order of the server's memory.
//!
//! It is NOT independent of libplctag's reading of the CIP specification (`ab_server` and the libplctag client come
//! from the same author), and it is not a controller. Whether a Rockwell controller stores a multi-dimensional array
//! last-index-fastest is established by Rockwell's documentation and by libplctag's use on real controllers; it has not
//! been looked at here (see D-509 and `docs/drivers/field-validation.md`).
//!
//! `ab_server` answers neither a List Identity nor the tag-list upload (Get Instance Attribute List on the Symbol class),
//! and the driver needs both to connect. A small front in this file answers those two, and only those: it forwards every
//! other frame to `ab_server` untouched (but for the sender context of RegisterSession, which `ab_server` insists on
//! being zero) and every reply back untouched, so the data, the element addressing and the
//! multi-service batching that is tested are `ab_server`'s. What the front says (the names, element types and
//! dimensions of the four tags) is metadata, the same four tags the server was started with.
//!
//! The values are seeded with libplctag's write calls, declared here in a test of the simulator crate only. The engine
//! crates cannot do that: `opentag-plctag-sys` declares no write function and its test scans the engine sources.

use std::ffi::CString;
use std::os::raw::{c_char, c_int};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::Driver;
use opentag_core::value::{Quality, TagValue, Value};
use opentag_driver_ab_logix::AbLogixDriver;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

// links libplctag (the seeding client below) into this test binary
#[allow(unused_extern_crates)]
extern crate opentag_plctag_sys;

extern "C" {
    fn plc_tag_create(attrib_str: *const c_char, timeout: c_int) -> i32;
    fn plc_tag_destroy(tag: i32) -> c_int;
    fn plc_tag_write(tag: i32, timeout: c_int) -> c_int;
    fn plc_tag_set_int32(tag: i32, offset: c_int, v: i32) -> c_int;
    fn plc_tag_set_int64(tag: i32, offset: c_int, v: i64) -> c_int;
}

struct Sim(Child);

impl Drop for Sim {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn try_start(port: u16, wait: Duration) -> Result<Sim, String> {
    let log = std::env::temp_dir().join(format!("opentag-ab-server-logix-{}-{port}.log", std::process::id()));
    let out = std::fs::File::create(&log).map_err(|e| format!("log file: {e}"))?;
    let err = out.try_clone().map_err(|e| format!("log file: {e}"))?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_opentag-ab-server"))
        .args([
            "--plc=ControlLogix".to_string(),
            "--path=1,0".into(),
            format!("--port={port}"),
            "--tag=Grid:DINT[3,4]".into(),
            "--tag=Cube:DINT[2,3,4]".into(),
            "--tag=Line:DINT[12]".into(),
            "--tag=Stamp:LINT[2]".into(),
        ])
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .map_err(|e| format!("spawn: {e}"))?;
    let deadline = std::time::Instant::now() + wait;
    let result = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break Err(format!("exited early with {status}"));
        }
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            let _ = std::fs::remove_file(&log);
            return Ok(Sim(child));
        }
        if std::time::Instant::now() >= deadline {
            break Err(format!("not listening on port {port} after {wait:?}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let _ = child.kill();
    let _ = child.wait();
    let output = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_file(&log);
    result.map_err(|e| format!("{e}; output: {:?}", output.trim()))
}

fn start() -> (u16, Sim) {
    let mut failures = Vec::new();
    for attempt in 1..=5u64 {
        let port = free_port();
        match try_start(port, Duration::from_secs(20)) {
            Ok(sim) => return (port, sim),
            Err(e) => failures.push(format!("attempt {attempt}: {e}")),
        }
        std::thread::sleep(Duration::from_millis(300 * attempt));
    }
    panic!("ab_server did not start:\n{}", failures.join("\n"));
}

/// One element, written by libplctag's client with the index path in its name (`Grid[1,2]`).
fn seed_dint(port: u16, name: &str, v: i32) {
    let attr = CString::new(format!(
        "protocol=ab-eip&gateway=127.0.0.1:{port}&path=1,0&plc=controllogix&name={name}&elem_count=1&elem_size=4"
    ))
    .unwrap();
    unsafe {
        let t = plc_tag_create(attr.as_ptr(), 3000);
        assert!(t >= 0, "seed create {name}: {t}");
        assert_eq!(plc_tag_set_int32(t, 0, v), 0);
        assert_eq!(plc_tag_write(t, 3000), 0, "seed write {name}");
        plc_tag_destroy(t);
    }
}

fn seed_lint(port: u16, name: &str, v: i64) {
    let attr = CString::new(format!(
        "protocol=ab-eip&gateway=127.0.0.1:{port}&path=1,0&plc=controllogix&name={name}&elem_count=1&elem_size=8"
    ))
    .unwrap();
    unsafe {
        let t = plc_tag_create(attr.as_ptr(), 3000);
        assert!(t >= 0, "seed create {name}: {t}");
        assert_eq!(plc_tag_set_int64(t, 0, v), 0);
        assert_eq!(plc_tag_write(t, 3000), 0, "seed write {name}");
        plc_tag_destroy(t);
    }
}

/// The tags the server was started with, as the upload lists them: name, CIP type code, dimensions.
const SYMBOLS: [(&str, u8, &[u32]); 4] =
    [("Grid", 0xC4, &[3, 4]), ("Cube", 0xC4, &[2, 3, 4]), ("Line", 0xC4, &[12]), ("Stamp", 0xC5, &[2])];

fn list_identity_body() -> Vec<u8> {
    let name = b"1756-L83E/B";
    let mut item = Vec::new();
    item.extend(1u16.to_le_bytes()); // encapsulation protocol version
    item.extend([0, 2, 0xAF, 0x12, 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]); // socket address
    item.extend(1u16.to_le_bytes()); // vendor: Rockwell Automation/Allen-Bradley
    item.extend(0x0Eu16.to_le_bytes()); // device type: programmable logic controller
    item.extend(0x0089u16.to_le_bytes()); // product code
    item.extend([32, 11]); // revision
    item.extend(0x0030u16.to_le_bytes()); // status
    item.extend(0x00A1_B2C3u32.to_le_bytes()); // serial number
    item.push(name.len() as u8);
    item.extend(name);
    item.push(3); // state
    let mut body = Vec::new();
    body.extend(1u16.to_le_bytes());
    body.extend(0x000Cu16.to_le_bytes());
    body.extend((item.len() as u16).to_le_bytes());
    body.extend(item);
    body
}

/// The reply to Get Instance Attribute List on the Symbol class: every symbol from the instance asked for, as a
/// controller lists them (instance, name, type word with the number of dimensions in bits 13 and 14, three addresses,
/// the three dimensions, External Access).
fn upload_reply(cip: &[u8]) -> Vec<u8> {
    let path_len = usize::from(cip[1]) * 2;
    let path = &cip[2..2 + path_len];
    let from = match path.get(2..) {
        Some([0x24, i, ..]) => u32::from(*i),
        Some([0x25, _, lo, hi, ..]) => u32::from(u16::from_le_bytes([*lo, *hi])),
        _ => 0,
    };
    let mut out = vec![0x55 | 0x80, 0, 0, 0];
    for (i, (name, code, dims)) in SYMBOLS.iter().enumerate() {
        let instance = i as u32 + 1;
        if instance < from || path.first() == Some(&0x91) {
            continue;
        }
        out.extend(instance.to_le_bytes());
        out.extend((name.len() as u16).to_le_bytes());
        out.extend(name.as_bytes());
        out.extend((u16::from(*code) | ((dims.len() as u16) << 13)).to_le_bytes());
        out.extend([0; 12]);
        for d in 0..3 {
            out.extend(dims.get(d).copied().unwrap_or(0).to_le_bytes());
        }
        out.push(0);
    }
    out
}

/// The CIP request of a connected frame (SendUnitData): the sequence count and the bytes after it.
fn connected_cip(body: &[u8]) -> Option<([u8; 2], &[u8])> {
    let mut at = 8;
    while at + 4 <= body.len() {
        let kind = u16::from_le_bytes([body[at], body[at + 1]]);
        let n = usize::from(u16::from_le_bytes([body[at + 2], body[at + 3]]));
        let item = body.get(at + 4..at + 4 + n)?;
        if kind == 0x00B1 && item.len() > 2 {
            return Some(([item[0], item[1]], &item[2..]));
        }
        at += 4 + n;
    }
    None
}

async fn serve_front(client: TcpStream, server_port: u16) {
    let Ok(server) = TcpStream::connect(("127.0.0.1", server_port)).await else { return };
    let (mut from_client, to_client) = client.into_split();
    let (mut from_server, mut to_server) = server.into_split();
    let to_client = Arc::new(tokio::sync::Mutex::new(to_client));
    let back = to_client.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 8192];
        while let Ok(n) = from_server.read(&mut buf).await {
            if n == 0 || back.lock().await.write_all(&buf[..n]).await.is_err() {
                break;
            }
        }
    });
    loop {
        let mut head = [0u8; 24];
        if from_client.read_exact(&mut head).await.is_err() {
            return;
        }
        let command = u16::from_le_bytes([head[0], head[1]]);
        let mut body = vec![0u8; usize::from(u16::from_le_bytes([head[2], head[3]]))];
        if from_client.read_exact(&mut body).await.is_err() {
            return;
        }
        let answer = match command {
            0x0063 => Some(list_identity_body()),
            0x0070 => connected_cip(&body).filter(|(_, cip)| cip[0] == 0x55).map(|(seq, cip)| {
                let reply = upload_reply(cip);
                let mut out = vec![0, 0, 0, 0, 0, 0, 2, 0];
                out.extend([0xA1, 0, 4, 0, 0x11, 0x22, 0x33, 0x44]);
                out.extend([0xB1, 0]);
                out.extend((reply.len() as u16 + 2).to_le_bytes());
                out.extend(seq);
                out.extend(reply);
                out
            }),
            _ => None,
        };
        let ok = match answer {
            Some(payload) => {
                let mut r = head.to_vec();
                r[2..4].copy_from_slice(&(payload.len() as u16).to_le_bytes());
                r.extend(payload);
                to_client.lock().await.write_all(&r).await.is_ok()
            }
            None => {
                let mut head = head;
                if command == 0x0065 {
                    // ab_server refuses a RegisterSession whose sender context is not zero (the field is the
                    // client's own and is only echoed; a controller does not care), and the driver counts from one
                    head[12..20].fill(0);
                }
                // one write: ab_server takes one read for a whole frame and does not reassemble a split one
                let mut frame = head.to_vec();
                frame.extend(&body);
                to_server.write_all(&frame).await.is_ok()
            }
        };
        if !ok {
            return;
        }
    }
}

/// The front: a port that answers List Identity and the tag-list upload itself and hands everything else to `ab_server`.
async fn front(server_port: u16) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            tokio::spawn(serve_front(client, server_port));
        }
    });
    (port, task)
}

fn shaped(name: &str, address: &str, dims: &[u32]) -> Tag {
    Tag { array: Some(dims.to_vec()), ..Tag::new(name, address, DType::Int32) }
}

fn ints(v: &[i64]) -> Value {
    Value::List(v.iter().map(|i| Value::Int(*i)).collect())
}

async fn read_all(driver: &mut AbLogixDriver, tags: &[Tag]) -> std::collections::HashMap<String, TagValue> {
    let refs: Vec<&Tag> = tags.iter().collect();
    let plan = driver.plan(&refs);
    assert!(plan.invalid.is_empty(), "{:?}", plan.invalid);
    let mut got = std::collections::HashMap::new();
    for b in &plan.blocks {
        got.extend(driver.read(b.as_ref()).await.unwrap());
    }
    got
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_multi_dimensional_array_is_read_in_the_order_ab_server_addresses_its_elements() {
    let (port, _sim) = start();
    // the value of an element says its indexes: Grid[r,c] = 10 r + c, Cube[i,j,k] = 100 i + 10 j + k
    let port_for_seed = port;
    tokio::task::spawn_blocking(move || {
        for r in 0..3 {
            for c in 0..4 {
                seed_dint(port_for_seed, &format!("Grid[{r},{c}]"), 10 * r + c);
            }
        }
        for i in 0..2 {
            for j in 0..3 {
                for k in 0..4 {
                    seed_dint(port_for_seed, &format!("Cube[{i},{j},{k}]"), 100 * i + 10 * j + k);
                }
            }
        }
        // a 64-bit count of microseconds since 1970 (the wall-clock form) and the epoch
        seed_lint(port_for_seed, "Stamp[0]", 1_794_824_100_123_456);
        seed_lint(port_for_seed, "Stamp[1]", 0);
    })
    .await
    .unwrap();

    let (front_port, front_task) = front(port).await;
    let mut dev = Device::new("S/PLC", "S", "PLC", "ab_logix", "127.0.0.1", i64::from(front_port), vec![]);
    dev.timeout_ms = 3000;
    let mut driver = AbLogixDriver::new(&dev).unwrap();
    driver.connect().await.unwrap();
    let tags = [
        shaped("ALL", "Grid", &[3, 4]),
        Tag::new("G12", "Grid[1,2]", DType::Int32),
        Tag::new("G23", "Grid[2,3]", DType::Int32),
        shaped("FROM_ROW_1", "Grid[1,0]", &[2, 4]),
        shaped("ACROSS", "Grid[1,2]", &[3]),
        Tag::new("C123", "Cube[1,2,3]", DType::Int32),
        Tag::new("C010", "Cube[0,1,0]", DType::Int32),
        // from Cube[0,1,0] eight elements in memory order: the rest of plane 0, rows 1 and 2
        shaped("CUBE_FROM_010", "Cube[0,1,0]", &[2, 4]),
        // plane 1 as a grid
        shaped("CUBE_PLANE_1", "Cube[1,0,0]", &[3, 4]),
        Tag { dtype: DType::Date, ..Tag::new("STAMP", "Stamp[0]", DType::Date) },
        Tag::new("EPOCH", "Stamp[1]", DType::Date),
    ];
    let got = read_all(&mut driver, &tags).await;
    for t in &tags {
        assert_eq!(got[&t.name].quality, Quality::Good, "{}: {:?}", t.name, got[&t.name]);
    }
    let rows = |r: &[&[i64]]| Value::List(r.iter().map(|row| ints(row)).collect());
    assert_eq!(got["ALL"].value, Some(rows(&[&[0, 1, 2, 3], &[10, 11, 12, 13], &[20, 21, 22, 23]])));
    assert_eq!(got["G12"].value, Some(Value::Int(12)));
    assert_eq!(got["G23"].value, Some(Value::Int(23)));
    assert_eq!(got["FROM_ROW_1"].value, Some(rows(&[&[10, 11, 12, 13], &[20, 21, 22, 23]])));
    assert_eq!(got["ACROSS"].value, Some(ints(&[12, 13, 20])), "the count runs on into the next row");
    assert_eq!(got["C123"].value, Some(Value::Int(123)));
    assert_eq!(got["C010"].value, Some(Value::Int(10)));
    assert_eq!(got["CUBE_FROM_010"].value, Some(rows(&[&[10, 11, 12, 13], &[20, 21, 22, 23]])));
    assert_eq!(
        got["CUBE_PLANE_1"].value,
        Some(rows(&[&[100, 101, 102, 103], &[110, 111, 112, 113], &[120, 121, 122, 123]]))
    );
    assert_eq!(got["STAMP"].value, Some(Value::Str("2026-11-16T10:15:00.123Z".into())));
    assert_eq!(got["EPOCH"].value, Some(Value::Str("1970-01-01T00:00:00.000Z".into())));
    driver.close().await;
    front_task.abort();
}
