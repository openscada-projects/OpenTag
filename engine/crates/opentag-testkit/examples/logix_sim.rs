//! A small ControlLogix simulator behind a counting proxy, for a live check by hand: prints the proxy's address (point an
//! `ab_logix` device at it), then every 5 seconds the CIP services seen so far and the values it holds.
//! `cargo run -p opentag-testkit --example logix_sim`. Loopback only; stop with Ctrl-C.

use std::collections::BTreeMap;

use opentag_testkit::{Atomic, CountingProxy, LogixSim};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let sim = LogixSim::start(&[
        ("Status", Atomic::Dint),
        ("SP", Atomic::Dint),
        ("Flow", Atomic::Real),
        ("Run", Atomic::Bool),
    ])
    .await?;
    sim.set_dint("Status", 1);
    sim.set_dint("SP", 100);
    let proxy = CountingProxy::start_eip(sim.addr()).await?;
    println!("logix proxy listening on {} (simulator behind it on {})", proxy.addr(), sim.addr());
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        let mut by_service: BTreeMap<u8, usize> = BTreeMap::new();
        for s in proxy.frames() {
            *by_service.entry(s).or_default() += 1;
        }
        println!(
            "CIP services {by_service:02x?}; non-read {:02x?}; SP={} Flow={} Run={}",
            proxy.non_read_frames(),
            sim.dint("SP"),
            sim.real("Flow"),
            sim.bool("Run")
        );
    }
}
