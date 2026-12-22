//! `opentag-engine field-check` end to end (docs/commissioning/field-check.md, D-450 to D-454): the real binary on a
//! config directory, against the built-in `simulator` driver and the testkit's Modbus TCP slave behind a counting
//! proxy. The proxy sees every frame: a field check puts nothing but read requests on the wire.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use opentag_testkit::{CountingProxy, ModbusSlave};
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_opentag-engine");
const DEV: &str = "Plant A/PLC1";
const STEPS: [&str; 7] = ["config", "connect", "identity", "read", "expect", "reconnect", "browse"];

/// A config directory with one channel and this one device, in a directory of its own.
fn project(name: &str, device: Value) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("opentag-field-check-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("cfg")).unwrap();
    fs::write(dir.join("cfg/node.yaml"), "instance: field-check\nmqtt: {host: 127.0.0.1, port: 1, client_id: fc}\n")
        .unwrap();
    let project =
        json!({"version": 2, "revision": 1, "name": "x", "channels": [{"name": "Plant A", "devices": [device]}]});
    fs::write(dir.join("cfg/project.json"), project.to_string()).unwrap();
    dir
}

fn device(driver: &str, host: &str, port: u16, params: Value, tags: Value) -> Value {
    json!({"id": DEV, "channel": "Plant A", "name": "PLC1", "driver": driver, "host": host, "port": port,
           "scan_ms": 1000, "min_scan_ms": 100, "timeout_ms": 500, "retries": 0, "params": params, "tags": tags})
}

fn tag(name: &str, address: &str, dtype: &str) -> Value {
    json!({"name": name, "address": address, "dtype": dtype})
}

struct Run {
    code: i32,
    out: String,
    err: String,
    /// The `--json` report, when the run wrote one.
    report: Value,
    markdown: String,
}

/// `field-check` on the project's device with `--json` and `--report`, paced as fast as the device answers.
fn field_check(dir: &Path, extra: &[&str], env: &[(&str, &str)]) -> Run {
    let (json_file, md_file) = (dir.join("report.json"), dir.join("report.md"));
    let _ = fs::remove_file(&json_file);
    let _ = fs::remove_file(&md_file);
    let mut cmd = Command::new(BIN);
    cmd.args(["field-check", DEV, "--interval-ms", "0", "--config"]).arg(dir.join("cfg"));
    cmd.arg("--json").arg(&json_file);
    if !extra.contains(&"--report") {
        cmd.arg("--report").arg(&md_file);
    }
    cmd.args(extra);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    Run {
        code: out.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&out.stdout).to_string(),
        err: String::from_utf8_lossy(&out.stderr).to_string(),
        report: fs::read(&json_file).ok().map_or(Value::Null, |b| serde_json::from_slice(&b).unwrap()),
        markdown: fs::read_to_string(&md_file).unwrap_or_default(),
    }
}

fn expect_file(dir: &Path, text: &str) -> String {
    let path = dir.join("expected.csv");
    fs::write(&path, text).unwrap();
    path.display().to_string()
}

fn step<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["steps"].as_array().unwrap().iter().find(|s| s["step"] == id).unwrap_or_else(|| panic!("no step {id}"))
}

fn verdicts(report: &Value) -> Vec<(String, String)> {
    report["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["step"].as_str().unwrap().to_string(), s["verdict"].as_str().unwrap().to_string()))
        .collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

fn simulator(params: Value) -> Value {
    device(
        "simulator",
        "plc7.plant.example",
        0,
        params,
        json!([
            tag("LEVEL", "K0", "float32"),
            tag("COUNT", "K1", "int16"),
            tag("MODE", "CONST(\"auto\")", "string"),
            tag("RUN", "CONST(true)", "bool"),
        ]),
    )
}

#[test]
fn a_simulator_device_passes_and_the_json_report_has_its_shape() {
    let dir = project("sim-pass", simulator(json!({"memory": {"K0": 12.5, "K1": 7}})));
    let expected = expect_file(&dir, "tag,expected,tolerance\nLEVEL,12.5\nCOUNT,8,1\nMODE,auto\nRUN,on\n");
    let run = field_check(&dir, &["--expect", &expected, "--cycles", "4"], &[]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(run.err, "", "nothing on stderr, and no log line");
    for line in [
        "opentag field check: Plant A/PLC1 (simulator); opentag ",
        "redaction: on: ",
        "pass     config     4 tags in 1 block",
        "pass     connect    connected in ",
        "pass     identity   vendor opentag, model simulator",
        "pass     read       4 cycles: 4 of 4 tags good in every cycle; cycle min ",
        "pass     expect     4 of 4 expected values match",
        "pass     reconnect  closed the connection, connected and read again in ",
        "skipped  browse     ",
        "result: PASS",
        "JSON report: ",
        "Markdown report: ",
    ] {
        assert!(run.out.lines().any(|l| l.starts_with(line)), "no line starts with {line:?}:\n{}", run.out);
    }
    assert!(!run.out.contains("WARNING") && !run.out.contains("FAIL"), "{}", run.out);

    // the shape of the JSON report
    let r = &run.report;
    let keys: Vec<&str> = r.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "report",
            "format",
            "generated_at",
            "result",
            "failed_steps",
            "redaction",
            "engine",
            "device",
            "identity",
            "options",
            "steps",
            "timing",
            "expected",
            "tags"
        ]
    );
    assert_eq!((&r["report"], &r["format"], &r["result"]), (&json!("opentag-field-check"), &json!(1), &json!("pass")));
    assert_eq!(r["failed_steps"], json!([]));
    assert!(chrono_like(r["generated_at"].as_str().unwrap()), "{}", r["generated_at"]);
    assert_eq!(r["engine"]["version"], json!(env!("CARGO_PKG_VERSION")));
    for key in ["engine", "os", "arch", "rust", "config_revision"] {
        assert!(r["engine"][key].as_str().is_some_and(|s| !s.is_empty()), "engine.{key}: {}", r["engine"]);
    }
    assert!(r["engine"]["drivers"].as_array().unwrap().contains(&json!("simulator")));
    assert!(r["engine"]["writes_built"].is_boolean());
    assert_eq!(
        r["device"],
        json!({"id": DEV, "channel": "Plant A", "name": "PLC1", "driver": "simulator", "host": "[host]", "port": 0,
               "enabled": true, "scan_ms": 1000, "min_scan_ms": 100, "timeout_ms": 500, "retries": 0,
               "params": {"memory": {"K0": 12.5, "K1": 7}}, "tags": 4, "tags_enabled": 4})
    );
    assert_eq!(r["identity"], json!({"vendor": "opentag", "model": "simulator", "simulated": true}));
    assert_eq!(r["options"], json!({"cycles": 4, "interval_ms": 0, "expected_values": 4}));
    assert_eq!(
        verdicts(r),
        pairs(&[
            ("config", "pass"),
            ("connect", "pass"),
            ("identity", "pass"),
            ("read", "pass"),
            ("expect", "pass"),
            ("reconnect", "pass"),
            ("browse", "skipped")
        ])
    );
    for s in r["steps"].as_array().unwrap() {
        let keys: Vec<&str> = s.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["step", "verdict", "summary", "details", "data"]);
        assert!(
            s["summary"].as_str().is_some_and(|t| !t.is_empty()) && s["details"].is_array() && s["data"].is_object()
        );
    }
    assert_eq!(step(r, "config")["data"]["tags"], json!(4));
    assert!(step(r, "connect")["data"]["connect_ms"].is_number());
    let read = &step(r, "read")["data"];
    assert_eq!(
        (&read["cycles_asked"], &read["cycles_run"], &read["good_in_every_cycle"]),
        (&json!(4), &json!(4), &json!(4))
    );
    assert_eq!((&read["never_good"], &read["flapping"], &read["stopped_early"]), (&json!(0), &json!(0), &json!(false)));
    // the first cycle opens the connection: three cycles are timed
    let t = &r["timing"];
    assert_eq!((&t["cycles"], &t["includes_connect"], &t["scan_ms"]), (&json!(3), &json!(false), &json!(1000)));
    let ms = |k: &str| t[k].as_f64().unwrap_or_else(|| panic!("timing.{k}: {t}"));
    assert!(ms("min_ms") <= ms("avg_ms") && ms("avg_ms") <= ms("max_ms") && ms("p95_ms") <= ms("max_ms"), "{t}");
    for key in ["first_cycle_ms", "est_cycle_ms", "est_rtt_ms", "per_request_ms", "est_load", "measured_load"] {
        assert!(t[key].is_number(), "timing.{key}: {t}");
    }
    assert_eq!(
        r["expected"][1],
        json!({"tag": "COUNT", "address": "K1", "dtype": "int16", "expected": "8", "tolerance": "1", "read": 7,
               "compared": 4, "matched": 4, "hints": [], "result": "match", "reason": null})
    );
    assert_eq!(
        r["tags"][0],
        json!({"name": "LEVEL", "address": "K0", "dtype": "float32", "rate_ms": 1000, "reads": 4, "good": 4,
               "qualities": {"good": 4}, "changes": 0, "state": "good", "reason": null, "expected": true})
    );
    assert_eq!(r["tags"].as_array().unwrap().len(), 4);

    // the Markdown report says the same
    assert!(run.markdown.starts_with("# opentag field check: PASS\n\n> **Redaction: on.**"), "{}", run.markdown);
    for line in [
        "| Driver | `simulator` |",
        "| Address | `[host]`, port 0 |",
        "| expect | pass | 4 of 4 expected values match |",
        "| `COUNT` | `K1` | int16 | `8` | 1 | `7` | match | 4 of 4 |  |",
        "| `RUN` | `CONST(true)` | bool | 4 | 4 |  | good |",
    ] {
        assert!(run.markdown.lines().any(|l| l == line), "no line {line:?}:\n{}", run.markdown);
    }
}

/// `2026-12-10T09:00:00Z`.
fn chrono_like(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 20 && b[4] == b'-' && b[10] == b'T' && b[19] == b'Z'
}

fn modbus_tags() -> Value {
    json!([
        tag("LEVEL", "400001", "uint16"),
        tag("FLOW", "400003", "float32"),
        tag("COUNT", "400010", "uint16"),
        tag("RUN", "000001", "bool"),
    ])
}

/// A slave that holds LEVEL 1200, FLOW 42.5 (0x422A0000, high word first), COUNT 7 and RUN on.
async fn modbus_slave() -> ModbusSlave {
    let slave = ModbusSlave::start().await.unwrap();
    slave.set_holding(0, 1200);
    slave.set_holding(2, 0x422A);
    slave.set_holding(3, 0x0000);
    slave.set_holding(9, 7);
    slave.set_coil(0, true);
    slave
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_modbus_device_passes_and_only_read_requests_go_on_the_wire() {
    let slave = modbus_slave().await;
    let proxy = CountingProxy::start(slave.addr()).await.unwrap();
    let params = json!({"unit_id": 1, "first_word_low": false});
    let dir = project("modbus-pass", device("modbus_tcp", "127.0.0.1", proxy.addr().port(), params, modbus_tags()));
    let expected = expect_file(&dir, "# read from the panel\nLEVEL,1200,5\nFLOW,42.5\nCOUNT,7\nRUN,true\n");
    let run = field_check(&dir, &["--expect", &expected, "--cycles", "5"], &[]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let r = &run.report;
    assert_eq!(r["result"], json!("pass"), "{}", run.out);
    assert_eq!(
        verdicts(r),
        pairs(&[
            ("config", "pass"),
            ("connect", "pass"),
            // the slave answers "illegal function" to the identity request, and Modbus has no browse service
            ("identity", "skipped"),
            ("read", "pass"),
            ("expect", "pass"),
            ("reconnect", "pass"),
            ("browse", "skipped")
        ])
    );
    let t = &r["timing"];
    assert_eq!(t["cycles"], json!(4));
    let wire = t["wire_requests"].as_u64().unwrap();
    assert!(wire >= 2, "holding registers and a coil are two requests at least: {t}");
    assert_eq!(step(r, "config")["data"]["wire_requests"], json!(wire));
    assert!(t["per_request_ms"].as_f64().unwrap() > 0.0, "{t}");
    assert_eq!(r["expected"][1]["read"], json!(42.5));
    assert_eq!(r["device"]["host"], json!("[host]"));
    assert!(!run.out.contains("127.0.0.1") && !run.markdown.contains("127.0.0.1"), "{}", run.out);

    // the wire: five cycles and the reconnect read, and not one frame that is not a read
    assert_eq!(proxy.non_read_frames(), Vec::<u8>::new(), "frames: {:?}", proxy.frames());
    assert!(proxy.reads() >= 6 * wire as usize, "{} reads", proxy.reads());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_value_that_does_not_match_fails_with_both_values_and_a_hint() {
    let slave = modbus_slave().await;
    // FLOW (42.5) and TEMP (123.456, 0x42F6E979) with their words the other way round, and the value COUNT should
    // have one register further on
    slave.set_holding(2, 0x0000);
    slave.set_holding(3, 0x422A);
    slave.set_holding(4, 0x1234);
    slave.set_holding(10, 1234);
    slave.set_holding(19, 0xE979);
    slave.set_holding(20, 0x42F6);
    let mut tags = modbus_tags();
    tags.as_array_mut().unwrap().push(tag("TEMP", "400020", "float32"));
    let proxy = CountingProxy::start(slave.addr()).await.unwrap();
    let params = json!({"unit_id": 1, "first_word_low": false});
    let dir = project("modbus-mismatch", device("modbus_tcp", "127.0.0.1", proxy.addr().port(), params, tags));
    let expected = expect_file(&dir, "LEVEL,1200\nFLOW,42.50\nCOUNT,1234\nRUN,true\nNOT_A_TAG,1\nTEMP,123.456\n");
    let run = field_check(&dir, &["--expect", &expected, "--cycles", "3"], &[]);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(run.out.contains("FAIL     expect     2 of 6 expected values match"), "{}", run.out);
    assert!(run.out.contains("result: FAIL (failed: expect)"), "{}", run.out);
    let r = &run.report;
    assert_eq!((&r["result"], &r["failed_steps"]), (&json!("fail"), &json!(["expect"])));
    assert_eq!(step(r, "read")["verdict"], json!("pass"), "the reads themselves are good");

    // both values, in the output and in the report
    let count = &r["expected"][2];
    assert_eq!((&count["result"], &count["expected"], &count["read"]), (&json!("mismatch"), &json!("1234"), &json!(7)));
    assert_eq!((&count["matched"], &count["compared"]), (&json!(0), &json!(3)));
    assert!(
        run.out.contains("COUNT (400010, uint16): expected 1234, read 7; matched in 0 of 3 good reads"),
        "{}",
        run.out
    );
    // the address is off by one: found by reading the references next to it
    let hints = |row: &Value| -> Vec<String> {
        row["hints"].as_array().unwrap().iter().map(|h| h.as_str().unwrap().to_string()).collect()
    };
    assert!(
        hints(count).iter().any(|h| h.starts_with("the reference one above (400011) reads 1234")),
        "{:?}",
        hints(count)
    );
    assert_eq!(hints(count).len(), 1, "{:?}", hints(count));
    assert_eq!(
        step(r, "expect")["data"]["probed"],
        json!(["400002", "400004", "400009", "400011", "400019", "400021"])
    );
    // the word order is wrong: computed from the value that was read
    let temp = &r["expected"][5];
    assert_eq!(temp["result"], json!("mismatch"));
    assert!(run.out.contains("TEMP (400020, float32): expected 123.456, read -"), "{}", run.out);
    assert_eq!(
        hints(temp),
        ["with its two 16-bit words swapped the value is 123.45600128173828: check the word and byte order of the device (params `first_word_low`, `byte_order_big`, `first_dword_low`)"]
    );
    // a round float in the wrong word order is a denormal, which the Modbus driver reports as 0: said as such
    let flow = &r["expected"][1];
    assert_eq!((&flow["result"], &flow["read"]), (&json!("mismatch"), &json!(0.0)));
    assert!(
        run.out.contains("FLOW (400003, float32): expected 42.50, read 0.0; matched in 0 of 3 good reads"),
        "{}",
        run.out
    );
    assert_eq!(hints(flow).len(), 1, "{:?}", hints(flow));
    assert!(
        hints(flow)[0].starts_with("the value read is 0, and 42.50 with its two 16-bit words swapped, or with its four bytes in reverse order is a denormal")
            && hints(flow)[0].contains("`nonnormal_float`"),
        "{:?}",
        hints(flow)
    );
    assert!(run.out.contains("  hint: "), "{}", run.out);
    assert_eq!(r["expected"][0]["result"], json!("match"));
    assert_eq!(
        (&r["expected"][4]["result"], &r["expected"][4]["reason"]),
        (&json!("unknown_tag"), &json!("the device has no tag of this name"))
    );
    assert!(
        run.markdown.contains("| `COUNT` | `400010` | uint16 | `1234` | - | `7` | **mismatch** | 0 of 3 |"),
        "{}",
        run.markdown
    );
    // the probe reads are reads too
    assert_eq!(proxy.non_read_frames(), Vec::<u8>::new(), "frames: {:?}", proxy.frames());
}

/// A port on this machine that nothing listens on.
fn closed_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.local_addr().unwrap().port()
}

#[test]
fn an_unreachable_device_fails_at_the_connect_step_and_says_why() {
    let port = closed_port();
    let dir = project(
        "unreachable",
        device("modbus_tcp", "127.0.0.1", port, json!({}), json!([tag("LEVEL", "400001", "uint16")])),
    );
    let run = field_check(&dir, &["--no-redact"], &[]);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    let r = &run.report;
    assert_eq!((&r["result"], &r["failed_steps"]), (&json!("fail"), &json!(["connect"])));
    assert_eq!(
        verdicts(r),
        pairs(&[
            ("config", "pass"),
            ("connect", "fail"),
            ("identity", "skipped"),
            ("read", "skipped"),
            ("expect", "skipped"),
            ("reconnect", "skipped"),
            ("browse", "skipped")
        ])
    );
    let reason = step(r, "connect")["summary"].as_str().unwrap();
    assert!(reason.contains(&format!("127.0.0.1:{port}")) && reason.contains("connect failed"), "{reason}");
    assert!(run.out.contains(&format!("FAIL     connect    {reason}")), "{}", run.out);
    assert!(run.out.contains("skipped  read       the connect step failed"), "{}", run.out);
    assert!(run.out.contains("result: FAIL (failed: connect)"), "{}", run.out);
    assert_eq!(step(r, "connect")["data"]["error"], json!(reason));
    // the tags are listed, none was read
    assert_eq!(
        (&r["tags"][0]["name"], &r["tags"][0]["state"], &r["tags"][0]["reads"]),
        (&json!("LEVEL"), &json!("not_read"), &json!(0))
    );
    assert_eq!(r["timing"], Value::Null);
    assert!(
        run.markdown.starts_with("# opentag field check: FAIL\n\n> **Redaction: OFF (`--no-redact`).**"),
        "{}",
        run.markdown
    );

    // redacted (the default), the reason is the same without the address
    let run = field_check(&dir, &[], &[]);
    assert_eq!(run.code, 1);
    let reason = step(&run.report, "connect")["summary"].as_str().unwrap();
    assert!(reason.contains("connect failed") && reason.contains("[host]"), "{reason}");
    for text in [&run.out, &run.markdown, &run.report.to_string()] {
        assert!(!text.contains("127.0.0.1"), "{text}");
    }
}

#[test]
fn a_report_is_redacted_unless_no_redact_is_given() {
    // an OPC UA client with a user from the environment, on a host name, at a port nothing listens on
    let port = closed_port();
    let endpoint = format!("opc.tcp://localhost:{port}/plant7");
    let params = json!({"endpoint": endpoint, "username_env": "FIELD_CHECK_USER", "password_env": "FIELD_CHECK_PW",
                        "security_policy": "None"});
    let tags = json!([tag("Boiler_Pressure", "ns=2;s=Boiler.Pressure", "float32")]);
    let dir = project("redaction", device("opcua_client", "localhost", port, params, tags));
    let env = [("FIELD_CHECK_USER", "ada.lovelace"), ("FIELD_CHECK_PW", "correct horse battery")];
    let private =
        ["localhost", "plant7", "FIELD_CHECK_USER", "FIELD_CHECK_PW", "ada.lovelace", "correct horse", "127.0.0.1"];

    let run = field_check(&dir, &[], &env);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert_eq!(run.report["failed_steps"], json!(["connect"]));
    let everything = [&run.out, &run.err, &run.markdown, &run.report.to_string()];
    for text in everything {
        for word in private {
            assert!(!text.contains(word), "{word:?} in:\n{text}");
        }
    }
    assert_eq!(run.report["device"]["host"], json!("[host]"));
    assert_eq!(
        run.report["device"]["params"],
        json!({"endpoint": "[redacted]", "username_env": "[redacted]", "password_env": "[redacted]",
               "security_policy": "None"})
    );
    assert_eq!(run.report["redaction"]["enabled"], json!(true));
    // the config directory is in no report (the console names the report files, where the operator asked for them)
    let config_dir = dir.join("cfg").display().to_string();
    assert!(!run.markdown.contains(&config_dir) && !run.report.to_string().contains(&config_dir));
    assert!(
        !run.out.contains("\"level\"") && !run.out.contains("timestamp"),
        "no log line on the console:\n{}",
        run.out
    );
    // names, addresses of tags and the driver's own words stay
    assert!(run.out.contains("opentag field check: Plant A/PLC1 (opcua_client)"), "{}", run.out);
    assert_eq!(run.report["tags"][0]["name"], json!("Boiler_Pressure"));
    assert_eq!(run.report["tags"][0]["address"], json!("ns=2;s=Boiler.Pressure"));
    assert!(run.markdown.contains("> **Redaction: on.** Replaced: "), "{}", run.markdown);

    // --redact-names: the channel, the device and the tags get an alias
    let run = field_check(&dir, &["--redact-names"], &env);
    assert_eq!(run.code, 1);
    // (a name of the expected-values file that the device does not have has no alias: see the simulator run below)
    for text in [&run.out, &run.markdown, &run.report.to_string()] {
        for word in ["Plant A", "PLC1", "Boiler_Pressure"].iter().chain(&private) {
            assert!(!text.contains(word), "{word:?} in:\n{text}");
        }
    }
    assert!(run.out.contains("opentag field check: channel-1/device-1 (opcua_client)"), "{}", run.out);
    assert!(run.out.contains("redaction: on, names too"), "{}", run.out);
    assert_eq!(run.report["device"]["id"], json!("channel-1/device-1"));
    assert_eq!(run.report["tags"][0]["name"], json!("tag-0001"));
    assert_eq!(run.report["redaction"]["names"], json!(true));

    // names that are read: a simulator device, with a row of the file for a tag the device does not have
    let sim = project("redact-names", simulator(json!({"memory": {"K0": 12.5, "K1": 7}})));
    let expected = expect_file(&sim, "LEVEL,12.5\nBoilerHouse_Secret,1\n");
    let run = field_check(&sim, &["--redact-names", "--cycles", "2", "--expect", &expected], &[]);
    assert_eq!(run.code, 1, "{}", run.out);
    for text in [&run.out, &run.markdown, &run.report.to_string()] {
        for word in ["Plant A", "PLC1", "LEVEL", "COUNT", "MODE", "BoilerHouse_Secret"] {
            assert!(!text.contains(word), "{word:?} in:\n{text}");
        }
    }
    assert_eq!(run.report["expected"][0]["tag"], json!("tag-0001"));
    assert_eq!(run.report["expected"][1]["tag"], json!("(line 2 of the expected-values file)"));
    assert_eq!(run.report["expected"][1]["result"], json!("unknown_tag"));
    let names: Vec<&str> = run.report["tags"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(names, ["tag-0001", "tag-0002", "tag-0003", "tag-0004"]);

    // --no-redact: the report is the plain truth, and says so
    let run = field_check(&dir, &["--no-redact"], &env);
    assert_eq!(run.code, 1);
    assert_eq!(run.report["device"]["host"], json!("localhost"));
    assert_eq!(run.report["device"]["params"]["endpoint"], json!(endpoint));
    assert_eq!(run.report["device"]["params"]["password_env"], json!("FIELD_CHECK_PW"));
    assert_eq!(
        run.report["redaction"],
        json!({"enabled": false, "names": false, "replaced": [], "kept": ["everything: --no-redact was given"]})
    );
    assert!(run.out.contains("redaction: OFF (--no-redact)"), "{}", run.out);
    assert!(run.markdown.contains("> **Redaction: OFF (`--no-redact`).**") && run.markdown.contains("localhost"));
    // a secret itself is in no report: opentag never prints the value of a variable
    assert!(!run.report.to_string().contains("correct horse") && !run.out.contains("correct horse"));
}

#[test]
fn tags_that_are_never_good_or_flap_fail_the_read_step() {
    // every second read of the simulator fails, and one tag never decodes
    let params = json!({"memory": {"K0": 12.5, "K1": 7}, "fail_every_n_reads": 2, "bad_decode_tags": ["MODE"]});
    let dir = project("flapping", simulator(params));
    let run = field_check(&dir, &["--cycles", "6"], &[]);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    let r = &run.report;
    assert_eq!(r["failed_steps"], json!(["read"]));
    let read = step(r, "read");
    assert_eq!(read["verdict"], json!("fail"));
    assert_eq!((&read["data"]["never_good"], &read["data"]["flapping"]), (&json!(1), &json!(3)), "{read}");
    assert_eq!(read["data"]["good_in_every_cycle"], json!(0));
    let details: Vec<&str> = read["details"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(
        details
            .iter()
            .any(|d| d.starts_with("never good: MODE (CONST(\"auto\"), string): ") && d.contains("bad_decode x3")),
        "{details:?}"
    );
    assert!(details.iter().any(|d| d.starts_with("flapping: LEVEL (K0, float32): good in ")), "{details:?}");
    assert!(
        details.iter().any(|d| d.starts_with("device error in ") && d.contains("simulated read failure")),
        "{details:?}"
    );
    let tags = r["tags"].as_array().unwrap();
    let state = |name: &str| tags.iter().find(|t| t["name"] == name).unwrap()["state"].clone();
    assert_eq!(
        (state("MODE"), state("LEVEL"), state("RUN")),
        (json!("never_good"), json!("flapping"), json!("flapping"))
    );
    let level = tags.iter().find(|t| t["name"] == "LEVEL").unwrap();
    assert!(
        level["changes"].as_u64().unwrap() >= 1 && level["qualities"]["bad_comm"].as_u64().unwrap() >= 1,
        "{level}"
    );
    assert_eq!(step(r, "expect")["verdict"], json!("skipped"), "no file was given");
    assert!(
        run.markdown
            .contains("| `MODE` | `CONST(\"auto\")` | string | 6 | 0 | bad_comm x3, bad_decode x3 | **never_good** |"),
        "{}",
        run.markdown
    );
}

#[test]
fn a_tag_the_driver_rejects_is_a_warning_and_a_device_without_tags_cannot_pass() {
    let mut dev = simulator(json!({"memory": {"K0": 12.5, "K1": 7}}));
    dev["tags"].as_array_mut().unwrap().push(tag("BROKEN", "NOPE", "int16"));
    let dir = project("bad-config", dev);
    let expected = expect_file(&dir, "BROKEN,1\nLEVEL,12.5\n");
    let run = field_check(&dir, &["--cycles", "1", "--expect", &expected], &[]);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    let r = &run.report;
    assert_eq!(step(r, "config")["verdict"], json!("warning"));
    assert!(run.out.contains("WARNING  config     4 tags in 1 block"), "{}", run.out);
    assert!(run.out.contains("- bad_config BROKEN (NOPE, int16): unknown simulator address"), "{}", run.out);
    assert_eq!(step(r, "read")["verdict"], json!("pass"), "the tags the driver planned are all good");
    assert_eq!(r["timing"]["includes_connect"], json!(true), "one cycle: its time includes the connect");
    // a value that was expected and could not be read is a failure of the expect step
    assert_eq!(r["failed_steps"], json!(["expect"]));
    assert_eq!(r["expected"][0]["result"], json!("not_read"));
    assert!(r["expected"][0]["reason"].as_str().unwrap().starts_with("bad_config: unknown simulator address"));
    assert_eq!(r["tags"][4]["state"], json!("bad_config"));

    // without the file the run passes with a warning: exit 0
    let run = field_check(&dir, &["--cycles", "1"], &[]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(run.report["result"], json!("warning"));
    assert!(run.out.contains("result: PASS WITH WARNINGS"), "{}", run.out);

    // nothing to read is not a pass
    let dir = project("no-tags", device("simulator", "sim", 0, json!({}), json!([])));
    let run = field_check(&dir, &[], &[]);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert_eq!(run.report["failed_steps"], json!(["read"]));
    assert!(
        run.out.contains("FAIL     read       nothing was read: the device has no tag the driver can read"),
        "{}",
        run.out
    );
}

#[test]
fn a_check_that_cannot_run_exits_2_and_a_configuration_that_does_not_hold_the_device_fails() {
    let dir = project("cannot-run", simulator(json!({"memory": {"K0": 12.5, "K1": 7}})));
    // an expected-values file with a bad row: nothing runs, the line is named
    let bad = expect_file(&dir, "LEVEL,12.5\nCOUNT\n");
    let run = field_check(&dir, &["--expect", &bad], &[]);
    assert_eq!((run.code, run.out.as_str()), (2, ""), "{}", run.err);
    assert!(run.err.starts_with("field-check: ") && run.err.contains("expected.csv: line 2"), "{}", run.err);
    assert_eq!(run.report, Value::Null, "no report is written");
    let missing = dir.join("nope.csv").display().to_string();
    let run = field_check(&dir, &["--expect", &missing], &[]);
    assert_eq!(run.code, 2, "{}", run.err);
    assert!(run.err.contains("nope.csv"), "{}", run.err);
    let run = field_check(&dir, &["--cycles", "0"], &[]);
    assert_eq!(run.code, 2, "{}", run.err);
    assert!(run.err.contains("--cycles must be 1 to 100000"), "{}", run.err);
    // a report that cannot be written: the check ran, the exit code says the report is missing
    let run =
        field_check(&dir, &["--cycles", "1", "--report", &dir.join("no/such/dir/r.md").display().to_string()], &[]);
    assert_eq!(run.code, 2, "{}\n{}", run.out, run.err);
    assert!(
        run.out.contains("result: PASS") && run.err.contains("field-check: cannot write "),
        "{}\n{}",
        run.out,
        run.err
    );

    // a device the configuration does not have: the config step fails, the rest is skipped
    let out =
        Command::new(BIN).args(["field-check", "Plant A/NOPE", "--config"]).arg(dir.join("cfg")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("FAIL     config     no device \"Plant A/NOPE\" in the configuration"), "{text}");
    assert!(text.contains("skipped  connect    the device is not in the configuration"), "{text}");
    // a configuration that does not load
    let out = Command::new(BIN).args(["field-check", DEV, "--config"]).arg(dir.join("not-a-config")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("FAIL     config     ") && text.contains("result: FAIL (failed: config)"), "{text}");
    assert_eq!(STEPS.iter().filter(|s| text.contains(&format!("skipped  {s}"))).count(), 6, "{text}");
}
