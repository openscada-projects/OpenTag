# 3. Deep dive

Reconciled with RFC 0001 (`docs/rfc/0001-rust-engine.md`, merged in #64). Where the Rust
engine already exists, this file describes it as built; where it does not yet, the text is
the target contract and names the issue that brings it.

## 3.1 Data model

### Identity and naming
| Concept | Internal (Python today) | Internal (Rust) | External (north, UI, API) |
|---|---|---|---|
| Channel | `Channel.name` | `ChannelId(u32)` | `Channel` |
| Device | `Device.id = "<channel>/<device>"` | `DeviceId(u32)` | `Channel.Device` |
| Tag | `Tag.name` (group path dot-joined, e.g. `LTI002.Pv`) | `TagIndex` (`u32`): dense device-local index into the device's slot (#41) | `Channel.Device.Group.Tag` |
| OPC UA node | — | — | `ns=<idx>;s=Channel.Device.Group.Tag` (KEPServerEX uses the same string form, so SCADA tag references survive the migration; ADR-0009) |
| MQTT topic | `opentag/<slug(channel)>/<slug(device)>/data` (D-012; `opentag` is `mqtt.topic_prefix`, D-028) | same | same |

Internal integer ids are assigned at config load and are stable only within one config
revision. Nothing persistent or external may store them; external interfaces always use
the dotted path.

### Tag definition (config)
`Tag(name, address, dtype, scan_ms, scale, enabled, description)` today
(`src/opentag/config/models.py`). Planned additions, each additive to the schema:
`array: {dims}` (1-D exists implicitly through the driver address syntax), `units`,
`eu_range`, `access` (only `read_only` accepted, ADR-0008), `alarms` (references),
`group` (explicit groups instead of dot-joined names, with a migration).

### Tag value (runtime)
```
TagValue {
  value:      Option<Value>    // Bool | Int(i64) | UInt(u64) | Float(f64) | Str | List(Value[]); None = never read good
  quality:    Quality          // good | bad_comm | bad_config | bad_decode | stale  (ADR-0006)
  source_ts:  Option<UtcTime>  // when the reply arrived, or the device's own timestamp when the protocol has one
  server_ts:  Option<UtcTime>  // when the store last accepted a write for the tag (Rust only; None = never written)
}
```
As built (#41): `Value` is the Rust name of the variant; narrower integer and float widths,
`DateTime` and `Bytes` arrive with the first driver that produces them. `server_ts` is set by
the store on every write it accepts (good, bad, or expired to stale) and is not part of the
admin API's JSON or the SubDevice payload, which stay identical to Python's.
Rules carried over from the Python cache (contract §2 of `docs/phase1_contracts.md`): a good
value replaces value, quality and `source_ts`; any other quality keeps the last value and the
last good `source_ts` and changes only the quality; never-read tags are `(None, stale, None)`.

## 3.2 Tag store and change-event bus
([ADR-0005](../adr/0005-north-plugins-tag-store-event-bus.md))

As built in `engine/crates/opentag-core/src/store.rs` (#41; deviations in D-066):

- **Layout.** One `DeviceSlot` per device: a contiguous `Vec<TagValue>` indexed by the
  device-local `TagIndex` (enabled tags in config order, `TagLayout`), a monotonic
  `version: u64`, `last_good`. Slots live in a `Vec` indexed by `DeviceId`; a device keeps
  its id for the life of the process. Measured: 68 B per tag for the values, 102 B per tag
  for the names and name index (04 §4.1).
- **Writers.** Exactly one writer per device: its channel worker (or, for virtual devices,
  the processing task that owns them). `TagStore::register(device)` returns the device's only
  valid `DeviceWriter`; registering it again (reload) makes earlier writers stale, so a
  worker that is still stopping cannot write over its successor. A write
  (`update`/`update_indexed`/`expire`) is one batch under a short per-device
  `std::sync::Mutex`; no global lock is on the write path. The channel worker writes once
  per cycle (all blocks of the rate group) and, for a device whose driver delivers values
  between scans, once for each run of pushed values in which no tag occurs twice (§3.3 push
  drivers, D-460).
- **Readers.** `get(device, tag)`, `snapshot(device)`; a snapshot is a copy taken under the
  device lock (125 tags: 2.6 µs). The guard is not `Send`, so no task can hold it across an
  await. North plugins get a read-only `TagStoreReader`.
- **Events.** After each write the writer publishes `Arc<ChangeBatch { device, layout,
  version, full, changes: [(TagIndex, TagValue)] }>` on a bounded `tokio::sync::broadcast`
  channel (default 4,096 batches) while it still holds the device lock, so one device's
  batches are on the bus in version order. `changes` holds the tags whose value, quality or
  `source_ts` changed, with their stored values; a write that changed nothing publishes
  nothing. `register` publishes the whole device (`full: true`) when its tags are new or
  changed. `send` never waits: writer methods are plain functions.
- **Lag.** A subscriber that falls more than the capacity behind receives `Lagged(n)`; its
  receiver jumps to the newest batch, and the subscriber resynchronises from `snapshot()`
  of the devices it serves, then ignores batches whose `version` is not newer than the
  snapshot's: conflation to the latest value, bounded memory (only unread batches are kept),
  and the scan loop never blocks. Skipped batches are counted in
  `north_lagged_total{agent}`; a `north.lagged` warning is logged at most every 10 s per
  subscriber.
- **Lossless consumers** (MQTT agents in interval/on-change mode, Sparkplug, data logger)
  turn events into outbox rows as fast as they arrive; the outbox, not the bus, absorbs
  downstream outages. If such a consumer still lags (CPU starvation), it logs a
  `north.lagged` event, increments `north_lagged_total` and resynchronises; that is the
  only path on which intermediate changes can be skipped, and it is observable.
- **Python today:** `ValueCache` plus the `on_cycle(device_id)` callback that the publisher
  uses to notice changes. Same semantics at device granularity. The Rust MQTT publisher keeps
  the Python publish rules (it compares snapshots with what it last published) and uses the
  bus only as its wake-up signal, so payloads stay byte-identical.

## 3.3 Driver contract

The Python ABC (`src/opentag/drivers/base.py`) is the reference. The Rust trait as built in
`engine/crates/opentag-core/src/driver.rs` (#64, RFC 0001 §2.5) mirrors it one to one:

```rust
#[async_trait]
pub trait Driver: Send {
    fn name(&self) -> &'static str;
    /// Pure: parse addresses, merge tags into wire blocks. No I/O, no protocol library calls.
    fn plan(&self, tags: &[&Tag]) -> Plan;                        // Plan { blocks, invalid: tag -> reason }
    fn connected(&self) -> bool;
    fn reports_connection(&self) -> bool;                         // = Python's "implements `connected`"
    fn connect_timeout(&self) -> Option<Duration> { None }        // e.g. Logix tag-list upload
    async fn connect(&mut self) -> Result<(), DriverError>;       // ONE attempt
    async fn close(&mut self);                                    // idempotent, never fails
    async fn read(&mut self, block: &dyn Block)                   // ONE attempt; downcast via as_any()
        -> Result<HashMap<String, TagValue>, DriverError>;        // every tag of the block, any quality
    async fn identity(&mut self) -> Map<String, Json>;            // {} when the device has none (as Python)
    fn pushes(&self) -> bool { false }                            // unsolicited values without subscribed blocks
    async fn subscribe(&mut self, request: &SubscribeRequest, sink: PushSink)   // after every connect; default: nothing
        -> Result<Subscribed, DriverError>;                       // Subscribed { refused: tag -> reason, keepalive }
}
pub trait Block { /* tags, describe, wire_requests, as_any */ fn subscribed(&self) -> bool { false } }
pub enum DriverError { Comm(String), ConnectionLost(String), BlockConfig(String), NotImplemented(String), Other(String) }
```

- Per-tag outcomes are expressed as the returned `TagValue`'s quality (`good`, `bad_decode`,
  and, where a protocol reports per-item errors such as Logix CIP status, `bad_config` or
  `bad_comm`), exactly like Python's `dict[str, TagValue]`.
- **`browse()`** (automatic tag generation). Python (#11): `async browse(*, expand_arrays=False) ->
  BrowseResult(tags, skipped)` on a connected driver, default `NotImplementedError`; read and list
  services only; every returned tag must plan cleanly. `ab_logix` maps the tag list uploaded at
  connect (no extra request). Rust: added to the trait with a default that returns `NotImplemented`,
  by the first port that needs it (follow-up to #11, after #43).
- **Crates:** `engine/crates/opentag-{core,drivers,north,api,engine}` (#64). Each driver moves
  to its own crate `engine/drivers/<name>` behind an `opentag-engine` Cargo feature (#67)
  before the ports pile up.

- There is **no write method** on the trait. A future `Writer` trait would live behind a
  Cargo feature and the approved write-safety RFC (ADR-0008).
- **Push drivers** (OPC UA client subscriptions, MQTT client, BACnet COV, DNP3 unsolicited
  responses). *Today (Python, #61):* the driver keeps the latest notification per tag in a
  buffer and `read()` returns it without wire traffic (`wire_requests() == 0`); the worker
  samples it once per rate period and still owns connection state, reconnect/backoff, health
  and demotion. `Driver.stale_by_read_time` makes staleness count from the last `read()`
  instead of the device timestamp, because monitored items report only changes. Cost: up to
  one rate period of latency, and changes between two reads are coalesced. *Rust, as built
  (D-460; users: `snmp` with `traps: true`, D-500, `ads` with `update_mode: subscribe`, D-497, `opcua_client` with `update_mode: subscribe`, D-461, `bacnet_ip` for `COV` tags, D-493, and `dnp3` with `update_mode: subscribe`, D-495):* the plan marks the
  blocks a driver will have delivered by subscription (`Block::subscribed`, pure, so `check`
  shows them without a connection). After every successful connect the worker calls
  `subscribe(request, sink)` under the channel's wire lock; the driver then hands values to the
  `PushSink` from its own task whenever the device sends them. They wait in a bounded
  per-device queue (four values per tag, at least 1,024 and above 65,536 one per tag; when it
  is full the newest value of every tag is kept and older ones are dropped and counted in
  `push_overflow_total{device}`),
  and a pump task writes them through the same code as a polled value (scaling, quality,
  `source_ts`), each value of a tag as a store update of its own, in order. The pump holds
  neither the device's state lock nor the wire lock, so a scan and a push never wait for each
  other; the wire rule (one request of the engine on the channel at a time) covers `subscribe`
  like `connect` and `read`, not the receiving. Subscribed blocks are not polled; tags the
  device refuses are planned again and polled at their rate. A subscribed tag is not stale
  while its subscription shows signs of life within the keep-alive the driver named; a
  subscription that is silent, reported lost or whose connection closed is dropped, the worker
  connects and subscribes again, and if that fails the tags go `bad_comm` like polled ones.
  The worker still owns connection state, reconnect and backoff, health and demotion. There
  is still no write method: subscribing is a read-side service.
- **Sync libraries** run on the channel's single-thread executor (Python, D-015) or a
  dedicated blocking thread per channel (Rust, `spawn_blocking` is not used for long-lived
  sockets).
- **Registration.** Rust drivers are crates compiled in behind Cargo features and registered
  in a static driver table, like `src/opentag/drivers/__init__.py`. No dynamic loading of
  Rust code (Rust has no stable ABI).
- **Out-of-process drivers** speak `opentag.plugin.v1` over gRPC (Unix socket, or loopback
  TCP with a per-run token): `Hello`, `Plan`, `Open`, `Connect`, `Read`, `Close`, `Identity`,
  `Browse`, `Subscribe` (server stream), `Health`. The engine supervises the process (spawn,
  restart with backoff, kill on stop) and maps a dead plugin to `ConnectionLost` for its
  devices. Used for the Python driver host during migration and for libraries that must stay
  in a separate process (GPL, crash-prone C code). *As built (#49):* contract and launch rules
  in `proto/README.md`; engine side `engine/crates/opentag-plugin` (`PluginRegistry` prepares
  plans before the registry is built, so `plan()` stays pure; `PluginDriver` implements the
  trait; `PluginHost` supervises one process per channel); host side `src/opentag/plugin_host.py`
  (the Python driver classes unchanged, one channel executor per process). A device opts in
  with `plugin: python`. Added latency per read ~0.6 ms p50 / ~1.1 ms p99 (04 §4.1, D-092).

## 3.4 Error and retry handling

| Condition | Raised as | Worker action | Tag quality |
|---|---|---|---|
| Address cannot be used (parse, type, size) | `Plan.invalid` (config time) | never sent | `bad_config` once |
| Device permanently rejects the block (Modbus 01/02/03, PCCC STS 0x10, CIP 0x04/0x05) | `BlockConfigError` | block disabled until reload; cycle *neutral* | `bad_config` |
| One attempt failed (timeout, transient device error) | `CommError` | retry up to `retries`; a closed socket is reopened once inside the same budget | `bad_comm` after the last retry |
| Connection gone (refused, reset, peer close) | `ConnectionLost` | close; reconnect with backoff 1 s → 60 s, reset on success | `bad_comm` |
| Value undecodable | `Reading::Decode` / `DecodeError` | none | `bad_decode` for that tag only |
| No good read within 3 × effective rate | stale tick | none | `stale` |
| `demote_after` consecutive failed cycles | — | device demoted for `demote_for_ms`, then one probe | unchanged |
| Driver call exceeds its safety net (`timeout × 1.25 + 0.1 s` × wire requests) | treated as `CommError` | connection closed | `bad_comm` |
| Rust device loop panics or errors | caught at the device task boundary | device loop resumes after 1 s, `device.loop_error` event logged, `driver_panics_total{device}` (#66) | `bad_comm` until recovered |
| Out-of-process plugin dies | plugin host reports | restart with backoff; its devices are `ConnectionLost` | `bad_comm` |
| Broker / database / north peer down | north agent | outbox keeps rows, link retries with backoff | — |
| Outbox full (`max_bytes`) | outbox | drop oldest, `saf_dropped_total` | — |
| Invalid config on reload | config manager | reload rejected, old config keeps running (done) | — |
| Clock jump | — | schedules use the monotonic clock; timestamps use UTC wall time | — |

Known limit (D-015, same as KEPServerEX): a device that accepts TCP but never answers slows
the other devices on its channel until it is demoted. Sites with one device per channel are
not affected; the per-channel concurrency option (FR-3) is the mitigation for the others.

## 3.5 North plugin contract

```rust
#[async_trait]
pub trait NorthPlugin: Send {
    fn kind(&self) -> &'static str;                                // "mqtt", "sparkplug", "opcua", ...
    async fn run(self: Box<Self>, ctx: NorthContext) -> Result<(), NorthError>;   // until ctx.shutdown
}
pub struct NorthContext {
    pub agent: String,                       // agent name: north_lagged_total{agent}, logs
    pub store: TagStoreReader,               // get / snapshot / address-space browse
    pub events: ChangeReceiver,              // bounded broadcast; Lagged(n) => resync
    pub outbox: Option<Outbox>,              // present when the agent's config says durable
    pub status: DeviceStatusReader,          // health per device for status topics / system tags
    pub demand: DemandReader,                // rate-limited read_once, only if the device allows it
    pub shutdown: CancellationToken,
}
```

As built in `engine/crates/opentag-north/src/plugin.rs` (#41): `NorthContext::new(agent,
store, status)` subscribes to the bus (start from snapshots taken after it);
`plugin::spawn(plugin, ctx)` runs a plugin on its own task and `NorthHandle::stop(grace)`
cancels `shutdown`, then aborts after the grace period. The MQTT publisher is the first
plugin (`kind() == "mqtt"`, agent `mqtt`): the runtime restarts it on reload and keeps the
MQTT link and its outbox. `DemandReader::read()` serves the store until devices can opt in
to demand reads (`allow_demand_reads` arrives with the OPC UA server, #46).

- **Caching and device reads.** Every north read is served from the tag store
  (KEPServerEX "initial updates from cache"). An OPC UA `Read` with `maxAge = 0`, or an OPC DA
  device read, becomes a demand poll only when the device sets `allow_demand_reads: true`, and
  at most once per device per `min_scan_ms`; otherwise it returns the cached value. This
  protects PLCs with few connections from SCADA clients.
- **Client-driven scan rate** (FR-3): servers report the fastest sampling interval their
  clients request per tag; the scheduler uses `max(requested, min_scan_ms)` when the tag has
  no fixed rate. Off until the OPC UA server supports it.
- **Address space** for servers is generated from the registry: folders for channels,
  devices and groups; variables for tags with `DataType`, `AccessLevel = CurrentRead`,
  `EURange`, `EngineeringUnits`, `Description`; `_System`/`_Statistics` virtual devices.

## 3.6 Configuration API (contract for the `web-ui` PR and both engines)

- Resources: `/api/v1/channels`, `/channels/{ch}/devices`, `/devices/{id}/tags`, `/north`,
  `/plugins`, `/project` (whole document), `/project/revisions`, `/project/import`
  (KEPServerEX JSON), `/project/validate` (= `opentag check`).
- Reads return the resource plus `revision`; writes require `If-Match: <revision>` and fail
  with `412` on a conflict (optimistic concurrency: two people editing never silently
  overwrite each other).
- Every write is validated against the same JSON Schema and the same semantic checks as the
  loader, persisted atomically, appended to the audit log (user, time, JSON diff), and then
  applied with the diff-based reload (only changed channels restart, done).
- Live data: `GET /api/v1/devices/{id}/values` (done; the unversioned `/devices/{id}/values` stays for existing clients) and a WebSocket
  `/api/v1/ws` subscription (device or tag list → change events), the Quick Client feed.
- Auth: bearer token today (D-019); users/roles per the security RFC. `/health` and
  `/metrics` stay open for monitoring.
- The OpenAPI document is generated, committed and drift-tested so both engines can be
  tested against it.
- **Python engine, as implemented** (`src/opentag/api/config_api.py`, decisions D-039 to D-044):
  the resources above except `/north` and `/plugins` (with staged imports `/project/import/{id}[/apply]`, #33, D-087), plus `/map…` and `/overrides…` for the v1
  file layout, `/project/status|pending|schema`, `/whoami`, `/status`, the open `/auth-info`, and
  `/devices/{id}/status|values|plan|identity`, `POST /devices/{id}/read-once`, `POST /reload`.
  List reads return `{items…, revision}` with an `ETag` too. Writes without `If-Match` get `428`. A write changes the files only; `POST /api/v1/reload`
  applies it, or `?apply=true` on the write reloads right after it (deviation, D-039). Roles are
  `viewer` (GET) and `admin` until the security RFC. The WebSocket feed is `GET /api/v1/ws` (`live.py`, #31,
  D-067: subscribe, snapshot, changes conflated to one message per device per 250 ms, auth in the handshake);
  the OpenAPI document is committed (`api/openapi.json`, #32, D-064). The web UI (`/ui/`, ADR-0010) uses only these routes.

## 3.7 Security

| Surface | Mechanism |
|---|---|
| Admin/config API | Bearer tokens now; users with roles viewer / operator / engineer / admin (security RFC); TLS optional (reverse proxy or built-in) |
| OPC UA server | Security policies None (off by default when bound beyond loopback), Basic256Sha256, Aes128_Sha256_RsaOaep, Aes256_Sha256_RsaPss; anonymous off by default; username/password and X.509 user tokens; trust list managed from the UI |
| MQTT/Sparkplug | TLS with CA file (done), username + password from env (done), client certificates (planned) |
| Modbus/DNP3/IEC 104 servers | Bind address allow-list; DNP3 Secure Authentication v5 and IEC 62351 only if a library supports them (not a blocker) |
| Secrets | Env vars or files named in config (done); never logged (structlog processors redact known secret keys) |
| Audit | Every config change, login, token use for writes to OpenTag state (alarm ack), and every future PLC write |
| Supply chain | Licence gate (`cargo-deny`, Python allow-list), pinned lockfiles, no telemetry |
