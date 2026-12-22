# 0004. Driver contract; compiled-in Rust drivers plus out-of-process gRPC plugins

- Status: Accepted (amended 2026-11-17 after RFC 0001, see the end)
- Date: 2026-11-17
- Deciders: technical lead

## Context
The Python `Driver` ABC (`src/opentag/drivers/base.py`) has proven itself on three
protocol families: a pure `plan()`, one-attempt `connect()`/`read()`, a small error
taxonomy, and the worker (not the driver) owning retries, backoff, demotion and scaling.
The Rust engine needs the same contract. Some protocol stacks are not Rust, are copyleft,
or are too crash-prone to run in the engine process; during migration the Rust engine should
be able to use the existing Python drivers.

## Decision
1. The Rust `Driver` trait mirrors the Python ABC exactly in semantics
   ([03 §3.3](../architecture/03-deep-dive.md#33-driver-contract)): `plan` (pure),
   `connected`, `connect_timeout`, `connect`, `close`, `read`, `identity`, `browse`;
   errors `Comm`, `ConnectionLost`, `BlockConfig`, per-tag `Decode`/`BadConfig`/`BadComm`.
   **No write method.** Push-style drivers add `subscribe`.
2. Rust drivers are crates in `engine/drivers/<name>`, compiled in behind Cargo features,
   registered in a static table. No dynamic loading of Rust libraries.
3. **Out-of-process plugins** speak `opentag.plugin.v1` (gRPC over a Unix socket, named pipe
   or loopback TCP; `.proto` files in `proto/opentag/plugin/v1/`). The engine spawns,
   supervises and restarts them. Uses: the **Python driver host** (runs any existing Python
   driver), copyleft stacks shipped as separate packages ([ADR-0007](0007-oss-licence-policy.md)),
   vendor or C libraries that may crash.
4. Concurrency default is **one request on the wire per channel** (D-015); a channel may
   opt into `max_inflight > 1` for protocols with transaction ids, per driver capability.
5. A new driver is accepted when it has: a simulator in the Python harness validated by an
   independent client library, conformance vectors for `plan()` and decode, read-only guards
   with a test that write services are refused or never built, `docs/driver_params.md`
   entries, and KEPServerEX import mapping where KEPServerEX has the driver.

## Consequences
- The core never changes for a new protocol (as Phases 2 and 3 showed in Python).
- Out-of-process calls cost ~50–100 µs, negligible against field RTTs.
- Third parties cannot hot-load native drivers; they use the plugin protocol.

## Alternatives considered
- Dynamic Rust plugins (`.so`/`.dll` via `abi_stable`): fragile, unsafe across compiler versions.
- C ABI plugins: unsafe, every plugin must re-implement framing and error mapping.
- WASM components: promising sandbox and stable ABI, but no socket story mature enough yet.

## Revisit when
WASM component networking matures, or third-party driver demand appears (05 "revisit").

## Amendment (2026-11-17, after RFC 0001 / #64)
- The trait as built (`opentag-core::driver`) is the contract; `docs/architecture/03-deep-dive.md`
  §3.3 shows it. Differences from the first sketch are deliberate and accepted: `name()` and
  `reports_connection()` mirror Python, `read()` takes `&dyn Block` and returns a map of
  `TagValue` with per-tag qualities, `identity()` returns `{}` instead of failing, errors add
  `NotImplemented`/`Other`. `browse()` arrives with #43.
- Crate layout: `engine/crates/opentag-{core,drivers,north,api,engine}`; each driver gets its own
  crate `engine/drivers/<name>` behind a Cargo feature (#67).
- Push drivers: the Python OPC UA client (#61) samples a notification buffer per rate period;
  the Rust `subscribe()` path comes with #46.

## Amendment (2026-11-26, after #49)
- The plugin protocol is built (`proto/opentag/plugin/v1/driver.proto`, `proto/README.md`): the Rust
  engine runs a device's driver in the Python driver host when the device says `plugin: python`, one
  host process per channel. Named pipes are not used: Windows uses loopback TCP with a per-run token.
- Measured cost of a call is ~0.6 ms p50 / ~1.1 ms p99 per read on a 4 vCPU VM, not the 50–100 µs
  estimated above: Python grpcio's fixed per-call cost. Still small against field round trips
  (04 §4.1, D-092).

## Amendment (2026-12-10, the push path, D-460)
- "Push-style drivers add `subscribe`" (Decision 1) is built. The trait gains two methods with defaults
  that change nothing for a polled driver: `pushes()` (false) and `subscribe(request, sink)` (subscribes
  to nothing), and `Block` gains `subscribed()` (false). A driver that uses them hands values to a
  `PushSink` at any time; the worker writes them to the tag store through the same code as a polled value.
  [03 §3.3](../architecture/03-deep-dive.md#33-driver-contract) describes the path.
- Still **no write method**: subscribing is a read-side service, like BACnet SubscribeCOV (D-303). The
  guard `tests/no_write_in_driver_trait.rs` covers the new methods.
- Decision 4 (one request on the wire per channel) covers what the engine sends, `subscribe` included.
  Receiving an unsolicited message is not a request and takes no turn on the wire.
- The worker, not the driver, still owns reconnects, backoff, health, demotion, scaling and staleness: a
  driver reports that its subscription is alive (`PushSink::alive`) or lost (`PushSink::lost`) and the
  worker acts on it.
- Users: `snmp` with `traps: true` (D-500, D-501: v1/v2c traps and informs delivered between scans, tags still polled, no keep-alive), `ads` with `update_mode: subscribe` (D-497, device notifications; D-498), `opcua_client` with `update_mode: subscribe` (D-461), `bacnet_ip` for `COV` tags (D-493) and `dnp3`
  with `update_mode: subscribe` (D-495: every event of a point with the outstation's time, event polls of
  their own through `service`, unsolicited responses confirmed from the receive task, D-496). The
  plugin protocol (`opentag.plugin.v1`) has no subscribe call yet; an out-of-process driver is polled.
- A subscription that needs wire work of its own (renewing a BACnet COV lifetime, a check read, a DNP3
  poll between scans) says when in `Subscribed::service_in`, or asks at once with `PushSink::request_service`;
  the worker calls `Driver::service()` under the channel's wire lock from the device's poll task, so it never
  overlaps a scan or another device's request (D-492). The default asks for nothing and costs nothing.
