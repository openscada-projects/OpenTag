//! The commands a technician runs against a device that does not answer, and `check` piped into a program that stops
//! reading: what goes to stdout, what goes to stderr, and the exit code. Loopback only, no device.

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};

use serde_json::{json, Value};

struct Node(PathBuf);

impl Node {
    /// A project of these devices, with a node that listens on a free port and has no broker.
    fn new(name: &str, devices: Vec<Value>) -> Self {
        let dir = std::env::temp_dir().join(format!("opentag-device-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("cfg")).unwrap();
        let channels = json!([{"name": "Plant A", "devices": devices}]);
        let project = json!({"version": 2, "revision": 1, "name": "cli", "title": "CLI", "channels": channels});
        fs::write(dir.join("cfg/project.json"), project.to_string()).unwrap();
        let node = format!(
            "instance: cli\nmqtt: {{host: 127.0.0.1, port: 1, client_id: cli}}\nsaf: {{path: '{}'}}\napi: {{bind: 127.0.0.1, port: 0}}\n",
            dir.join("saf.sqlite").display()
        );
        fs::write(dir.join("cfg/node.yaml"), node).unwrap();
        Self(dir)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_opentag-engine"));
        command.args(args).arg("--config").arg(self.0.join("cfg"));
        // the OPC UA client's default certificate store
        command.env("XDG_STATE_HOME", self.0.join("state")).env("LOCALAPPDATA", self.0.join("state"));
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Stop(Child);

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A port of this computer that nothing listens on.
fn closed_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn device(name: &str, driver: &str, port: u16, tags: Value) -> Value {
    json!({"id": format!("Plant A/{name}"), "channel": "Plant A", "name": name, "driver": driver, "host": "127.0.0.1",
        "port": port, "scan_ms": 200, "min_scan_ms": 200, "timeout_ms": 500, "publish": {"sub_device_id": name}, "tags": tags})
}

fn modbus(port: u16) -> Value {
    device("PLC1", "modbus_tcp", port, json!([{"name": "LEVEL", "address": "400001", "dtype": "int16"}]))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[test]
fn read_says_why_a_device_gave_no_value() {
    let node = Node::new("refused", vec![modbus(closed_port())]);
    let out = node.run(&["read", "Plant A/PLC1"]);
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert_eq!(stdout.split_whitespace().collect::<Vec<_>>(), ["LEVEL", "bad_comm", "None"]);
    let why = stderr.lines().find(|l| l.starts_with("Plant A/PLC1: ")).unwrap_or_else(|| panic!("no reason: {stderr}"));
    assert!(why.contains("connect failed"), "{why}");
}

#[test]
fn read_says_why_a_tag_is_bad_config() {
    let tags = json!([{"name": "WRONG", "address": "nonsense", "dtype": "int16"}]);
    let node = Node::new("bad-config", vec![device("PLC1", "modbus_tcp", closed_port(), tags)]);
    let out = node.run(&["read", "Plant A/PLC1"]);
    let stderr = text(&out.stderr);
    assert!(text(&out.stdout).contains("bad_config"));
    assert!(stderr.lines().any(|l| l.starts_with("WRONG: ") && l.len() > "WRONG: ".len()), "{stderr}");
}

#[test]
fn an_opc_ua_read_keeps_library_messages_out_of_the_result() {
    let port = closed_port();
    let mut plc =
        device("UA", "opcua_client", port, json!([{"name": "LEVEL", "address": "ns=2;s=Level", "dtype": "float32"}]));
    plc["params"] = json!({"endpoint": format!("opc.tcp://127.0.0.1:{port}/opentag")});
    let node = Node::new("opcua", vec![plc]);
    // the second run finds the certificate that the first one made
    for run in ["first", "second"] {
        let out = node.run(&["read", "Plant A/UA"]);
        let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
        assert_eq!(stdout.split_whitespace().collect::<Vec<_>>(), ["LEVEL", "bad_comm", "None"], "{run}: {stderr}");
        for noise in ["certificate", "private key", "no endpoints"] {
            assert!(!stderr.contains(noise), "{run}: {noise}: {stderr}");
        }
    }
}

#[test]
fn check_piped_into_a_reader_that_stops_keeps_its_exit_code() {
    // enough devices that the report does not fit into the pipe's buffer: it is still being written when the pipe closes
    let devices = (0..1500)
        .map(|i| {
            device(
                &format!("PLC{i:04}"),
                "modbus_tcp",
                502,
                json!([{"name": "LEVEL", "address": "400001", "dtype": "int16"}]),
            )
        })
        .collect();
    let node = Node::new("pipe", devices);
    let whole = node.run(&["check", "--verbose"]);
    assert!(whole.stdout.len() > 128 * 1024, "{} bytes", whole.stdout.len());

    let mut child = node.command(&["check", "--verbose"]).spawn().unwrap();
    let mut first = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut first).unwrap();
    let mut stderr = String::new();
    child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    assert_eq!(child.wait().unwrap().code(), whole.status.code(), "{stderr}");
    assert!(!stderr.contains("panic"), "{stderr}");
}

#[test]
fn a_device_that_goes_away_is_a_warning_in_the_log_of_run() {
    // the runtime only serves the slave: it is the PLC, and shutting the runtime down unplugs it (listener and connections)
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let slave = runtime.block_on(opentag_testkit::ModbusSlave::start()).unwrap();
    let mut plugged = Some(runtime);
    let mut plc = modbus(slave.addr().port());
    // offline at the first failed cycle, demoted at the third
    plc["demote_after"] = json!(3);
    let node = Node::new("run", vec![plc]);
    let mut child = Stop(node.command(&["run"]).stderr(Stdio::null()).spawn().unwrap());
    let lines = BufReader::new(child.0.stdout.take().unwrap()).lines();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in lines.map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut wanted = vec!["device.ok"];
    while !wanted.is_empty() || plugged.is_some() {
        if wanted.is_empty() {
            if let Some(runtime) = plugged.take() {
                runtime.shutdown_background();
            }
            wanted = vec!["device.disconnected", "device.offline", "device.demoted"];
        }
        let line = receive
            .recv_timeout(end.saturating_duration_since(std::time::Instant::now()))
            .unwrap_or_else(|e| panic!("not logged: {wanted:?}: {e}"));
        let Ok(line) = serde_json::from_str::<Value>(&line) else { continue };
        if let Some(i) = wanted.iter().position(|e| line["event"] == *e) {
            if line["event"] != "device.ok" {
                assert_eq!(line["level"], "warning", "{line}");
            }
            wanted.remove(i);
        }
    }
}
