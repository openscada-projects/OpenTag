//! A small DNP3 outstation (address 4, master 3) for trying the web UI by hand:
//! `cargo run -p opentag-testkit --example dnp3_outstation_sim [port]`. Prints `listening on 127.0.0.1:<port>` and
//! serves until it is killed; a few points change every second and queue events. Loopback only.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use opentag_testkit::dnp3::{Type, COMM_LOST, ONLINE};
use opentag_testkit::Dnp3Outstation;

#[tokio::main]
async fn main() {
    let outstation = Dnp3Outstation::start(4, 3).await.expect("bind a loopback port");
    for (i, value) in [231.5, 229.75, 12.25, 49.98].into_iter().enumerate() {
        outstation.set(Type::Analog, i as u16, value, ONLINE);
        outstation.configure(Type::Analog, i as u16, 5, 7, 2);
    }
    outstation.set(Type::Binary, 0, 1.0, ONLINE);
    outstation.set(Type::Binary, 1, 0.0, ONLINE);
    outstation.set(Type::Binary, 2, 1.0, ONLINE | COMM_LOST);
    outstation.set(Type::DoubleBit, 0, 2.0, ONLINE);
    outstation.set(Type::Counter, 0, 1200.0, ONLINE);
    outstation.set(Type::FrozenCounter, 0, 1180.0, ONLINE);
    outstation.set(Type::AnalogOutput, 0, 50.0, ONLINE);
    println!("listening on 127.0.0.1:{}", outstation.port());
    let mut n = 0u32;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        n += 1;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        outstation.change(Type::Analog, 2, 12.25 + f64::from(n % 8) / 4.0, ONLINE, now);
        outstation.change(Type::Counter, 0, 1200.0 + f64::from(n), ONLINE, now);
    }
}
