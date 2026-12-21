//! A small SNMP agent for trying the web UI by hand: `cargo run -p opentag-testkit --example snmp_sim`.
//! Prints `listening on 127.0.0.1:<port>` and serves until it is killed; community `public`; two counters keep
//! changing. Loopback only.

use std::time::Duration;

use opentag_testkit::{SimValue, SnmpOptions, SnmpSim};

#[tokio::main]
async fn main() {
    let sim = SnmpSim::start(SnmpOptions::default())
        .await
        .expect("bind a loopback port")
        .with_system("Rack switch SW-1", "sw-1");
    for (i, name) in ["eth0", "eth1", "eth2"].iter().enumerate() {
        let n = i as u32 + 1;
        sim.set(&format!("1.3.6.1.2.1.2.2.1.1.{n}"), SimValue::Integer(i64::from(n)));
        sim.set(&format!("1.3.6.1.2.1.2.2.1.2.{n}"), SimValue::text(name));
        sim.set(&format!("1.3.6.1.2.1.2.2.1.10.{n}"), SimValue::Counter32(1000 * n));
        sim.set(&format!("1.3.6.1.2.1.2.2.1.16.{n}"), SimValue::Counter32(500 * n));
    }
    sim.set("1.3.6.1.2.1.2.1.0", SimValue::Integer(3));
    println!("listening on 127.0.0.1:{}", sim.port());
    let mut step = 0u32;
    loop {
        tokio::time::sleep(Duration::from_millis(700)).await;
        step += 1;
        sim.set("1.3.6.1.2.1.2.2.1.10.1", SimValue::Counter32(1000 + step * 37));
        sim.set("1.3.6.1.2.1.2.2.1.16.1", SimValue::Counter32(500 + step * 11));
    }
}
