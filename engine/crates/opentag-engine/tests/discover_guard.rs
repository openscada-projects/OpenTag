//! What the sources have to hold for the promises about a search for devices (D-755): one question, to one address at a time, from one
//! place, and never a broadcast.

use opentag_testkit::guard;

/// The loop, below the workspace.
const LOOP: &str = "crates/opentag-engine/src/discover.rs";

#[test]
fn a_search_sends_in_one_place_and_only_to_one_address_at_a_time() {
    let mut files = guard::sources(env!("CARGO_MANIFEST_DIR"));
    files.retain(|f| f.name.contains("discover"));
    for (once, why) in [
        ("UdpSocket::", "it has one socket"),
        ("send_to(", "which sends in one place"),
        ("net.send(", "and the loop asks in one place, after its checks"),
    ] {
        assert_eq!(guard::count(&files, once), [("discover.rs", 1)], "{why}");
    }
    guard::assert_never_named(
        &files,
        &["set_broadcast", "connect(", "join_multicast", "TcpStream", "TcpSocket", "socket2"],
        "a search opens no connection and sends no broadcast and no multicast",
    );
}

#[test]
fn nobody_but_the_loop_can_send_the_question() {
    let mut files: Vec<_> = ["crates", "drivers", "north"].into_iter().flat_map(guard::sources_in).collect();
    assert_eq!(guard::count(&files, "search.question"), [(LOOP, 1)]);
    // whoever wants to look for devices gets the question from the registry, and the registry gives it to the loop
    assert_eq!(guard::count(&files, "drivers::discovery("), [(LOOP, 1)]);
    files.retain(|f| f.name != "crates/opentag-drivers/src/lib.rs");
    guard::assert_never_named(&files, &["discover::SEARCH"], "a driver's question is given out by the registry alone");
}

#[test]
fn no_driver_but_bacnet_may_send_broadcasts() {
    let drivers = guard::sources_in("drivers");
    assert_eq!(guard::named_in(&drivers, "set_broadcast"), ["drivers/bacnet_ip/src/conn.rs"]);
}
