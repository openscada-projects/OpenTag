//! Frame layouts of IEEE 1815: CRC, link frames, transport segments and the application requests a read-only
//! master sends. Written before the codec; the bytes are worked out from the layouts, not from this crate.

use opentag_dnp3::app::{Classes, ReadItem, Request};
use opentag_dnp3::crc::crc16;
use opentag_dnp3::link::{self, Decoder, Frame, LinkError};
use opentag_dnp3::transport::{segment, Reassembler, TransportError};

fn hex(s: &str) -> Vec<u8> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn crc_16_dnp_matches_the_catalogue_check_value() {
    assert_eq!(crc16(b"123456789"), 0xEA82);
    assert_eq!(crc16(b""), 0xFFFF, "init 0, xorout 0xFFFF");
}

#[test]
fn a_header_only_link_frame_has_one_crc_over_eight_bytes() {
    // RESET_LINK_STATES from address 1024 to address 1: the widely published frame 05 64 05 C0 01 00 00 04 E9 21
    let frame = Frame { control: 0xC0, dest: 1, src: 1024, data: vec![] };
    assert_eq!(link::encode(&frame).unwrap(), hex("05 64 05 C0 01 00 00 04 E9 21"));
}

#[test]
fn user_data_is_split_into_blocks_of_sixteen_each_with_its_crc() {
    let data: Vec<u8> = (0..20).collect();
    let bytes = link::encode(&Frame { control: 0xC4, dest: 4, src: 3, data: data.clone() }).unwrap();
    assert_eq!(&bytes[..8], &hex("05 64 19 C4 04 00 03 00")[..], "LENGTH = 5 + 20, addresses little endian");
    assert_eq!(bytes.len(), 10 + (16 + 2) + (4 + 2));
    assert_eq!(&bytes[10..26], &data[..16]);
    assert_eq!(u16::from_le_bytes([bytes[26], bytes[27]]), crc16(&data[..16]));
    assert_eq!(&bytes[28..32], &data[16..]);
    assert_eq!(u16::from_le_bytes([bytes[32], bytes[33]]), crc16(&data[16..]));
}

#[test]
fn a_frame_holds_at_most_250_bytes_of_user_data() {
    assert!(link::encode(&Frame { control: 0xC4, dest: 4, src: 3, data: vec![0; 250] }).is_ok());
    assert_eq!(link::encode(&Frame { control: 0xC4, dest: 4, src: 3, data: vec![0; 251] }), Err(LinkError::TooLong));
}

#[test]
fn the_decoder_takes_frames_apart_however_the_bytes_arrive() {
    let a = Frame { control: 0x44, dest: 3, src: 4, data: (0..40).collect() };
    let b = Frame { control: 0x00, dest: 3, src: 4, data: vec![] };
    let mut wire = link::encode(&a).unwrap();
    wire.extend(link::encode(&b).unwrap());
    let mut dec = Decoder::new();
    let mut got = Vec::new();
    for byte in wire {
        dec.push(&[byte]);
        while let Some(f) = dec.next_frame() {
            got.push(f);
        }
    }
    assert_eq!(got, vec![a, b]);
    assert_eq!(dec.errors(), 0);
}

#[test]
fn noise_and_a_bad_crc_are_dropped_and_the_decoder_finds_the_next_frame() {
    let good = Frame { control: 0x44, dest: 3, src: 4, data: vec![1, 2, 3] };
    let mut broken = link::encode(&good).unwrap();
    let last = broken.len() - 1;
    broken[last] ^= 0xFF;
    let mut header_broken = link::encode(&good).unwrap();
    header_broken[4] ^= 0x01;
    let mut dec = Decoder::new();
    dec.push(&[0x00, 0x05, 0x13, 0x05]);
    dec.push(&broken);
    dec.push(&header_broken);
    dec.push(&link::encode(&good).unwrap());
    assert_eq!(dec.next_frame(), Some(good));
    assert_eq!(dec.next_frame(), None);
    assert!(dec.errors() >= 2, "{}", dec.errors());
}

#[test]
fn a_length_below_five_is_not_a_frame() {
    let mut dec = Decoder::new();
    let mut f = hex("05 64 04 C0 01 00 00 04");
    let c = crc16(&f);
    f.extend(c.to_le_bytes());
    dec.push(&f);
    assert_eq!(dec.next_frame(), None);
    assert_eq!(dec.errors(), 1);
}

#[test]
fn a_short_request_is_one_segment_with_fir_and_fin() {
    let mut seq = 5;
    assert_eq!(segment(&[0xC0, 0x01], &mut seq), vec![vec![0xC5, 0xC0, 0x01]]);
    assert_eq!(seq, 6);
}

#[test]
fn a_long_fragment_is_cut_into_segments_of_249_bytes_and_the_sequence_wraps() {
    let data: Vec<u8> = (0..600).map(|i| i as u8).collect();
    let mut seq = 62;
    let segs = segment(&data, &mut seq);
    assert_eq!(segs.iter().map(Vec::len).collect::<Vec<_>>(), vec![250, 250, 103]);
    assert_eq!(segs.iter().map(|s| s[0]).collect::<Vec<_>>(), vec![0x40 | 62, 63, 0x80], "FIR, plain, FIN; 62 63 0");
    assert_eq!(seq, 1);
    let mut r = Reassembler::new(4096);
    assert_eq!(r.push(&segs[0]), Ok(None));
    assert_eq!(r.push(&segs[1]), Ok(None));
    assert_eq!(r.push(&segs[2]), Ok(Some(data)));
}

#[test]
fn reassembly_refuses_gaps_and_ignores_a_repeated_segment() {
    let data: Vec<u8> = (0..600).map(|i| i as u8).collect();
    let segs = segment(&data, &mut 0);
    let mut r = Reassembler::new(4096);
    assert_eq!(r.push(&segs[0]), Ok(None));
    assert_eq!(r.push(&segs[0]), Ok(None), "a repeated first segment starts again");
    assert_eq!(r.push(&segs[1]), Ok(None));
    assert_eq!(r.push(&segs[1]), Ok(None), "a repeated middle segment is dropped");
    assert_eq!(r.push(&segs[2]), Ok(Some(data)));
    assert_eq!(r.push(&segs[0]), Ok(None));
    assert_eq!(r.push(&segs[2]), Err(TransportError::Sequence { expected: 1, got: 2 }));
    assert_eq!(r.push(&segs[2]), Ok(None), "without a first segment there is nothing to continue");
    assert_eq!(r.push(&[]), Err(TransportError::Empty));
}

#[test]
fn reassembly_has_a_size_limit() {
    let segs = segment(&[7; 600], &mut 0);
    let mut r = Reassembler::new(300);
    assert_eq!(r.push(&segs[0]), Ok(None));
    assert_eq!(r.push(&segs[1]), Err(TransportError::TooBig { limit: 300 }));
}

#[test]
fn the_integrity_poll_asks_class_1_2_3_then_0() {
    let apdu =
        Request::Read(vec![ReadItem::Class(1), ReadItem::Class(2), ReadItem::Class(3), ReadItem::Class(0)]).encode(0);
    assert_eq!(apdu, hex("C0 01 3C 02 06 3C 03 06 3C 04 06 3C 01 06"));
}

#[test]
fn a_range_read_uses_one_or_two_byte_start_and_stop() {
    let a = Request::Read(vec![ReadItem::All { group: 30, variation: 5 }]).encode(3);
    assert_eq!(a, hex("C3 01 1E 05 06"));
    let b = Request::Read(vec![ReadItem::Range { group: 1, variation: 2, start: 0, stop: 7 }]).encode(15);
    assert_eq!(b, hex("CF 01 01 02 00 00 07"));
    let c = Request::Read(vec![ReadItem::Range { group: 30, variation: 0, start: 5, stop: 300 }]).encode(16);
    assert_eq!(c, hex("C0 01 1E 00 01 05 00 2C 01"), "the sequence is four bits");
}

#[test]
fn a_confirm_echoes_the_sequence_and_the_unsolicited_bit() {
    assert_eq!(Request::Confirm { unsolicited: false }.encode(9), hex("C9 00"));
    assert_eq!(Request::Confirm { unsolicited: true }.encode(2), hex("D2 00"));
}

#[test]
fn enable_unsolicited_names_the_classes_only() {
    let all = Request::EnableUnsolicited(Classes { c1: true, c2: true, c3: true }).encode(1);
    assert_eq!(all, hex("C1 14 3C 02 06 3C 03 06 3C 04 06"));
    let two = Request::EnableUnsolicited(Classes { c1: false, c2: true, c3: false }).encode(1);
    assert_eq!(two, hex("C1 14 3C 03 06"));
}

#[test]
fn no_request_this_codec_builds_can_change_the_process() {
    // ADR-0008: CONFIRM (0), READ (1) and, only by choice of the user, ENABLE_UNSOLICITED (0x14). `Request` has
    // no other variant, so WRITE, SELECT, OPERATE, DIRECT_OPERATE, FREEZE, RESTART and the file services have no
    // way to the wire. This test pins the function code of every variant.
    let all = [
        Request::Read(vec![ReadItem::Class(0), ReadItem::All { group: 12, variation: 1 }]),
        Request::Read(vec![ReadItem::Range { group: 41, variation: 1, start: 0, stop: 1 }]),
        Request::Confirm { unsolicited: false },
        Request::Confirm { unsolicited: true },
        Request::EnableUnsolicited(Classes { c1: true, c2: true, c3: true }),
    ];
    for r in all {
        match r {
            Request::Read(_) => assert_eq!(r.encode(0)[1], 0x01),
            Request::Confirm { .. } => assert_eq!(r.encode(0)[1], 0x00),
            Request::EnableUnsolicited(_) => assert_eq!(r.encode(0)[1], 0x14),
        }
    }
}
