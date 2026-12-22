//! `opentag-engine modbus-map generate` (D-681) on a sample project: the map it writes is put into `node.yaml`, passes
//! `check`, is served by a real `opentag-engine run`, and a Modbus TCP client reads the values and the quality block
//! (D-680). A device that cannot be reached shows as a set bit; reads of its point are exception 04; writes stay refused.

#![cfg(unix)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

mod common;
use common::{free_port, Node};

fn project() -> Value {
    json!({"version": 2, "revision": 1, "name": "modbus-map-e2e",
    "channels": [
      {"name": "Sim", "devices": [{"id": "Sim/S1", "channel": "Sim", "name": "S1", "driver": "simulator",
        "host": "sim", "port": 0, "scan_ms": 100, "min_scan_ms": 100,
        "tags": [{"name": "Temp", "address": "CONST(-40)", "dtype": "int16"},
                 {"name": "Run", "address": "CONST(True)", "dtype": "bool"},
                 {"name": "Flow", "address": "CONST(12.5)", "dtype": "float32"},
                 {"name": "Name", "address": "CONST(\"pump\")", "dtype": "string"},
                 {"name": "Count", "address": "CONST(65538)", "dtype": "uint32"},
                 {"name": "Alarm", "address": "CONST(False)", "dtype": "bool"}]}]},
      {"name": "Dead", "devices": [{"id": "Dead/D", "channel": "Dead", "name": "D", "driver": "modbus_tcp",
        "host": "127.0.0.1", "port": 1, "scan_ms": 200, "min_scan_ms": 100, "timeout_ms": 200, "retries": 0,
        "tags": [{"name": "X", "address": "40001", "dtype": "int16"}]}]}
    ]})
}

fn engine(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_opentag-engine")).args(args).output().unwrap()
}

fn ask(s: &mut TcpStream, tid: u16, pdu: &[u8]) -> Vec<u8> {
    let mut f = Vec::new();
    f.extend(tid.to_be_bytes());
    f.extend([0, 0]);
    f.extend(((pdu.len() + 1) as u16).to_be_bytes());
    f.push(1);
    f.extend(pdu);
    s.write_all(&f).unwrap();
    let mut head = [0u8; 7];
    s.read_exact(&mut head).unwrap();
    let mut body = vec![0u8; u16::from_be_bytes([head[4], head[5]]) as usize - 1];
    s.read_exact(&mut body).unwrap();
    body
}

fn connect(port: u16) -> TcpStream {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(s) => {
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                return s;
            }
            Err(e) => {
                assert!(Instant::now() < until, "no Modbus server on {port}: {e}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

#[test]
fn a_generated_map_loads_checks_and_is_served_with_its_quality_block() {
    let port = free_port();
    let mut n = Node::prepare("modbus-map-gen", project(), false);
    let cfg = n.dir.join("cfg");
    let cfg_s = cfg.to_str().unwrap();

    // generate: stdout is the node.yaml block, stderr says what was left out
    let out = engine(&["modbus-map", "generate", "--config", cfg_s, "--quality"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let yaml = String::from_utf8(out.stdout).unwrap();
    let why = String::from_utf8(out.stderr).unwrap();
    assert!(why.contains("skipped Sim.S1.Name: text tag"), "{why}");
    assert!(why.contains("6 mapped, 1 skipped"), "{why}");
    let want = "modbus_server:\n  enabled: true\n  unit_ids: [1]\n  quality_block: {enabled: true, table: input, address: 60000}\n  map:\n    \
- {tag: \"Dead.D.X\", table: input, address: 0, type: int16}\n    \
- {tag: \"Sim.S1.Alarm\", table: discrete, address: 0, type: bool}\n    \
- {tag: \"Sim.S1.Count\", table: input, address: 1, type: uint32}\n    \
- {tag: \"Sim.S1.Flow\", table: input, address: 3, type: float32}\n    \
- {tag: \"Sim.S1.Run\", table: discrete, address: 1, type: bool}\n    \
- {tag: \"Sim.S1.Temp\", table: input, address: 5, type: int16}\n";
    assert_eq!(yaml, want);
    // the same project always gives the same map
    assert_eq!(engine(&["modbus-map", "generate", "--config", cfg_s, "--quality"]).stdout, yaml.as_bytes());

    // a file: refused when it exists, unless --force
    let file = n.dir.join("map.yaml");
    let args = ["modbus-map", "generate", "--config", cfg_s, "--out", file.to_str().unwrap()];
    assert!(engine(&args).status.success());
    let first = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, "mine\n").unwrap();
    let again = engine(&args);
    assert_eq!(again.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&again.stderr).contains("--force"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine\n", "an existing file is left alone");
    let mut forced = args.to_vec();
    forced.push("--force");
    assert!(engine(&forced).status.success());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), first);

    // the csv names the quality register and bit of every point
    let csv = engine(&["modbus-map", "generate", "--config", cfg_s, "--quality", "--format", "csv"]);
    let csv = String::from_utf8(csv.stdout).unwrap();
    assert!(csv.starts_with("tag,table,address,type,word_order,quality_table,quality_register,quality_bit\n"));
    assert!(csv.contains("\"Sim.S1.Temp\",input,5,int16,big,input,60000,5\n"), "{csv}");

    // the block goes into node.yaml (a person does this; the test adds the port) and passes `check`
    let node_yaml = cfg.join("node.yaml");
    let text = std::fs::read_to_string(&node_yaml).unwrap();
    let block = yaml.replacen("  enabled: true\n", &format!("  enabled: true\n  port: {port}\n"), 1);
    std::fs::write(&node_yaml, format!("{text}{block}")).unwrap();
    let check = engine(&["check", "--config", cfg_s]);
    assert!(
        check.status.success(),
        "{}{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    // with a map there already, generate says so
    let note = engine(&["modbus-map", "generate", "--config", cfg_s]);
    assert!(String::from_utf8_lossy(&note.stderr).contains("already has a modbus_server map of 6 entries"));

    n.start();
    let mut c = connect(port);
    // values: wait until the simulator has been read
    let t0 = Instant::now();
    let mut tid = 0u16;
    loop {
        tid += 1;
        if ask(&mut c, tid, &[4, 0, 1, 0, 2]) == [4, 4, 0, 1, 0, 2] {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(45), "the simulator values never arrived");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        ask(&mut c, 100, &[4, 0, 1, 0, 5]),
        [4, 10, 0, 1, 0, 2, 0x41, 0x48, 0, 0, 0xFF, 0xD8],
        "Count, Flow, Temp"
    );
    assert_eq!(ask(&mut c, 101, &[2, 0, 0, 0, 2]), [2, 1, 0b10], "Alarm false, Run true");
    // the unreachable device: its value is exception 04 ...
    assert_eq!(ask(&mut c, 102, &[4, 0, 0, 0, 1]), [0x84, 4]);
    // ... and the quality block says so: bit 0 set, the rest clear, nothing is an exception
    assert_eq!(ask(&mut c, 103, &[4, 0xEA, 0x60, 0, 1]), [4, 2, 0, 1]);
    // the block is read-only like everything else
    assert_eq!(ask(&mut c, 104, &[6, 0xEA, 0x60, 0, 0]), [0x86, 1]);
    assert_eq!(ask(&mut c, 105, &[16, 0xEA, 0x60, 0, 1, 2, 0, 0]), [0x90, 1]);
    n.stop();
}

#[test]
fn a_bad_selection_is_an_error_and_writes_nothing() {
    let n = Node::prepare("modbus-map-bad", project(), false);
    let cfg = n.dir.join("cfg");
    let cfg_s = cfg.to_str().unwrap();
    let out = engine(&["modbus-map", "generate", "--config", cfg_s, "--channel", "Nope"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no channel \"Nope\""));
    let only = engine(&[
        "modbus-map",
        "generate",
        "--config",
        cfg_s,
        "--channel",
        "Sim",
        "--numbers",
        "holding",
        "--bools",
        "coils",
        "--start",
        "10",
        "--unit",
        "3",
    ]);
    let yaml = String::from_utf8(only.stdout).unwrap();
    assert!(yaml.contains("unit_ids: [3]") && yaml.contains("table: holding, address: 10, type: uint32"), "{yaml}");
    assert!(yaml.contains("table: coils, address: 10, type: bool"), "{yaml}");
}
