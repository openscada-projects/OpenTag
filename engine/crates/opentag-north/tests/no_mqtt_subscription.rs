//! MQTT cannot write to a PLC (RFC 0002 §14.3): the SubDevice JSON and IoT Gateway publisher only publishes. The one MQTT
//! subscription in the engine is Sparkplug's NCMD/DCMD/STATE in `north/sparkplug`, which executes nothing but a Rebirth
//! (its command vectors test that every other metric is refused). This test fails if the publisher crate ever subscribes.

use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn the_mqtt_publisher_never_subscribes() {
    let mut files = Vec::new();
    rust_files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
    assert!(files.len() >= 3, "the scan found only {} files", files.len());
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        for (n, line) in text.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            // the in-process change bus is `store.subscribe(agent)`, which is not MQTT
            let mqtt = code.contains("client.subscribe")
                || code.contains("subscribe_many")
                || code.contains("QoS::") && code.contains("subscribe");
            assert!(!mqtt, "{}:{}: the MQTT publisher subscribes: {code}", f.display(), n + 1);
        }
    }
}
