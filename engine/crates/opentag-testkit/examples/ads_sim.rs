//! A small TwinCAT ADS device for trying the web UI by hand: `cargo run -p opentag-testkit --example ads_sim`.
//! Prints `listening on 127.0.0.1:<port>` and serves until it is killed. AMS NetId 127.0.0.1.1.1, port 851; a program
//! MAIN with a counter, a temperature, a pump structure and an array, and a global variable list. Loopback only.

use std::time::Duration;

use opentag_testkit::ads::{ADST_BIGTYPE, ADST_BIT, ADST_INT16, ADST_REAL32, ADST_STRING, ADST_UINT32, GROUP_DATA};
use opentag_testkit::{AdsOptions, AdsSim, SimField, SimSymbol, SimType};

#[tokio::main]
async fn main() {
    let sim = AdsSim::start(AdsOptions::default()).await.expect("bind a loopback port");
    let g = GROUP_DATA;
    sim.add_symbol(SimSymbol::new("MAIN.nCounter", "UDINT", g, 0, 4, ADST_UINT32).comment("counts every scan"));
    sim.add_symbol(
        SimSymbol::new("MAIN.rTemperature", "REAL", g, 4, 4, ADST_REAL32).comment("tank temperature, deg C"),
    );
    sim.add_symbol(SimSymbol::new("MAIN.stPump", "ST_Pump", g, 16, 12, ADST_BIGTYPE));
    sim.add_symbol(SimSymbol::new("MAIN.aLevels", "ARRAY [1..3] OF INT", g, 32, 6, ADST_BIGTYPE));
    sim.add_symbol(SimSymbol::new("GVL.sName", "STRING(20)", g, 48, 21, ADST_STRING).comment("line name"));
    sim.add_symbol(SimSymbol::new("GVL.bRunning", "BOOL", g, 72, 1, ADST_BIT));
    sim.add_type(SimType::structure(
        "ST_Pump",
        12,
        vec![
            SimField::new("rSpeed", "REAL", 0, 4, ADST_REAL32),
            SimField::new("bOn", "BOOL", 4, 1, ADST_BIT),
            SimField::new("nStarts", "UINT", 6, 2, 18),
        ],
    ));
    sim.add_type(SimType::array("ARRAY [1..3] OF INT", "INT", 6, &[(1, 3)]));
    sim.set_f32(g, 4, 21.5);
    sim.set_f32(g, 16, 1450.0);
    sim.set_memory(g, 20, &[1]);
    sim.set_u16(g, 22, 12);
    for (i, v) in [310u16, 295, 280].iter().enumerate() {
        sim.set_u16(g, 32 + 2 * i as u32, *v);
    }
    sim.set_string(g, 48, "Line 1", 21);
    sim.set_memory(g, 72, &[1]);
    let _ = ADST_INT16;
    println!("listening on 127.0.0.1:{}", sim.port());
    let mut n = 0u32;
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        n += 1;
        sim.set_u32(g, 0, n);
        sim.set_f32(g, 4, 21.5 + (n % 10) as f32 * 0.1);
    }
}
