//! How the devices of this driver are found (D-755): the question List Identity of EtherNet/IP, over UDP, and what an answer to it
//! says. There is no socket in here: the engine asks, and decides whom and how fast.
//!
//! List Identity needs no connection and no session, changes nothing in a device, and has no field a value could stand in. Every
//! device that speaks EtherNet/IP is expected to answer it, also a drive, a switch or the PLC of another maker. So an answer says
//! as well which driver can read the device (`driver_for`).

use serde_json::{json, Map, Value as Json};

use opentag_core::discover::{Found, Search};

use crate::cip::{self, Identity};

pub static SEARCH: Search = Search { port: 44818, question: &QUESTION, read };

/// All that a search sends: a List Identity request, which is an encapsulation header without data. Its sender context has the
/// longest time in ms that a device may wait before it answers (500), and the text `OpnTag`, for whoever looks at the network
/// and wonders who asks.
const QUESTION: [u8; cip::ENCAP_HEADER_LEN] = [
    0x63, 0x00, // the command
    0x00, 0x00, // the length of the data
    0x00, 0x00, 0x00, 0x00, // no session
    0x00, 0x00, 0x00, 0x00, // status
    0xF4, 0x01, b'O', b'p', b'n', b'T', b'a', b'g', // the sender context
    0x00, 0x00, 0x00, 0x00, // options
];

/// The most characters of a text of a device that are shown.
const MAX_TEXT: usize = 64;

/// The vendor id of Rockwell Automation.
const ROCKWELL: u16 = 1;
/// The device type of a programmable logic controller.
const PLC: u16 = 0x0E;
/// How the catalogue numbers of SLC 500 (1747), MicroLogix (1761 to 1766) and PLC-5 (1785) begin. They have data files and no
/// tags.
const PCCC: [&str; 7] = ["1747-", "1761-", "1762-", "1763-", "1764-", "1766-", "1785-"];

/// What a datagram says that came back, `None` when it is no whole answer to the question. It comes from any device of the
/// network, so it may hold anything.
fn read(datagram: &[u8]) -> Option<Found> {
    let header = cip::parse_encap_header(datagram).ok()?;
    if header.command != cip::CMD_LIST_IDENTITY || header.status != 0 {
        return None;
    }
    let body = datagram[cip::ENCAP_HEADER_LEN..].get(..usize::from(header.length))?;
    let mut id = cip::parse_list_identity(body).ok()?;
    id.product_name = shown(&id.product_name);

    let mut identity = Map::new();
    identity.insert("vendor".into(), json!(id.vendor_name()));
    identity.insert("product_name".into(), json!(id.product_name));
    identity.insert("product_code".into(), json!(id.product_code));
    identity.insert("device_type".into(), json!(id.device_type));
    identity.insert("revision".into(), json!(id.revision()));
    identity.insert("serial".into(), json!(id.serial));
    let (driver, params, hint) = driver_for(&id);
    Some(Found { identity, driver, params, hint })
}

/// The driver a device is read with, the parameters it needs, and the one a person has to look at. That the product name begins
/// with the catalogue number was not seen on every family: check on real devices.
fn driver_for(id: &Identity) -> (&'static str, Map<String, Json>, Option<&'static str>) {
    let begins = |number: &&str| id.product_name.starts_with(number);
    if id.vendor != ROCKWELL {
        ("enip", Map::new(), None)
    } else if id.is_micro800() {
        ("ab_logix", Map::from_iter([("micro800".to_owned(), json!(true))]), None)
    } else if begins(&"1756-") {
        // the module in front of a chassis answers for itself and does not say in which slot the controller is
        ("ab_logix", Map::new(), Some("slot"))
    } else if PCCC.iter().any(begins) {
        ("ab_pccc", Map::new(), None)
    } else if id.device_type == PLC {
        ("ab_logix", Map::new(), None)
    } else {
        ("enip", Map::new(), None)
    }
}

/// A text of a device, fit for a page, a terminal and a log. Only what is named here stays, the printable characters of ASCII and
/// Latin-1. So no control character does (C1 ones, 0x80 to 0x9F, are some as well), no soft hyphen, and none of the marks of
/// Unicode that turn the direction of a text or have no width.
fn shown(text: &str) -> String {
    let printable = |c: &char| matches!(c, ' '..='~' | '\u{A1}'..='\u{AC}' | '\u{AE}'..='\u{FF}');
    text.chars().filter(printable).take(MAX_TEXT).collect()
}

#[cfg(test)]
mod tests {
    use opentag_core::config::{driver_info, Device};

    use super::*;
    use crate::params::AbParams;

    /// A whole answer: the header, one identity item, the state at its end.
    fn answer(vendor: u16, device_type: u16, name: &[u8]) -> Vec<u8> {
        let mut item = vec![1, 0]; // protocol version
        item.extend([0, 2, 0xAF, 0x12, 198, 51, 100, 7, 0, 0, 0, 0, 0, 0, 0, 0]); // the address a device believes to have
        item.extend(vendor.to_le_bytes());
        item.extend(device_type.to_le_bytes());
        item.extend(107u16.to_le_bytes());
        item.extend([32, 11, 0x60, 0x30]); // revision, status
        item.extend(0x60C0_FFEEu32.to_le_bytes());
        item.push(name.len() as u8);
        item.extend(name);
        item.push(3);
        let mut body = vec![1, 0, 0x0C, 0];
        body.extend((item.len() as u16).to_le_bytes());
        body.extend(item);
        cip::encap(cip::CMD_LIST_IDENTITY, 0, *b"\xF4\x01OpnTag", &body)
    }

    fn name_of(found: &Found) -> &str {
        found.identity["product_name"].as_str().unwrap()
    }

    fn is_fit_to_show(text: &str) -> bool {
        text.chars().count() <= 64 && !text.chars().any(|c| c.is_control() || c == '\u{AD}' || c > '\u{FF}')
    }

    #[test]
    fn the_question_is_a_list_identity_request_without_data() {
        assert_eq!(SEARCH.question, cip::encap(cip::CMD_LIST_IDENTITY, 0, *b"\xF4\x01OpnTag", &[]));
        assert_eq!((SEARCH.question.len(), SEARCH.port), (24, 44818));
        let header = cip::parse_encap_header(SEARCH.question).unwrap();
        assert_eq!(u16::from_le_bytes([header.context[0], header.context[1]]), 500);
        assert_eq!(Some(SEARCH.port), driver_info("ab_logix").unwrap().default_port);
    }

    #[test]
    fn an_answer_says_who_the_device_is() {
        let found = (SEARCH.read)(&answer(1, 14, b"1769-L33ER/A LOGIX5333")).unwrap();
        assert_eq!(
            Json::Object(found.identity),
            json!({
                "vendor": "Rockwell Automation/Allen-Bradley", "product_name": "1769-L33ER/A LOGIX5333", "product_code": 107,
                "device_type": 14, "revision": "32.11", "serial": 1623261166
            })
        );
        assert_eq!((found.driver, found.params.len(), found.hint), ("ab_logix", 0, None));
        assert_eq!(read(&answer(283, 43, b"Mixer")).unwrap().identity["vendor"], "vendor 283");
        // a device can have more to say behind the identity
        let mut long = answer(1, 14, b"1769-L33ER");
        long.extend([0xFF; 40]);
        assert_eq!(name_of(&read(&long).unwrap()), "1769-L33ER");
    }

    #[test]
    fn what_a_device_is_says_which_driver_reads_it() {
        let (plc, other) = (0x0E, 0x0C);
        for (vendor, device_type, name, driver, micro800, hint) in [
            (1, plc, "2080-LC50-48QWB", "ab_logix", true, None),
            (1, plc, "1756-L83E/B", "ab_logix", false, Some("slot")),
            (1, other, "1756-EN2T/D", "ab_logix", false, Some("slot")),
            (1, plc, "1769-L33ER/A LOGIX5333", "ab_logix", false, None),
            (1, plc, "5069-L306ER/A", "ab_logix", false, None),
            (1, plc, "", "ab_logix", false, None),
            (1, plc, "1747-L552/C C/13 - DC 3.54", "ab_pccc", false, None),
            (1, other, "1761-NET-ENI/D", "ab_pccc", false, None),
            (1, plc, "1762-L40BWA", "ab_pccc", false, None),
            (1, plc, "1763-L16BWA B/11.00", "ab_pccc", false, None),
            (1, plc, "1764-LRP", "ab_pccc", false, None),
            (1, plc, "1766-L32BXB B/15.00", "ab_pccc", false, None),
            (1, plc, "1785-L40E", "ab_pccc", false, None),
            (1, other, "PowerFlex 525", "enip", false, None),
            (1, other, "1734-AENTR/B", "enip", false, None),
            (1, other, "", "enip", false, None),
            // the numbers are Rockwell's: with another maker they mean nothing
            (283, plc, "1756-L83E/B", "enip", false, None),
            (283, plc, "2080-LC50", "enip", false, None),
            (0, plc, "1766-L32BXB", "enip", false, None),
        ] {
            let found = read(&answer(vendor, device_type, name.as_bytes())).unwrap();
            assert_eq!((found.driver, found.hint), (driver, hint), "{vendor} {name}");
            assert!(driver_info(found.driver).is_some(), "{driver} is in the driver table");
            let params = if micro800 { json!({"micro800": true}) } else { json!({}) };
            assert_eq!(Json::Object(found.params), params, "{vendor} {name}");
        }
    }

    #[test]
    fn the_driver_takes_the_parameters_that_an_answer_leads_to() {
        let mut device = Device::new("Line 1/PLC", "Line 1", "PLC", "ab_logix", "192.0.2.3", 44818, vec![]);
        device.params = read(&answer(1, 0x0E, b"2080-LC50-48QWB")).unwrap().params;
        assert!(AbParams::from_device(&device).unwrap().micro800);
    }

    #[test]
    fn an_answer_that_is_cut_off_is_none() {
        let whole = answer(1, 14, b"1769-L33ER");
        assert!(read(&whole).is_some());
        for len in 0..whole.len() {
            assert_eq!(read(&whole[..len]), None, "{len} bytes");
            // nor does a header help that says the same as the length
            let mut cut = whole[..len].to_vec();
            if let Some(body) = len.checked_sub(cip::ENCAP_HEADER_LEN) {
                cut[2..4].copy_from_slice(&(body as u16).to_le_bytes());
                assert_eq!(read(&cut), None, "{len} bytes with a length to match");
            }
        }
    }

    #[test]
    fn what_is_no_answer_to_the_question_is_none() {
        assert_eq!(read(SEARCH.question), None, "the question itself, from another OpenTag or an echo");
        let whole = answer(1, 14, b"1769-L33ER");
        for (at, what) in [(0, "another command"), (8, "a status"), (11, "a status"), (26, "another item")] {
            let mut other = whole.clone();
            other[at] ^= 1;
            assert_eq!(read(&other), None, "{what}");
        }
        // the length in the header is neither more than what came nor less than the identity
        for length in [0, 40, whole.len() as u16 - 24 + 1, u16::MAX] {
            let mut other = whole.clone();
            other[2..4].copy_from_slice(&length.to_le_bytes());
            assert_eq!(read(&other), None, "a length of {length}");
        }
        assert_eq!(read(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n"), None);
        assert_eq!(read(&[0; 1500]), None);
        assert_eq!(read(&[0xFF; 65_507]), None);
    }

    #[test]
    fn no_byte_of_an_answer_can_do_harm() {
        let whole = answer(1, 14, b"1756-L83E/B");
        for at in 0..whole.len() {
            for byte in 0..=u8::MAX {
                let mut bad = whole.clone();
                bad[at] = byte;
                // and the same with the next one, so that a length can be anything
                for next in [None, Some(0xFF)] {
                    if let (Some(value), Some(place)) = (next, bad.get_mut(at + 1)) {
                        *place = value;
                    }
                    if let Some(found) = read(&bad) {
                        assert!(is_fit_to_show(name_of(&found)), "{at}: {byte:#04x}");
                    }
                }
            }
        }
        // as many items as can be counted, all of them empty and none an identity
        let mut body = vec![0xFF, 0xFF];
        body.resize(65_000, 0);
        assert_eq!(read(&cip::encap(cip::CMD_LIST_IDENTITY, 0, [0; 8], &body)), None);
    }

    #[test]
    fn a_text_of_a_device_is_short_and_has_no_character_that_does_something() {
        let every: Vec<u8> = (0..=254).collect();
        for name in
            [&every[..], &every[127..], &[b'x'; 255], b"a\x1b[2Jb\x9b2Jc\r\n\0d\x7f", "\u{202E}\u{200F}ab".as_bytes()]
        {
            let found = read(&answer(1, 14, name)).unwrap();
            assert!(is_fit_to_show(name_of(&found)), "{:?}", name_of(&found));
        }
        assert_eq!(name_of(&read(&answer(1, 14, b"a\x1b[2Jb\x9b2Jc\r\n\0d\x7f")).unwrap()), "a[2Jb2Jcd");
        assert_eq!(name_of(&read(&answer(1, 14, &[b'x'; 255])).unwrap()), "x".repeat(64));
        assert_eq!(name_of(&read(&answer(9, 14, b"\xDCberwachung 5\xB0")).unwrap()), "\u{DC}berwachung 5\u{B0}");
        // cip.rs reads the bytes of a name as Latin-1, so none of these comes out of it; `shown` does not count on that
        assert_eq!(shown("a\u{202E}b\u{200F}c\u{2066}d\u{200B}e\u{2028}f\u{FEFF}g\u{AD}h\u{A0}i\u{85}j"), "abcdefghij");
        // what is left out does not count for the length
        assert_eq!(shown(&"\u{1}y".repeat(100)), "y".repeat(64));
    }
}
