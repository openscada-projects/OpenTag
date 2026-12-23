//! MQTT cannot write to a PLC (RFC 0002 section 14.3): the SubDevice JSON and IoT Gateway publisher only publishes. Two files of
//! the engine subscribe to something: Sparkplug's edge node to NCMD, DCMD and STATE, and it executes nothing but a Rebirth (its
//! command vectors test that every other metric is refused), and the witness of a pair to the topic of its lease (RFC 0003). This
//! test fails when a third one does.

use opentag_testkit::guard::{self, named_in, Source};

#[test]
fn only_sparkplug_and_the_witness_of_a_pair_subscribe() {
    let mut mqtt: Vec<Source> = ["crates", "drivers", "north"].into_iter().flat_map(guard::sources_in).collect();
    // whoever uses the client, and not the broker of the test tools
    mqtt.retain(|f| ["rumqttc", "AsyncClient", "QoS"].iter().any(|word| f.code.contains(word)));
    mqtt.retain(|f| !f.name.starts_with("crates/opentag-testkit/"));
    assert!(mqtt.iter().any(|f| f.name == "crates/opentag-north/src/mqtt.rs"), "the publisher is not among them");
    assert_eq!(
        named_in(&mqtt, "ubscribe"),
        ["crates/opentag-engine/src/redundancy/witness_mqtt.rs", "north/sparkplug/src/node.rs"]
    );
}
