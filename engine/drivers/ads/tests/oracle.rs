//! A second ADS implementation as an oracle (ADR-0020, D-383): the `ads` crate (ads-rs 0.4.4, written independently of
//! this driver and of the simulator, by Georg Brandl) is used as a client of the testkit's device and as the decoder of
//! the symbol and datatype tables the simulator uploads.
//!
//! This is the only independent check of the symbol upload formats: no open-source ADS server serves a real symbol
//! table (pyads' test server has a stub). ads-rs decodes the tables from the Beckhoff layout it implements, so the
//! simulator's encoders (written from Beckhoff's documentation) and this driver's parsers are both held against it.
//! A development dependency only: it is not part of the driver.

use ads::{AmsAddr, AmsNetId, Client, Source, Timeouts};
use opentag_driver_ads::symbols::{adst, parse_symbols, parse_types, parse_upload_info};
use opentag_testkit::ads::*;
use opentag_testkit::{AdsOptions, AdsSim, SimField, SimSymbol, SimType};

async fn plc() -> AdsSim {
    let sim = AdsSim::start(AdsOptions { net_id: [192, 168, 1, 10, 1, 1], ..AdsOptions::default() }).await.unwrap();
    let g = GROUP_DATA;
    sim.add_symbol(SimSymbol::new("MAIN.nCounter", "UDINT", g, 0, 4, ADST_UINT32).comment("scan counter"));
    sim.add_symbol(SimSymbol::new("MAIN.rTemp", "REAL", g, 4, 4, ADST_REAL32));
    sim.add_symbol(SimSymbol::new("MAIN.stPump", "ST_Pump", g, 16, 12, ADST_BIGTYPE));
    sim.add_symbol(SimSymbol::new("MAIN.aLevels", "ARRAY [1..3] OF INT", g, 32, 6, ADST_BIGTYPE));
    sim.add_symbol(SimSymbol::new("GVL.sName", "STRING(20)", g, 48, 21, ADST_STRING));
    sim.add_symbol(SimSymbol::new("GVL.bRunning", "BOOL", g, 72, 1, ADST_BIT));
    sim.add_type(SimType::structure(
        "ST_Pump",
        12,
        vec![
            SimField::new("rSpeed", "REAL", 0, 4, ADST_REAL32),
            SimField::new("bOn", "BOOL", 4, 1, ADST_BIT),
            SimField::new("nStarts", "UINT", 6, 2, ADST_UINT16),
            SimField::new("aTemps", "REAL", 8, 4, ADST_REAL32).array(0, 1),
        ],
    ));
    sim.add_type(SimType::array("ARRAY [1..3] OF INT", "INT", 6, &[(1, 3)]));
    sim.set_u16(GROUP_MEMORY, 10, 0x1234);
    sim.set_f32(GROUP_MEMORY, 12, 2.5);
    sim
}

fn client(port: u16) -> Client {
    let source = Source::Addr(AmsAddr::new(AmsNetId::new(10, 0, 0, 5, 1, 1), 30001));
    Client::new(("127.0.0.1", port), Timeouts::new(std::time::Duration::from_secs(3)), source).expect("ads-rs connects")
}

fn plc_addr() -> AmsAddr {
    // not 127.0.0.1.1.1: ads-rs takes that for "this machine" and swaps in its own NetId
    AmsAddr::new(AmsNetId::new(192, 168, 1, 10, 1, 1), 851)
}

#[tokio::test(flavor = "multi_thread")]
async fn ads_rs_reads_the_simulator_like_a_real_client() {
    let sim = plc().await;
    let port = sim.port();
    tokio::task::spawn_blocking(move || {
        let c = client(port);
        let dev = c.device(plc_addr());
        let info = dev.get_info().expect("device info");
        assert_eq!(info.name, "Plc30 App");
        assert_eq!((info.major, info.minor, info.version), (3, 1, 4024));
        let (state, _) = dev.get_state().expect("state");
        assert_eq!(state, ads::AdsState::Run);
        let mut two = [0u8; 2];
        dev.read_exact(GROUP_MEMORY, 10, &mut two).expect("read");
        assert_eq!(u16::from_le_bytes(two), 0x1234);
        let mut four = [0u8; 4];
        dev.read_exact(GROUP_MEMORY, 12, &mut four).expect("read");
        assert_eq!(f32::from_le_bytes(four), 2.5);
    })
    .await
    .unwrap();
    assert_eq!(sim.counters().not_reads(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn ads_rs_decodes_the_symbol_and_datatype_tables_the_simulator_uploads() {
    let sim = plc().await;
    let port = sim.port();
    let (info, types, symbols, theirs) = tokio::task::spawn_blocking(move || {
        let c = client(port);
        let dev = c.device(plc_addr());
        let mut info = [0u8; 64];
        dev.read_exact(0xF00F, 0, &mut info).expect("upload info");
        let u = |i: usize| u32::from_le_bytes(info[i..i + 4].try_into().unwrap()) as usize;
        let mut types = vec![0u8; u(12)];
        dev.read_exact(0xF00E, 0, &mut types).expect("datatype upload");
        let mut symbols = vec![0u8; u(4)];
        dev.read_exact(0xF00B, 0, &mut symbols).expect("symbol upload");
        let theirs =
            ads::symbol::decode_symbol_info(symbols.clone(), types.clone()).expect("ads-rs decodes the tables");
        (info.to_vec(), types, symbols, theirs)
    })
    .await
    .unwrap();
    let (their_symbols, their_types) = theirs;
    assert_eq!(their_symbols.len(), 6);

    // what ads-rs reads is what was put into the simulator
    let by = |n: &str| their_symbols.iter().find(|s| s.name == n).unwrap_or_else(|| panic!("{n}"));
    let counter = by("MAIN.nCounter");
    assert_eq!((counter.ix_group, counter.ix_offset, counter.size, counter.typ.as_str()), (GROUP_DATA, 0, 4, "UDINT"));
    assert_eq!(counter.base_type, ADST_UINT32);
    let pump = by("MAIN.stPump");
    assert_eq!((pump.ix_offset, pump.size, pump.typ.as_str(), pump.base_type), (16, 12, "ST_Pump", ADST_BIGTYPE));
    assert_eq!(by("GVL.sName").size, 21);
    let st = &their_types["ST_Pump"];
    assert_eq!(st.size, 12);
    let fields: Vec<(&str, Option<u32>, usize)> =
        st.fields.iter().map(|f| (f.name.as_str(), f.offset, f.size)).collect();
    assert_eq!(fields, [("rSpeed", Some(0), 4), ("bOn", Some(4), 1), ("nStarts", Some(6), 2), ("aTemps", Some(8), 4)]);
    assert_eq!(st.fields[3].array, [(0, 0)]);
    assert_eq!(their_types["ARRAY [1..3] OF INT"].array, [(1, 3)]);

    // and this driver's parsers agree with ads-rs, field by field
    let (n_symbols, symbol_bytes, n_types, type_bytes) = parse_upload_info(&info).expect("info");
    assert_eq!((n_symbols as usize, symbol_bytes as usize), (6, symbols.len()));
    assert_eq!((n_types as usize, type_bytes as usize), (2, types.len()));
    let mine = parse_symbols(&symbols, 1000).expect("symbols");
    assert_eq!(mine.len(), their_symbols.len());
    for (m, t) in mine.iter().zip(&their_symbols) {
        assert_eq!(
            (m.name.as_str(), m.type_name.as_str(), m.group, m.offset, m.size as usize, m.base),
            (t.name.as_str(), t.typ.as_str(), t.ix_group, t.ix_offset, t.size, t.base_type)
        );
    }
    let my_types = parse_types(&types, 1000).expect("types");
    assert_eq!(my_types.len(), their_types.len());
    for m in &my_types {
        let t = &their_types[&m.name];
        assert_eq!(m.size as usize, t.size, "{}", m.name);
        assert_eq!(m.fields.len(), t.fields.len(), "{}", m.name);
        for (mf, tf) in m.fields.iter().zip(&t.fields) {
            assert_eq!((mf.name.as_str(), mf.offset, mf.size as usize), (tf.name.as_str(), tf.offset, tf.size));
        }
        let dims: Vec<(i32, i32)> = m.dims.iter().map(|d| (d.lower, d.lower + d.count as i32 - 1)).collect();
        assert_eq!(dims, t.array, "{}", m.name);
    }
    assert_eq!(adst::BIGTYPE, 65);
    assert_eq!(sim.counters().not_reads(), 0);
}

type Samples = Vec<(u32, u64, Vec<u8>)>;

/// Waits for `n` samples from ads-rs' own notification decoder: handle, FILETIME and bytes, in the order they came.
fn samples_of(next: impl Fn() -> ads::notif::Notification, n: usize) -> Samples {
    let mut out: Samples = Vec::new();
    while out.len() < n {
        let note = next();
        out.extend(note.samples().map(|s| (s.handle, s.timestamp, s.data.to_vec())));
    }
    out
}

/// D-499: ads-rs, written by someone else, adds and deletes notifications on the simulator and decodes the stream
/// frames the simulator sends (handles, FILETIMEs, several stamps and samples in one frame). The simulator's encoder and
/// the driver's parser are both held against it. ads-rs sends its delay and cycle in milliseconds where the
/// specification has 100 ns units (it passes `as_millis`), so nothing here asserts on the cycle value.
#[tokio::test(flavor = "multi_thread")]
async fn ads_rs_adds_and_deletes_notifications_and_decodes_the_stream_the_simulator_sends() {
    let sim = plc().await;
    let port = sim.port();
    sim.set_u32(GROUP_DATA, 0, 7);
    sim.set_f32(GROUP_DATA, 4, 1.0);
    let (c, rx, h1, h2, initial) = tokio::task::spawn_blocking(move || {
        let c = client(port);
        let rx = c.get_notification_channel();
        let dev = c.device(plc_addr());
        let attr = |len| {
            ads::notif::Attributes::new(
                len,
                ads::notif::TransmissionMode::ServerOnChange,
                std::time::Duration::from_millis(0),
                std::time::Duration::from_millis(100),
            )
        };
        let h1 = dev.add_notification(GROUP_DATA, 0, &attr(4)).expect("add 1");
        let h2 = dev.add_notification(GROUP_DATA, 4, &attr(4)).expect("add 2");
        assert_ne!(h1, h2);
        let initial = samples_of(
            || rx.recv_timeout(std::time::Duration::from_secs(5)).expect("a notification frame within 5 s"),
            2,
        );
        (c, rx, h1, h2, initial)
    })
    .await
    .unwrap();
    // the PLC's first notification of each place carries the value it holds now
    let first = initial.iter().find(|s| s.0 == h1).expect("a sample of handle 1");
    assert_eq!(first.2, 7u32.to_le_bytes());
    assert_eq!(sim.notifications().len(), 2);
    // one frame, two stamps, one sample each
    let (t1, t2) = (1_800_000_000_000u64, 1_800_000_000_250u64);
    sim.change_batch(&[
        (GROUP_DATA, 0, 99u32.to_le_bytes().to_vec(), t1),
        (GROUP_DATA, 4, 2.5f32.to_le_bytes().to_vec(), t2),
    ]);
    let (c, got) = tokio::task::spawn_blocking(move || {
        let got = samples_of(
            || rx.recv_timeout(std::time::Duration::from_secs(5)).expect("a notification frame within 5 s"),
            2,
        );
        let dev = c.device(plc_addr());
        dev.delete_notification(h1).expect("delete 1");
        dev.delete_notification(h2).expect("delete 2");
        assert!(dev.delete_notification(h2).is_err(), "a handle that is gone is an error");
        (c, got)
    })
    .await
    .unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0], (h1, filetime_of_unix_ms(t1), 99u32.to_le_bytes().to_vec()));
    assert_eq!(got[1], (h2, filetime_of_unix_ms(t2), 2.5f32.to_le_bytes().to_vec()));
    drop(c);
    let n = sim.counters();
    assert_eq!((n.add_notification, n.delete_notification), (2, 3));
    assert!(sim.notifications().is_empty());
    assert_eq!(n.forbidden(), 0);
}
