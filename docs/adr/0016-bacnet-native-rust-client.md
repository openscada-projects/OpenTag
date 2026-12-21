# 0016. BACnet/IP: native Rust read-only client; bacpypes3 simulator and a second independent peer

- Status: Accepted (2026-12-03, after the re-check below; D-300, D-301)
- Date: 2026-11-25, amended 2026-12-03
- Deciders: technical lead

## Context
BACnet/IP is a tier-2 KEPServerEX driver used in building automation. The BACnet spike
([`docs/spikes/bacnet.md`](../spikes/bacnet.md), #15) checked each candidate's licence at a
pinned tag:

- **bacnet-stack** has a GPL-with-linking-exception core and two plain-GPL files. Its client
  cannot reassemble segmented replies.
- **The permissive Rust crates** are either pre-1.0 with a single author and an MSRV above the
  engine's (rusty-bacnet), stalled (rustbac), or without segmentation (bacnet-rs).
- **bacpypes3** is pure Python. It declares MIT in its pinned pyproject but ships no licence
  text. Its local objects can act as a complete test device.

A ~520-line prototype client covered the whole read subset against a bacpypes3 device:

- Who-Is/I-Am, RP and RPM;
- segmented responses;
- COV;
- foreign-device registration through a BBMD;
- `browse()`.

## Re-check, 2026-12-03 (D-300)
ADR-0018 asks for an existing Rust crate first. Checked again on crates.io and GitHub, with `cargo deny` run with
`engine/deny.toml` against a scratch project for each of the first three:

| Crate | Version (released) | Licence (cargo-deny) | MSRV (engine: 1.85) | Maintenance and scope | Outcome |
|---|---|---|---|---|---|
| rusty-bacnet (`bacnet-client` and family) | 0.15.0 (2026-10-29) | MIT: passes | **1.95** | very active, still pre-1.0 (0.12 to 0.15 in one month), one author for almost all commits | not a dependency; **test-only second peer** (D-301) |
| rustbac (`rustbac-client`) | 0.4.1 (2026-05-12) | MIT OR Apache-2.0: passes | 1.85 | **no commit since 2026-05-12**, one author; the client also carries every write and device-control service | not adopted (not maintained) |
| bacnet-rs | 0.3.2 (2026-09-02) | MIT OR Apache-2.0: passes | **1.88** | "not yet production-ready" in its README, segmentation "Not implemented" | not adopted |
| embedded-bacnet, bacnet-emb | 0.3.0 (2024-05), 0.13.30 (2026-03) | Apache-2.0; MIT OR Apache-2.0 | not declared | small `no_std` codecs, little use | not adopted |

No permissive and maintained crate covers the read subset within the engine's toolchain, so the decision stands.

## Decision
1. Implement BACnet/IP natively in Rust as a codec crate (no I/O) and a driver crate, covering
   the read subset in spike §3. RPM is the batching read, split by the device's max APDU.
   Segmented ComplexACKs are reassembled. COV runs on the push path, and foreign-device
   registration covers other subnets.
2. **Read-only by construction** (ADR-0008). The framing API can send only ReadProperty,
   ReadPropertyMultiple and SubscribeCOV (and Who-Is, a foreign device registration, SegmentACKs, and, since
   D-494, the SimpleACK of a ConfirmedCOVNotification: a reply that names no object and carries no value; kept by the lead's decision, D-516). The address parser refuses the write-only
   `PRIORITY` and `RELINQUISH` modifiers.
3. **Addresses.** KEPServerEX's `<ObjectType>.<Instance>.<Property>[index] [COV]` is accepted, so imported tags read
   unchanged; the short form `AI:1`, `AV:3.PV` is what OpenTag writes (browse); a numeric form is added for
   proprietary types and properties.
4. **Quality.** Spike §5 maps `StatusFlags` and `Reliability` to the five qualities; this is the
   mapping table ADR-0006 asks for. `source_ts` is the arrival time.
5. **Test peers (amended, D-301).** The repository is Rust only (ADR-0018, D-159), so no Python simulator is written.
   The simulator is Rust, in `opencap-testkit`. The independent peers are rusty-bacnet's server (MIT, test only, in a
   workspace of its own because it needs Rust 1.95) in CI, and bacpypes3 0.1.0, whose encoders produced the committed
   frame vectors (`tests/conformance/bacnet_ip/frames/`). bacnet-stack is not linked.

## Consequences
- The codec is `engine/crates/opencap-bacnet` (no I/O, no dependency), the driver `engine/drivers/bacnet_ip`.
- The engine keeps its MSRV and adds no C toolchain.
- We own segmentation and COV renewal. Both are tested against two peers.
- KEPServerEX's object type and property spellings beyond AnalogInput and AnalogValue still
  have to be checked against PTC's manual (import-mapping follow-up).

## Alternatives considered
- **rusty-bacnet as a dependency:** the most complete permissive option, but it is pre-1.0,
  has one main author and needs MSRV 1.95. Revisit at 1.0.
- **bacnet-stack through FFI:** copyleft terms on modified files, the two plain-GPL files, no
  client segmentation, and C code in the engine process.
- **rustbac / bacnet-rs:** stalled, or lacking segmentation.

## Revisit when
- rusty-bacnet (or another permissive stack) reaches 1.0 with more than one maintainer and
  passes the simulator suite.
- BACnet/SC or MS/TP is requested. Both are out of this subset.
