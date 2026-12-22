//! Application responses: header, IIN, qualifiers, the read-subset objects, CTO and everything a hostile or broken
//! outstation could send. The per-object byte layouts are also pinned by `tests/conformance/dnp3/decode`.

use opentag_dnp3::response::{
    parse_response, EventTime, Iin, Measurement, ParseError, PointKind, PointValue, RESPONSE, UNSOLICITED_RESPONSE,
};

fn hex(s: &str) -> Vec<u8> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn the_header_gives_fir_fin_con_uns_sequence_and_both_iin_bytes() {
    let r = parse_response(&hex("E7 81 90 08")).unwrap();
    assert_eq!((r.fir, r.fin, r.con, r.uns, r.seq, r.function), (true, true, true, false, 7, RESPONSE));
    assert!(r.iin.device_restart() && r.iin.need_time() && r.iin.event_buffer_overflow());
    assert!(!r.iin.class_events(1) && !r.iin.object_unknown() && !r.iin.parameter_error() && !r.iin.no_func_code());
    let u = parse_response(&hex("D2 82 06 07")).unwrap();
    assert_eq!((u.con, u.uns, u.function), (false, true, UNSOLICITED_RESPONSE));
    assert!(u.iin.class_events(1) && u.iin.class_events(2) && !u.iin.class_events(3));
    assert!(u.iin.no_func_code() && u.iin.object_unknown() && u.iin.parameter_error());
    assert_eq!(Iin(0).to_string(), "none");
    assert_eq!(Iin(0x0880).to_string(), "DEVICE_RESTART|EVENT_BUFFER_OVERFLOW");
}

#[test]
fn only_response_function_codes_are_responses() {
    assert_eq!(parse_response(&hex("C0 01 00 00")), Err(ParseError::NotAResponse(0x01)));
    assert_eq!(parse_response(&hex("C0 81 00")), Err(ParseError::Truncated));
    assert_eq!(parse_response(&[]), Err(ParseError::Truncated));
}

#[test]
fn a_start_stop_range_numbers_the_points() {
    // g30v5 qualifier 00, points 3..4, float with flags
    let r = parse_response(&hex("C0 81 00 00 1E 05 00 03 04 01 00004841 21 0000803F")).unwrap();
    assert_eq!(
        r.measurements,
        vec![
            Measurement::fixed(PointKind::AnalogInput, 3, PointValue::Float(12.5), Some(0x01), 30, 5),
            Measurement::fixed(PointKind::AnalogInput, 4, PointValue::Float(1.0), Some(0x21), 30, 5),
        ]
    );
}

#[test]
fn packed_bits_have_no_flags() {
    // g1v1 points 0..9: 0b0000_0010_0000_0101
    let r = parse_response(&hex("C0 81 00 00 01 01 00 00 09 05 02")).unwrap();
    let on: Vec<u32> = r.measurements.iter().filter(|m| m.value == PointValue::Binary(true)).map(|m| m.index).collect();
    assert_eq!(on, vec![0, 2, 9]);
    assert!(r.measurements.iter().all(|m| m.flags.is_none() && !m.event));
    // g3v1 packed double bits 0..4: states 0,1,2,3,2
    let d = parse_response(&hex("C0 81 00 00 03 01 00 00 04 E4 02")).unwrap();
    let states: Vec<PointValue> = d.measurements.iter().map(|m| m.value).collect();
    assert_eq!(states, [0, 1, 2, 3, 2].map(PointValue::DoubleBit).to_vec());
}

#[test]
fn a_binary_flags_byte_holds_the_state_in_bit_7_and_a_double_bit_in_bits_6_and_7() {
    let r = parse_response(&hex("C0 81 00 00 01 02 00 00 01 81 05 03 02 00 02 02 81")).unwrap();
    assert_eq!(r.measurements[0].value, PointValue::Binary(true));
    assert_eq!(r.measurements[0].flags, Some(0x01));
    assert_eq!(r.measurements[1].value, PointValue::Binary(false));
    assert_eq!(r.measurements[1].flags, Some(0x05));
    assert_eq!(r.measurements[2].value, PointValue::DoubleBit(2));
    assert_eq!(r.measurements[2].flags, Some(0x01));
}

#[test]
fn events_carry_their_index_and_absolute_time() {
    // g32v7 qualifier 28: one event, index 300, flags 01, float -2.0, time 1 700 000 000 123 ms
    let r = parse_response(&hex("C0 81 00 00 20 07 28 01 00 2C01 01 000000C0 7B68E5CF8B01")).unwrap();
    let m = &r.measurements[0];
    assert_eq!((m.kind, m.index, m.value, m.event), (PointKind::AnalogInput, 300, PointValue::Float(-2.0), true));
    assert_eq!(m.time, Some(EventTime { ms: 1_700_000_000_123, synchronized: true }));
}

#[test]
fn relative_times_are_added_to_the_common_time_of_occurrence() {
    // g51v1 (synchronised) then g2v3 two events with offsets 10 and 500 ms
    let r = parse_response(&hex("C0 81 00 00 33 01 07 01 00005E3000 00 02 03 17 02 04 81 0A00 05 01 F401")).unwrap();
    let base = u64::from_le_bytes([0, 0, 0x5E, 0x30, 0, 0, 0, 0]);
    assert_eq!(r.measurements[0].time, Some(EventTime { ms: base + 10, synchronized: true }));
    assert_eq!(r.measurements[1].time, Some(EventTime { ms: base + 500, synchronized: true }));
    assert_eq!(r.measurements[1].index, 5);
    // g51v2: the outstation says its clock is not synchronised
    let u = parse_response(&hex("C0 81 00 00 33 02 07 01 E80300000000 02 03 17 01 00 81 0100")).unwrap();
    assert_eq!(u.measurements[0].time, Some(EventTime { ms: 1001, synchronized: false }));
    // without a CTO a relative time means nothing
    let n = parse_response(&hex("C0 81 00 00 02 03 17 01 00 81 0100")).unwrap();
    assert_eq!(n.measurements[0].time, None);
}

#[test]
fn sixteen_bit_values_are_signed_for_analogs_and_unsigned_for_counters() {
    let r = parse_response(&hex("C0 81 00 00 1E 02 00 00 00 01 FFFF 14 02 00 00 00 01 FFFF")).unwrap();
    assert_eq!(r.measurements[0].value, PointValue::Int(-1));
    assert_eq!(r.measurements[1].value, PointValue::Count(65535));
}

#[test]
fn frozen_counters_output_status_and_unflagged_variations_decode() {
    let r = parse_response(&hex(
        "C0 81 00 00 15 05 00 00 00 01 2A000000 010000000000 1E 03 00 00 00 D6FFFFFF 28 03 00 00 00 01 0000C040 0A 02 00 00 00 81",
    ))
    .unwrap();
    assert_eq!(r.measurements[0].kind, PointKind::FrozenCounter);
    assert_eq!(r.measurements[0].time, Some(EventTime { ms: 1, synchronized: true }));
    assert!(!r.measurements[0].event, "g21 is static data even with a time");
    assert_eq!((r.measurements[1].value, r.measurements[1].flags), (PointValue::Int(-42), None));
    assert_eq!((r.measurements[2].kind, r.measurements[2].value), (PointKind::AnalogOutput, PointValue::Float(6.0)));
    assert_eq!((r.measurements[3].kind, r.measurements[3].value), (PointKind::BinaryOutput, PointValue::Binary(true)));
}

#[test]
fn objects_opentag_does_not_serve_are_skipped_by_their_size() {
    // g13v1 command event, g52v2 delay, g80v1 IIN bits, g110v3 octet string, g50v1 time, then an analog
    let r = parse_response(&hex(
        "C0 81 00 00 0D 01 17 01 00 00 34 02 07 01 1000 50 01 00 04 07 00 6E 03 00 00 00 414243 32 01 07 01 000000000000 1E 02 00 07 07 01 0500",
    ))
    .unwrap();
    assert_eq!(r.measurements.len(), 1);
    assert_eq!((r.measurements[0].index, r.measurements[0].value), (7, PointValue::Int(5)));
}

#[test]
fn an_object_the_codec_cannot_size_makes_the_fragment_undecodable() {
    assert_eq!(
        parse_response(&hex("C0 81 00 00 46 05 07 01 00")),
        Err(ParseError::UnknownObject { group: 70, variation: 5 })
    );
    assert_eq!(
        parse_response(&hex("C0 81 00 00 1E 00 06")),
        Err(ParseError::UnknownObject { group: 30, variation: 0 })
    );
    assert_eq!(
        parse_response(&hex("C0 81 00 00 6E 00 07 01")),
        Err(ParseError::UnknownObject { group: 110, variation: 0 })
    );
}

#[test]
fn unusable_qualifiers_and_ranges_are_refused() {
    let q = |s: &str| parse_response(&hex(&format!("C0 81 00 00 {s}")));
    assert_eq!(q("1E 01 06"), Err(ParseError::BadQualifier { group: 30, variation: 1, qualifier: 6 }));
    assert_eq!(q("1E 01 07 01 0100000000"), Err(ParseError::BadQualifier { group: 30, variation: 1, qualifier: 7 }));
    assert_eq!(q("01 01 17 01 00 01"), Err(ParseError::BadQualifier { group: 1, variation: 1, qualifier: 0x17 }));
    assert_eq!(q("1E 01 4B 01"), Err(ParseError::BadQualifier { group: 30, variation: 1, qualifier: 0x4B }));
    assert_eq!(q("1E 01 00 05 04"), Err(ParseError::BadRange { group: 30, variation: 1 }));
}

#[test]
fn counts_larger_than_the_fragment_are_truncation_not_allocation() {
    let q = |s: &str| parse_response(&hex(&format!("C0 81 00 00 {s}")));
    assert_eq!(q("20 01 28 FFFF 0000"), Err(ParseError::Truncated));
    assert_eq!(q("1E 01 01 0000 FFFF"), Err(ParseError::Truncated));
    assert_eq!(q("01 01 02 00000000 FFFFFFFF"), Err(ParseError::Truncated));
    assert_eq!(q("20 01 39 FFFFFFFF"), Err(ParseError::Truncated));
}

#[test]
fn every_truncation_of_a_real_fragment_is_an_error_or_a_shorter_list() {
    let whole =
        hex("E1 81 80 00 01 02 00 00 02 81 01 81 20 07 17 02 00 01 0000803F 010000000000 01 01 00000040 020000000000");
    let full = parse_response(&whole).unwrap().measurements.len();
    for cut in 0..whole.len() {
        match parse_response(&whole[..cut]) {
            Ok(r) => assert!(r.measurements.len() < full || cut == whole.len(), "cut {cut}"),
            Err(ParseError::Truncated) => {}
            Err(e) => panic!("cut {cut}: {e}"),
        }
    }
}

#[test]
fn random_bytes_never_panic() {
    let mut x: u64 = 0x2545_F491_4F6C_DD1D;
    for _ in 0..20_000 {
        let mut data = vec![0xC0, 0x81, 0, 0];
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let len = (x % 60) as usize;
        for _ in 0..len {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            // bias towards object headers that exist, so the decoder gets past the first byte
            let b = (x >> 24) as u8;
            data.push(if b % 3 == 0 { [1, 2, 3, 20, 30, 32, 51, 110][(b as usize / 3) % 8] } else { b % 40 });
        }
        let _ = parse_response(&data);
    }
}
