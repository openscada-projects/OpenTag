//! A Modbus TCP slave behind a counting proxy, for a live check by hand: prints the proxy's address (point a
//! `modbus_tcp` device at it), then every 5 seconds the requests seen so far by function code and the registers it
//! holds. `cargo run -p opentag-testkit --example modbus_slave`. Loopback only; stop with Ctrl-C.

use std::collections::BTreeMap;

use opentag_testkit::{CountingProxy, ModbusSlave};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let slave = ModbusSlave::start().await?;
    slave.set_holding(0, 100); // 400001
    slave.set_holding(39, 1); // 400040
    let proxy = CountingProxy::start(slave.addr()).await?;
    println!("modbus proxy listening on {} (slave behind it on {})", proxy.addr(), slave.addr());
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        let mut by_fc: BTreeMap<u8, usize> = BTreeMap::new();
        for fc in proxy.frames() {
            *by_fc.entry(fc).or_default() += 1;
        }
        println!(
            "frames by function code {by_fc:?}; non-read {:?}; 400001={} 400010={} 400011={} coil5={}",
            proxy.non_read_frames(),
            slave.holding(0),
            slave.holding(9),
            slave.holding(10),
            slave.coil(4)
        );
    }
}
