//! The `ab_pccc` driver (libplctag, FFI) against libplctag's own `ab_server` simulator in SLC 500
//! mode: seeded values of N, F, L, B and ST files, a missing file, a dead and a restarted gateway,
//! and a short soak. The simulator supports only the files B3, N7, F8, ST18 and L19.
//!
//! The simulator starts with zeroed files, so the test seeds it with libplctag's write calls
//! declared here, in a test of the simulator crate only. The engine crates cannot do that:
//! `opentag-plctag-sys` declares no write function and its test scans the engine sources.

use std::ffi::CString;
use std::os::raw::{c_char, c_int};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use opentag_core::config::{DType, Device, Tag};
use opentag_core::driver::{Driver, DriverError};
use opentag_core::value::Value;
use opentag_driver_ab_pccc_eip::AbPcccEipDriver;

extern "C" {
    fn plc_tag_create(attrib_str: *const c_char, timeout: c_int) -> i32;
    fn plc_tag_destroy(tag: i32) -> c_int;
    fn plc_tag_write(tag: i32, timeout: c_int) -> c_int;
    fn plc_tag_set_int16(tag: i32, offset: c_int, v: i16) -> c_int;
    fn plc_tag_set_int32(tag: i32, offset: c_int, v: i32) -> c_int;
    fn plc_tag_set_float32(tag: i32, offset: c_int, v: f32) -> c_int;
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

/// One start of the simulator on `port`: `Ok` once it accepts connections, `Err` with what went wrong (it exited,
/// or did not listen within `wait`, with the output it wrote) otherwise.
fn try_start(port: u16, wait: Duration) -> Result<Sim, String> {
    let log = std::env::temp_dir().join(format!("opentag-ab-server-{}-{port}.log", std::process::id()));
    let out = std::fs::File::create(&log).map_err(|e| format!("log file: {e}"))?;
    let err = out.try_clone().map_err(|e| format!("log file: {e}"))?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_opentag-ab-server"))
        .args([
            "--plc=SLC500".to_string(),
            format!("--port={port}"),
            "--tag=N7[10]".into(),
            "--tag=F8[10]".into(),
            "--tag=B3[10]".into(),
            "--tag=L19[10]".into(),
            "--tag=ST18[3]".into(),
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

/// Start on a port that must stay the same (a restart of the gateway): a process that was just killed can keep the
/// port for a moment, and a loaded (Windows) runner is slow to start, so wait longer and try again.
fn start(port: u16) -> Sim {
    let mut failures = Vec::new();
    for attempt in 1..=5u64 {
        match try_start(port, Duration::from_secs(20)) {
            Ok(sim) => return sim,
            Err(e) => failures.push(format!("attempt {attempt}: {e}")),
        }
        std::thread::sleep(Duration::from_millis(300 * attempt));
    }
    panic!("ab_server did not start on port {port}:\n{}", failures.join("\n"));
}

/// Start on a free port. The port is only probed (`free_port` closes it), so another test can take it before the
/// simulator binds: each failed attempt picks a new one.
fn start_on_free_port() -> (u16, Sim) {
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

fn seed(port: u16, name: &str, count: usize, f: impl Fn(i32)) {
    let attr =
        CString::new(format!("protocol=ab-eip&gateway=127.0.0.1:{port}&cpu=slc500&name={name}&elem_count={count}"))
            .unwrap();
    unsafe {
        let t = plc_tag_create(attr.as_ptr(), 3000);
        assert!(t >= 0, "seed create {name}: {t}");
        f(t);
        assert_eq!(plc_tag_write(t, 3000), 0, "seed write {name}");
        plc_tag_destroy(t);
    }
}

fn seed_all(port: u16) {
    seed(port, "N7:0", 3, |t| unsafe {
        plc_tag_set_int16(t, 0, 1);
        plc_tag_set_int16(t, 2, -2);
        plc_tag_set_int16(t, 4, 300);
    });
    seed(port, "F8:0", 2, |t| unsafe {
        plc_tag_set_float32(t, 0, 1.5);
        plc_tag_set_float32(t, 4, -2.25);
    });
    seed(port, "L19:0", 1, |t| unsafe {
        plc_tag_set_int32(t, 0, -70000);
    });
    seed(port, "B3:0", 1, |t| unsafe {
        plc_tag_set_int16(t, 0, 0x4001);
    });
}

fn device(port: u16, tags: Vec<Tag>, timeout_ms: i64) -> Device {
    let mut d = Device::new("S/PLC", "S", "PLC", "ab_pccc", "127.0.0.1", i64::from(port), tags);
    d.timeout_ms = timeout_ms;
    d
}

fn tags() -> Vec<Tag> {
    vec![
        Tag::new("n0", "N7:0", DType::Int16),
        Tag::new("n1", "N7:1", DType::Int16),
        Tag::new("n1u", "N7:1", DType::Uint16),
        Tag::new("n2", "N7:2", DType::Int16),
        Tag::new("f0", "F8:0", DType::Float32),
        Tag::new("f1", "F8:1", DType::Float64),
        Tag::new("l0", "L19:0", DType::Int32),
        Tag::new("b14", "B3:0/14", DType::Bool),
        Tag::new("b0", "B3:0/0", DType::Bool),
        Tag::new("b1", "B3:0/1", DType::Bool),
    ]
}

async fn read_blocks(
    d: &mut AbPcccEipDriver,
    tags: &[Tag],
) -> Vec<Result<std::collections::HashMap<String, opentag_core::value::TagValue>, DriverError>> {
    let refs: Vec<&Tag> = tags.iter().collect();
    let plan = d.plan(&refs);
    assert!(plan.invalid.is_empty(), "{:?}", plan.invalid);
    let mut out = vec![];
    for b in &plan.blocks {
        out.push(d.read(b.as_ref()).await);
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_seeded_values_errors_restart_and_soak() {
    let (port, sim) = start_on_free_port();
    seed_all(port);
    let t = tags();
    let mut d = AbPcccEipDriver::new(&device(port, t.clone(), 3000)).unwrap();
    d.connect().await.unwrap();
    assert!(d.connected());

    let mut got = std::collections::HashMap::new();
    for r in read_blocks(&mut d, &t).await {
        for (k, v) in r.unwrap() {
            got.insert(k, v.value.expect("a value"));
        }
    }
    assert_eq!(got["n0"], Value::Int(1));
    assert_eq!(got["n1"], Value::Int(-2));
    assert_eq!(got["n1u"], Value::Int(65534));
    assert_eq!(got["n2"], Value::Int(300));
    assert_eq!(got["f0"], Value::Float(1.5));
    assert_eq!(got["f1"], Value::Float(-2.25));
    assert_eq!(got["l0"], Value::Int(-70000));
    assert_eq!(got["b14"], Value::Bool(true));
    assert_eq!(got["b0"], Value::Bool(true));
    assert_eq!(got["b1"], Value::Bool(false));

    // a file the PLC does not have is a permanent block error, and does not hurt the rest
    let missing = vec![Tag::new("m", "N99:0", DType::Int16)];
    let r = read_blocks(&mut d, &missing).await.pop().unwrap();
    println!("missing file: {r:?}");
    assert!(matches!(r, Err(DriverError::BlockConfig(_)) | Err(DriverError::Comm(_))), "{r:?}");
    assert!(read_blocks(&mut d, &t).await.iter().all(Result::is_ok));

    // soak
    for _ in 0..300 {
        assert!(read_blocks(&mut d, &t).await.iter().all(Result::is_ok));
    }

    // the gateway goes away: the error is a comm or connection error, never a wrong value
    drop(sim);
    let r = read_blocks(&mut d, &t).await.remove(0);
    println!("after kill: {r:?}");
    assert!(matches!(r, Err(DriverError::ConnectionLost(_)) | Err(DriverError::Comm(_))), "{r:?}");
    d.close().await;
    assert!(d.connect().await.is_err(), "connect must fail while the gateway is down");

    // and comes back (a restarted PLC has zeroed data)
    let _sim = start(port);
    d.connect().await.unwrap();
    let r = read_blocks(&mut d, &t).await;
    assert!(r.iter().all(Result::is_ok), "{r:?}");
}

/// An array tag (D-505) is one libplctag handle with the element count of its shape, read in one call, and each
/// element is decoded as a single value of the tag's dtype.
#[tokio::test(flavor = "multi_thread")]
async fn an_array_tag_is_read_with_its_element_count() {
    let (port, _sim) = start_on_free_port();
    seed(port, "N7:0", 10, |t| unsafe {
        for i in 0..10 {
            plc_tag_set_int16(t, i * 2, (i * 10 - 20) as i16);
        }
    });
    seed(port, "F8:0", 10, |t| unsafe {
        for i in 0..10 {
            plc_tag_set_float32(t, i * 4, i as f32 / 2.0);
        }
    });
    let shaped = |name: &str, address: &str, dtype: DType, dims: &[u32]| Tag {
        array: Some(dims.to_vec()),
        ..Tag::new(name, address, dtype)
    };
    let t = vec![
        shaped("w", "N7:0", DType::Int16, &[10]),
        shaped("part", "N7:3", DType::Uint16, &[3]),
        shaped("m", "F8:0", DType::Float32, &[2, 5]),
        Tag::new("one", "N7:2", DType::Int16),
    ];
    let mut d = AbPcccEipDriver::new(&device(port, t.clone(), 3000)).unwrap();
    d.connect().await.unwrap();
    let mut got = std::collections::HashMap::new();
    for r in read_blocks(&mut d, &t).await {
        for (k, v) in r.unwrap() {
            assert_eq!(v.quality, opentag_core::value::Quality::Good, "{k}");
            got.insert(k, v.value.expect("a value"));
        }
    }
    let ints = |v: Vec<i64>| Value::List(v.into_iter().map(Value::Int).collect());
    assert_eq!(got["w"], ints((0..10).map(|i| i * 10 - 20).collect()));
    assert_eq!(got["part"], ints(vec![10, 20, 30]), "elements 3 to 5");
    assert_eq!(got["one"], Value::Int(0), "element 2 is 0");
    let row = |r: [f64; 5]| Value::List(r.into_iter().map(Value::Float).collect());
    assert_eq!(
        got["m"],
        Value::List(vec![row([0.0, 0.5, 1.0, 1.5, 2.0]), row([2.5, 3.0, 3.5, 4.0, 4.5])]),
        "two rows of five, row by row"
    );
}

#[tokio::test]
async fn bad_params_and_refused_gateway() {
    let mut dev = device(1, vec![], 500);
    dev.params.insert("plc".into(), serde_json::json!("s7"));
    assert!(AbPcccEipDriver::new(&dev).err().unwrap().contains("must be slc500, micrologix or plc5"));
    let mut d = AbPcccEipDriver::new(&device(free_port(), vec![], 500)).unwrap();
    assert!(matches!(d.connect().await, Err(DriverError::ConnectionLost(_))));
    assert!(!d.connected());
}
