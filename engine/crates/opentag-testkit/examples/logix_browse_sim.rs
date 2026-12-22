//! A small ControlLogix simulator for trying the web UI by hand: `cargo run -p opentag-testkit --example logix_browse_sim`.
//! Prints `listening on 127.0.0.1:<port>` and serves until it is killed. Loopback only.

use opentag_testkit::{Atomic, LogixSim};

#[tokio::main]
async fn main() {
    let sim = LogixSim::start_full(
        &[
            ("SP", Atomic::Dint),
            ("Flow", Atomic::Real),
            ("Run", Atomic::Bool),
            ("Mode", Atomic::Int),
            ("Program:Main.Count", Atomic::Dint),
            ("Program:Main.Speed", Atomic::Real),
            ("Program:Main.Alarm", Atomic::Bool),
        ],
        &[("Levels", Atomic::Int, 8), ("Temps", Atomic::Real, 4)],
    )
    .await
    .expect("bind a loopback port");
    sim.set_dint("SP", 120);
    sim.set_real("Flow", 12.5);
    sim.set_bool("Run", true);
    sim.set_int("Mode", 2);
    sim.set_dint("Program:Main.Count", 4711);
    sim.set_real("Program:Main.Speed", 1480.0);
    println!("listening on {}", sim.addr());
    std::future::pending::<()>().await;
}
