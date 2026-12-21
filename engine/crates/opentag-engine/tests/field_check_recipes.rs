//! The ready-made expectation files of `docs/commissioning/examples/` (D-509) run through the real `field-check` against
//! the testkit simulators: the recipes for "2-D array element order" and "date tag equals the controller's value" work as
//! written (the tag list loads, the expected-values file parses, a controller that behaves as the files say passes, and
//! one that keeps the elements in another order fails). This tests the recipe, not the controllers: the simulators keep
//! the order and the epoch the driver reads, so a pass here says nothing about a PLC.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use opentag_testkit::ads::*;
use opentag_testkit::{AdsOptions, AdsSim, Atomic, LogixSim, SimSymbol};
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_opentag-engine");
const DEV: &str = "Plant A/PLC1";

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/commissioning/examples").join(name)
}

/// A project of one device whose tags are the example's `<name>.tags.json`.
fn project(name: &str, driver: &str, port: u16, params: Value, tags_file: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("opentag-recipe-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("cfg")).unwrap();
    fs::write(dir.join("cfg/node.yaml"), "instance: recipe\nmqtt: {host: 127.0.0.1, port: 1, client_id: fc}\n")
        .unwrap();
    let tags: Value = serde_json::from_str(&fs::read_to_string(example(tags_file)).unwrap()).unwrap();
    let device = json!({"id": DEV, "channel": "Plant A", "name": "PLC1", "driver": driver, "host": "127.0.0.1",
        "port": port, "scan_ms": 1000, "min_scan_ms": 100, "timeout_ms": 1000, "retries": 0, "params": params,
        "tags": tags});
    let project =
        json!({"version": 2, "revision": 1, "name": "x", "channels": [{"name": "Plant A", "devices": [device]}]});
    fs::write(dir.join("cfg/project.json"), project.to_string()).unwrap();
    dir
}

/// `field-check` with the example's expected values; the exit code, the text it printed and the JSON report.
async fn check(dir: PathBuf, csv: &str) -> (i32, String, Value) {
    let csv = example(csv);
    let json_file = dir.join("report.json");
    let cfg = dir.join("cfg");
    let out = tokio::task::spawn_blocking(move || {
        Command::new(BIN)
            .args(["field-check", DEV, "--interval-ms", "0", "--cycles", "3", "--config"])
            .arg(cfg)
            .arg("--expect")
            .arg(csv)
            .arg("--json")
            .arg(&json_file)
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    let report = fs::read(dir.join("report.json")).ok().map_or(Value::Null, |b| serde_json::from_slice(&b).unwrap());
    (
        out.status.code().unwrap_or(-1),
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)),
        report,
    )
}

fn verdict(report: &Value, id: &str) -> String {
    report["steps"].as_array().unwrap().iter().find(|s| s["step"] == id).unwrap()["verdict"].as_str().unwrap().into()
}

fn grid(sim: &LogixSim, ninety_nine_at: usize, seven_at: usize) {
    sim.add_grid("OpenTagGrid", Atomic::Dint, &[3, 4]);
    let mut v = [0i32; 12];
    v[ninety_nine_at] = 99;
    v[seven_at] = 7;
    sim.set_elements("OpenTagGrid", &v.iter().flat_map(|i| i.to_le_bytes()).collect::<Vec<_>>());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_2d_array_recipe_passes_on_a_controller_with_the_last_index_fastest_and_fails_on_the_other_order() {
    // [1,2] is element 6 and [2,0] element 8 when the last index varies fastest
    let sim = LogixSim::start_full(&[], &[]).await.unwrap();
    grid(&sim, 6, 8);
    let dir = project("grid-ok", "ab_logix", sim.addr().port(), json!({}), "logix-2d-array-order.tags.json");
    let (code, text, report) = check(dir, "logix-2d-array-order.csv").await;
    assert_eq!((code, verdict(&report, "expect").as_str()), (0, "pass"), "{text}");

    // the same two values placed where a first-index-fastest memory would hold [1,2] and [2,0] (column * 3 + row): with the
    // simulator's own addressing the element reads now find 0, and every line of the expected file fails with both
    // values printed. (On a real controller the element reads, which name [r,c] themselves, and the block read are the
    // two things this file sets side by side; a simulator cannot have them disagree.)
    let sim = LogixSim::start_full(&[], &[]).await.unwrap();
    grid(&sim, 2 * 3 + 1, 2);
    let dir = project("grid-other", "ab_logix", sim.addr().port(), json!({}), "logix-2d-array-order.tags.json");
    let (code, text, report) = check(dir, "logix-2d-array-order.csv").await;
    assert_eq!((code, verdict(&report, "expect").as_str()), (1, "fail"), "{text}");
    assert!(text.contains("GRID"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_logix_date_recipe_passes_when_the_lint_is_the_expected_instant() {
    let sim = LogixSim::start(&[("OpenTagStamp", Atomic::Lint)]).await.unwrap();
    sim.set_lint("OpenTagStamp", 1_794_824_100_123_456);
    let dir = project("logix-date", "ab_logix", sim.addr().port(), json!({}), "logix-date.tags.json");
    let (code, text, report) = check(dir, "logix-date.csv").await;
    assert_eq!((code, verdict(&report, "expect").as_str()), (0, "pass"), "{text}");
    // a controller that counts from another epoch fails it, with both values printed
    sim.set_lint("OpenTagStamp", 1_794_824_100_123_456 - 946_684_800_000_000);
    let dir = project("logix-date-2", "ab_logix", sim.addr().port(), json!({}), "logix-date.tags.json");
    let (code, text, _) = check(dir, "logix-date.csv").await;
    assert_eq!(code, 1, "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_ads_date_recipe_passes_with_the_constants_it_names() {
    let sim = AdsSim::start(AdsOptions::default()).await.unwrap();
    let g = GROUP_DATA;
    sim.add_symbol(SimSymbol::new("MAIN.tFixed", "DT", g, 0, 4, ADST_UINT32));
    sim.add_symbol(SimSymbol::new("MAIN.tLate", "DT", g, 4, 4, ADST_UINT32));
    sim.add_symbol(SimSymbol::new("MAIN.ltFixed", "LDT", g, 8, 8, ADST_UINT64));
    sim.add_symbol(SimSymbol::new("MAIN.tmFixed", "TIME", g, 16, 4, ADST_UINT32));
    sim.add_symbol(SimSymbol::new("MAIN.todFixed", "TOD", g, 20, 4, ADST_UINT32));
    sim.set_u32(g, 0, 1_794_824_100);
    sim.set_u32(g, 4, 2_208_988_800);
    sim.set_memory(g, 8, &(1_794_824_100u64 * 1_000_000_000 + 123_456_789).to_le_bytes());
    sim.set_u32(g, 16, 90_000);
    sim.set_u32(g, 20, 86_399_999);
    let dir =
        project("ads-date", "ads", sim.port(), json!({"ams_net_id": "127.0.0.1.1.1"}), "ads-date-and-time.tags.json");
    let (code, text, report) = check(dir, "ads-date-and-time.csv").await;
    assert_eq!((code, verdict(&report, "expect").as_str()), (0, "pass"), "{text}");
}
