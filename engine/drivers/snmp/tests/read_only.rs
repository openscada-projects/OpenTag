//! The read-only guard (ADR-0008, ADR-0004 section 5, D-360). `snmp2` has a `set`; this driver must never call it.
//! The driver can reach the session only through `conn.rs`, so the test reads every source file of the crate and fails
//! when one names a write (a SET request, an inform, a trap), and checks that the session methods `conn.rs` calls are
//! the three reads and the v3 engine discovery, nothing else.

use opentag_testkit::guard::{self, count, file, named_in, Source};

fn sources() -> Vec<Source> {
    guard::sources(env!("CARGO_MANIFEST_DIR"))
}

/// The one file that receives notifications (D-500): it may name a trap and an InformRequest, because it receives them and
/// answers an authenticated inform with a Response. Every other file is held to the old rule.
const RECEIVER: &str = "trap.rs";

#[test]
fn no_source_names_a_write() {
    let rule = "the SNMP driver is read-only (ADR-0008)";
    let mut files = sources();
    guard::assert_never_named(
        &files,
        &[".set(", "build_set", "SetRequest", "MSG_SET", "build_trap", "build_inform"],
        rule,
    );
    // the receiver names what it receives
    files.retain(|f| f.name != RECEIVER);
    guard::assert_never_named(&files, &["InformRequest", "MSG_INFORM", "Trap"], rule);
}

/// D-500: the driver may send exactly one datagram that is not a GET, GETNEXT or GETBULK, the Response to an authenticated
/// InformRequest, and only `trap.rs` can send it. The test counts what could put a datagram on a socket.
#[test]
fn the_only_datagram_the_receiver_sends_is_the_response_to_an_inform() {
    let files = sources();
    let senders: Vec<_> =
        ["send_to(", ".send(", "send_vectored(", "try_send"].iter().flat_map(|s| count(&files, s)).collect();
    assert_eq!(senders, [(RECEIVER, 1)], "only {RECEIVER} may send a datagram, in one place");

    // it sits in `acknowledge`, which takes bytes that `response_to_inform` made and is called from one place
    let receiver = file(&files, RECEIVER);
    assert!(receiver.item("async fn acknowledge").contains("send_to("), "the send is not in acknowledge");
    assert_eq!(receiver.code.matches("acknowledge(").count(), 2, "acknowledge is defined once and called once");
    // the PDU types the receiver names: the four it receives, the Response it answers with, nothing else
    for pdu in ["0xa0", "0xa1", "0xa3", "0xa5", "0xa8"] {
        assert!(
            !receiver.code.contains(pdu),
            "{RECEIVER} names the PDU type {pdu}: it may name only 0xa2, 0xa4, 0xa6 and 0xa7"
        );
    }
    // the Response is made in one place, from the received bytes, by changing the PDU type of an inform
    assert_eq!(receiver.code.matches("PDU_RESPONSE").count(), 2, "the Response PDU type is defined and used once");
    assert!(receiver.code.contains("out[n.pdu_at] = PDU_RESPONSE"));
}

#[test]
fn the_session_is_only_asked_to_read() {
    let files = sources();
    let conn = &file(&files, "conn.rs").code;
    let mut called: Vec<&str> = Vec::new();
    // `session.method(` on the local session (`self.session` is the Option that holds it)
    for (at, session) in conn.match_indices("session.") {
        if !conn[..at].ends_with("self.") {
            let method = &conn[at + session.len()..];
            called.push(method.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap());
        }
    }
    called.sort();
    called.dedup();
    assert_eq!(called, ["get_many", "getbulk", "getnext", "init"], "conn.rs calls other session methods");
    // and nothing outside conn.rs can reach a session
    assert_eq!(named_in(&files, "AsyncSession"), ["conn.rs"]);
    assert!(named_in(&files, "SyncSession").iter().all(|name| *name == "conn.rs"));
}
