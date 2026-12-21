//! Browse and tag generation end to end (API-29, DEV-12, TAG-09): a real `opentag-engine run` on a v1 config, a small
//! ControlLogix simulator behind a counting proxy, and the REST routes over plain HTTP. The proxy counts every CIP
//! service: browsing and generating put no write frame on the wire. A Modbus device says why it cannot browse (without
//! trying to connect), and a device that is not saved yet can be browsed by the wizard's route.

use std::time::{Duration, Instant};

use opentag_testkit::{Atomic, CountingProxy, LogixSim};
use serde_json::{json, Value};

mod common;
use common::Node;

const DEV: &str = "Plant/CLX";

/// The node with these channels as its project (and the harness's `node.yaml` without its `writes:` section).
fn project_node(name: &str, devices: Value) -> Node {
    let node = Node::prepare(name, json!({"version": 2, "revision": 1, "name": "x", "channels": []}), false);
    let cfg = node.dir.join("cfg");
    let yaml = std::fs::read_to_string(cfg.join("node.yaml")).unwrap();
    let yaml: String = yaml.lines().take_while(|l| !l.starts_with("writes:")).map(|l| format!("{l}\n")).collect();
    std::fs::write(cfg.join("node.yaml"), yaml).unwrap();
    std::fs::write(
        cfg.join("project.json"),
        json!({"version": 2, "revision": 1, "name": "x", "channels": devices}).to_string(),
    )
    .unwrap();
    node
}

fn device(id: &str, driver: &str, port: u16, tags: Value) -> Value {
    let (channel, name) = id.split_once('/').unwrap();
    json!({"id": id, "channel": channel, "name": name, "driver": driver, "host": "127.0.0.1", "port": port,
           "scan_ms": 1000, "min_scan_ms": 100, "timeout_ms": 500, "retries": 0, "tags": tags})
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !ok() {
        assert!(t0.elapsed() < Duration::from_secs(30), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn names(v: &Value) -> Vec<String> {
    v["nodes"].as_array().unwrap().iter().map(|n| n["name"].as_str().unwrap().to_string()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn browse_a_logix_controller_and_generate_its_tags_without_a_write_on_the_wire() {
    let sim =
        LogixSim::start(&[("SP", Atomic::Dint), ("Flow", Atomic::Real), ("Run", Atomic::Bool), ("Mode", Atomic::Int)])
            .await
            .unwrap();
    sim.set_dint("SP", 7);
    sim.set_real("Flow", 2.5);
    let proxy = CountingProxy::start_eip(sim.addr()).await.unwrap();
    let port = proxy.addr().port();
    let mut node = project_node(
        "browse-e2e",
        json!([{"name": "Plant", "devices": [
            device(DEV, "ab_logix", port, json!([{"name": "Existing", "address": "SP", "dtype": "int32"}])),
            device("Plant/MB", "modbus_tcp", 1, json!([])),
            device("Plant/OFF", "ab_logix", port, json!([])),
        ]}]),
    );
    node.start();
    wait_for("the first read", || node.value(DEV, "Existing") == json!(7));

    // GET and POST browse (admin only; the viewer is refused)
    assert_eq!(node.http("GET", &format!("/api/v1/devices/{DEV}/browse"), "vera", None).0, 403);
    let (st, b) = node.http("GET", &format!("/api/v1/devices/{DEV}/browse"), "ada", None);
    assert_eq!(st, 200, "{b}");
    assert_eq!(names(&b), ["Flow", "Mode", "Run", "SP"]);
    let sp = b["nodes"].as_array().unwrap().iter().find(|n| n["name"] == "SP").unwrap();
    assert_eq!((sp["dtype"].clone(), sp["address"].clone()), (json!("int32"), json!("SP")));
    assert_eq!((sp["present"].clone(), sp["tag"].clone()), (json!(true), json!("Existing")), "the tag the device has");
    let (st, b2) = node.http("POST", &format!("/api/v1/devices/{DEV}/browse"), "ada", Some(&json!({"depth": 2})));
    assert_eq!((st, names(&b2)), (200, names(&b)));
    assert_eq!(node.http("GET", &format!("/api/v1/devices/{DEV}/browse?depth=0"), "ada", None).0, 422);
    assert_eq!(node.http("GET", "/api/v1/devices/Plant/NOPE/browse", "ada", None).0, 404);

    // a device that is in the files but not polled is browsed over a one-off connection
    let (st, off) = node.http("GET", "/api/v1/devices/Plant/OFF/browse", "ada", None);
    assert_eq!((st, names(&off)), (200, names(&b)), "{off}");

    // Modbus has no browse service: the reason, not a connect error
    let (st, mb) = node.http("GET", "/api/v1/devices/Plant/MB/browse", "ada", None);
    assert_eq!(st, 409, "{mb}");
    assert!(mb["detail"].as_str().unwrap().contains("modbus_tcp: Modbus has no browse service"), "{mb}");

    // the wizard browses a device that is not saved
    let unsaved = device("New/PLC", "ab_logix", port, json!([]));
    let (st, u) = node.http("POST", "/api/v1/devices/browse", "ada", Some(&json!({"device": unsaved})));
    assert_eq!((st, names(&u)), (200, names(&b)), "{u}");
    let (st, u) = node.http("POST", "/api/v1/devices/browse", "ada", Some(&json!({"device": {"id": "X"}})));
    assert_eq!(st, 422, "{u}");

    // generate the browsed tags: a dry run first, then one audited write
    let tags: Vec<Value> = b["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| json!({"name": n["name"], "address": n["address"], "dtype": n["dtype"]}))
        .collect();
    let path = format!("/api/v1/devices/{DEV}/tags:generate");
    let (st, dry) = node.http("POST", &path, "ada", Some(&json!({"tags": tags, "on_duplicate": "skip"})));
    assert_eq!(st, 200, "{dry}");
    assert_eq!(
        (dry["dry_run"].clone(), dry["summary"]["new"].clone(), dry["summary"]["invalid"].clone()),
        (json!(true), json!(4), json!(0))
    );
    let rev = dry["revision"].as_str().unwrap().to_string();
    let (st, done) = node
        .try_http(
            "POST",
            &path,
            Some("ada"),
            &[("If-Match", format!("\"{rev}\""))],
            Some(&json!({"tags": tags, "on_duplicate": "skip", "dry_run": false})),
        )
        .unwrap();
    assert_eq!(st, 200, "{done}");
    // duplicates are by tag name: `SP` is new although the tag `Existing` reads the same address (the browse said so with `present`)
    assert_eq!(done["data"]["added"].as_array().unwrap().len(), 4, "{done}");
    assert_eq!(done["data"]["skipped"], json!([]));
    // the tags are in the files, and a template adds a range of them
    let (_, list) = node.http("GET", &format!("/api/v1/devices/{DEV}/tags"), "vera", None);
    assert_eq!(list["tags"].as_array().unwrap().len(), 5);
    let (st, tpl) = node.http(
        "POST",
        &path,
        "ada",
        Some(&json!({"template": {"name": "Arr{n}", "address": [{"text": "Arr["}, {"range": {"from": 0, "to": 2}}, {"text": "]"}],
                    "dtype": "int32", "group": "Arrays"}})),
    );
    assert_eq!(st, 200, "{tpl}");
    assert_eq!(tpl["tags"][0]["name"], "Arrays.Arr1");
    assert_eq!(tpl["tags"][0]["address"], "Arr[0]");
    assert_eq!(tpl["summary"]["new"], 3);

    // after a reload the engine polls the generated tags and reads them
    assert_eq!(node.http("POST", "/api/v1/reload", "ada", None).0, 200);
    wait_for("the generated tags", || node.value(DEV, "Flow") == json!(2.5));

    // the command line: a tree, the proposed tags as a file, and a template preview
    let cfg = node.dir.join("cfg");
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_opentag-engine"))
            .args(args)
            .arg("--config")
            .arg(&cfg)
            .current_dir(&node.dir)
            .output()
            .unwrap()
    };
    let tree = run(&["browse", DEV]);
    let tree_text = String::from_utf8_lossy(&tree.stdout).to_string();
    assert!(tree.status.success(), "{tree_text} {}", String::from_utf8_lossy(&tree.stderr));
    assert!(tree_text.contains("Flow") && tree_text.contains("float32"), "{tree_text}");
    let file = node.dir.join("found.json");
    let out = run(&["browse", DEV, "--out", file.to_str().unwrap()]);
    assert!(out.status.success());
    let found: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(found.as_array().unwrap().len(), 4);
    let tpl = node.dir.join("tpl.json");
    std::fs::write(
        &tpl,
        json!({"name": "Q{n}", "address": [{"range": {"from": 0, "to": 1}}], "dtype": "int32"}).to_string(),
    )
    .unwrap();
    let gen = run(&["tags", "generate", DEV, tpl.to_str().unwrap()]);
    let gen_text = String::from_utf8_lossy(&gen.stdout).to_string();
    // `0` and `1` are not Logix symbols: the planner says so and the command exits 3
    assert_eq!(gen.status.code(), Some(3), "{gen_text}");
    assert!(gen_text.contains("invalid") && gen_text.contains("2 tags, 2 new, 2 invalid"), "{gen_text}");

    // nothing in all of this wrote to the controller
    assert!(proxy.non_read_frames().is_empty(), "write frames: {:?}", proxy.non_read_frames());
    let audit = std::fs::read_to_string(node.dir.join("audit.jsonl")).unwrap();
    assert!(audit.contains("tag.generate"), "{audit}");
    node.stop();
}

/// Settings no device can run with are refused by the write routes of a real engine, field by field (D-243), and the
/// driver's own refusal of a parameter comes back at `params`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn device_writes_refuse_what_no_device_can_run_with() {
    let mut node = project_node("limits-e2e", json!([{"name": "Plant", "devices": []}]));
    node.start();
    let post = |body: &Value| {
        let (_, status) = node.http("GET", "/api/v1/project/status", "vera", None);
        let rev = format!("\"{}\"", status["revision"].as_str().unwrap());
        node.try_http("POST", "/api/v1/channels/Plant/devices", Some("ada"), &[("If-Match", rev)], Some(body)).unwrap()
    };
    let (st, e) =
        post(&json!({"name": "A", "driver": "modbus_tcp", "host": "192.0.2.1", "port": 70000, "retries": -1}));
    assert_eq!(st, 422, "{e}");
    assert_eq!(e["detail"][0]["loc"], json!(["port"]), "{e}");
    assert_eq!(e["detail"][1]["loc"], json!(["retries"]), "{e}");
    let (st, e) = post(
        &json!({"name": "A", "driver": "modbus_tcp", "host": "192.0.2.1", "port": 502, "params": {"zero_based": "maybe"}}),
    );
    assert_eq!(st, 422, "{e}");
    assert_eq!(e["detail"][0]["loc"], json!(["params"]), "{e}");
    assert!(e["detail"][0]["msg"].as_str().unwrap().contains("zero_based"), "{e}");
    let (st, ok) = post(
        &json!({"name": "A", "driver": "modbus_tcp", "host": "192.0.2.1", "port": 502, "params": {"zero_based": false}}),
    );
    assert_eq!(st, 201, "{ok}");
    let (st, ok) = post(&json!({"name": "S", "driver": "simulator", "host": "sim", "port": 0}));
    assert_eq!(st, 201, "{ok}");
    node.stop();
}
