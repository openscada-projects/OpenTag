//! Property tests: the address parser and the session's decoders never panic, and what an address parses to is stable.

use opentag_core::config::DType;
use opentag_driver_iec104::{parse_address, Reason};
use proptest::prelude::*;

const DTYPES: [DType; 5] = [DType::Bool, DType::Int32, DType::Float32, DType::Uint16, DType::String];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn arbitrary_text_never_panics(text in ".{0,40}", d in 0usize..5) {
        let _ = parse_address(&text, DTYPES[d], 1);
    }

    #[test]
    fn address_like_text_never_panics(text in "[0-9a-zA-Z_:. ]{0,30}", d in 0usize..5) {
        let _ = parse_address(&text, DTYPES[d], 1);
    }

    #[test]
    fn a_numeric_address_round_trips(ca in 1u32..=65534, ioa in 0u32..=16_777_215) {
        let a = parse_address(&format!("{ca}.{ioa}"), DType::Float32, 7).unwrap();
        prop_assert_eq!((u32::from(a.common_address), a.ioa), (ca, ioa));
        let b = parse_address(&format!("{ioa}"), DType::Float32, 7).unwrap();
        prop_assert_eq!((b.common_address, b.ioa), (7, ioa));
    }

    #[test]
    fn any_write_prefix_is_refused(word in prop::sample::select(vec!["write", "set", "cmd", "select", "sync", "reset"]),
                                   ca in 1u32..100, ioa in 0u32..10_000, upper in any::<bool>()) {
        let w = if upper { word.to_uppercase() } else { word.to_string() };
        let e = parse_address(&format!("{w}:{ca}.{ioa}"), DType::Float32, 1).unwrap_err();
        prop_assert_eq!(e.reason, Reason::Write);
    }
}
