//! The decoders never panic and never loop on anything a peer or a damaged link can send (D-342).

use opentag_iec104::apci::{self, Apdu, Decoder};
use opentag_iec104::asdu::{parse_asdu, Body, TYPES};
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn asdu_parser_survives_any_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
        let _ = parse_asdu(&bytes);
    }

    #[test]
    fn asdu_parser_survives_any_bytes_after_a_known_header(
        type_id in proptest::sample::select(TYPES.iter().map(|t| t.id).chain([70, 100, 101, 45, 200]).collect::<Vec<_>>()),
        vsq in any::<u8>(), cot in any::<u8>(), rest in proptest::collection::vec(any::<u8>(), 0..300)) {
        let mut b = vec![type_id, vsq, cot, 0, 1, 0];
        b.extend(rest);
        let _ = parse_asdu(&b);
    }

    #[test]
    fn decoder_survives_any_stream_in_any_chunks(
        bytes in proptest::collection::vec(any::<u8>(), 0..600),
        cuts in proptest::collection::vec(1usize..40, 1..30)) {
        let mut d = Decoder::new();
        let mut at = 0;
        for c in cuts.iter().cycle().take(200) {
            if at >= bytes.len() { break; }
            let end = (at + c).min(bytes.len());
            d.push(&bytes[at..end]);
            at = end;
            loop {
                match d.next_apdu() {
                    Ok(Some(Apdu::I { asdu, .. })) => { let _ = parse_asdu(&asdu); }
                    Ok(Some(_)) => {}
                    Ok(None) | Err(_) => break,
                }
            }
        }
        prop_assert!(d.pending() <= bytes.len());
    }

    #[test]
    fn frames_that_are_well_formed_round_trip_whatever_the_chunking(
        send in 0u16..32768, recv in 0u16..32768,
        asdu in proptest::collection::vec(any::<u8>(), 0..=249), chunk in 1usize..50) {
        let frame = apci::encode_i(send, recv, &asdu).unwrap();
        let mut d = Decoder::new();
        let mut got = None;
        for part in frame.chunks(chunk) {
            d.push(part);
            if let Some(a) = d.next_apdu().unwrap() { got = Some(a); }
        }
        prop_assert_eq!(got, Some(Apdu::I { send, recv, asdu }));
    }

    #[test]
    fn well_formed_objects_always_parse(
        info in proptest::sample::select(TYPES.to_vec()), n in 1usize..8, sq in any::<bool>(),
        fill in any::<u8>()) {
        // a plausible time tag is all zeros but the day and month
        let one = info.element_len + match info.time {
            opentag_iec104::asdu::TimeTag::None => 0,
            opentag_iec104::asdu::TimeTag::Cp24 => 3,
            opentag_iec104::asdu::TimeTag::Cp56 => 7,
        };
        let mut b = vec![info.id, n as u8 | if sq { 0x80 } else { 0 }, 3, 0, 1, 0];
        for i in 0..n {
            if !sq || i == 0 { b.extend([i as u8, 0, 0]); }
            let mut el = vec![fill; info.element_len];
            if info.element_len == 1 { el[0] &= 0xF3; }
            b.extend(el);
            match info.time {
                opentag_iec104::asdu::TimeTag::None => {}
                opentag_iec104::asdu::TimeTag::Cp24 => b.extend([0, 0, 1]),
                opentag_iec104::asdu::TimeTag::Cp56 => b.extend([0, 0, 1, 1, 1, 1, 26]),
            }
        }
        let _ = one;
        let a = parse_asdu(&b).unwrap();
        match a.body { Body::Objects(o) => prop_assert_eq!(o.len(), n), other => prop_assert!(false, "{:?}", other) }
    }
}
