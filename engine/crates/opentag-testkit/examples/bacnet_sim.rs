//! A small BACnet/IP device for trying the web UI by hand: `cargo run -p opentag-testkit --example bacnet_sim`.
//! Prints `listening on 127.0.0.1:<port>` and serves until it is killed; two values keep changing. Loopback only.

use std::time::Duration;

use opentag_bacnet::names::{self, property};
use opentag_bacnet::{BacValue, ObjectId};
use opentag_testkit::bacnet::Prop;
use opentag_testkit::{BacnetOptions, BacnetSim};

#[tokio::main]
async fn main() {
    let sim = BacnetSim::start(BacnetOptions::default()).await.expect("bind a loopback port");
    sim.analog(names::ANALOG_INPUT, 1, "ZoneTemp", 21.5, 62);
    sim.analog(names::ANALOG_INPUT, 2, "OutsideTemp", 4.25, 62);
    sim.analog(names::ANALOG_OUTPUT, 1, "ValvePosition", 40.0, 98);
    sim.analog(names::ANALOG_VALUE, 3, "ZoneSetpoint", 22.0, 62);
    sim.analog(names::ANALOG_VALUE, 4, "SupplyFlow", 1250.0, 84);
    sim.binary(names::BINARY_INPUT, 1, "FanRunning", true);
    sim.binary(names::BINARY_VALUE, 2, "Occupied", false);
    sim.multistate(names::MULTI_STATE_VALUE, 4, "Season", 3, &["Spring", "Summer", "Autumn", "Winter"]);
    sim.add(ObjectId::new(17, 1), [(property::OBJECT_NAME, Prop::One(BacValue::Text("WeekPlan".into())))]);
    println!("listening on 127.0.0.1:{}", sim.port());
    let mut step = 0u32;
    loop {
        tokio::time::sleep(Duration::from_millis(700)).await;
        step += 1;
        sim.present_value(ObjectId::new(names::ANALOG_INPUT, 1), BacValue::Real(21.0 + (step % 8) as f32 * 0.25));
        sim.present_value(ObjectId::new(names::BINARY_INPUT, 1), BacValue::Enumerated(u32::from(step % 10 < 7)));
    }
}
