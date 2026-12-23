# RFC 0002 phase 1: implementation design (REST writes, Modbus TCP and Logix)

Status (2026-12-01): **steps 1 to 3 are merged (audit chain D-166, `operator` role D-167, grants schema D-175); step 4 (the
`writes` feature, the pipeline, the state machine, the REST routes, the simulator as the test double) is D-190.** The
Modbus TCP and Logix writers (steps 5 and 6) are next. No release build has the write path: the cargo feature `writes`
is in no `default` and in no workflow that ships a binary (a test checks). Where this note and the code differ, the
code and [D-190](../decisions.md) win; the main differences: the routes are `/api/v1/writes/request|{id}/confirm|{id}/approve|{id}/cancel`
instead of the per-tag routes of §7, and the audit actions are `write.request`, `write.sending`, `write.done`, `write.refused`,
`write.cancelled`, `write.killswitch`, `write.maintenance_open|close`. [RFC 0002](../rfc/0002-write-safety.md) (accepted,
D-115) is the authority: every §14 prohibition stays, and where this note and the RFC differ, the RFC wins.
Since 2026-12-23 the principals are [user accounts](../rfc/0005-user-accounts.md), not tokens: where this note says token name, read the
name of the account (the confirmation token is another thing).
Phase 1 = REST (and the UI through REST), `single` and `two_person` confirmation, Modbus TCP and Logix, the
audit log, the kill switch. Everything is off by default.

## 1. Decisions needed from the lead before code

1. **Roles.** RFC 0002 §4 names `operator` and `engineer` from RFC 0005, which does not exist. Today a token is
   `viewer` or `admin`. Proposal: add one role, `operator` (may use the write routes on granted tags, nothing
   else), keep `admin` for everything else including grants and the maintenance window (so `engineer` is
   `admin` in phase 1). A principal is its **token name**; two-person needs two tokens with different names.
   The start-up check refuses two tokens with the same *secret* today; phase 1 adds the same refusal for the
   same *name*, so one identity cannot approve its own request with a second token. Whoever holds `admin` can write
   too if a tag lists `admin` in `roles`; nothing writes by default.
2. **Where grants live.** RFC §4 puts `write` blocks and device `writes` in project v2 (`project.json`).
   The configuration API cannot change a v2 project yet (D-119). Proposal: in phase 1, grants are edited **in
   the file** (file access on the node, as for the node switches), validated at load, and the first
   config-write slice for v2 comes later. A v1 project (`devices.json`) cannot hold grants, so a node that wants
   writes must be v2. This keeps "grants created by an import" impossible (§14.2).
3. **Audit file and rotation.** D-118 said one file holds the config and the write audit. Two facts change the
   code: RFC §11 wants the lines **hash-chained**, and the present `AuditLog` rotates by renaming the file over
   `<name>.1`, which **drops the older `.1`**. That cannot meet "at least 1 year, never truncated". See §6.
4. **Interlock language.** #23 (derived tags) is not built. Use the RFC §16 fallback: `TAG == value`
   (also `!=`) joined with `&&`, on tags of the same device. Anything richer is a later change.

## 2. Module layout

One cargo feature, **`writes`**, not in any `default` and not in the release workflow's build, so a published
binary contains no write code (RFC §3 "Build", §10, §12).

| Crate | Always built (inert) | Only with `--features writes` |
|---|---|---|
| `opentag-core` | config models for `writes` and `write` blocks (parse and validate, so a project loads the same on every build); `reasons` for the write refusals; the audit chain (§6) | `writes::` module: `Writer` trait, `pipeline`, `validate`, `limits`, `confirm`, `interlock`, `maintenance`, `killswitch`, `Idempotency` |
| `opentag-api` | nothing (the routes do not exist) | the write routes (§7) |
| `opentag-engine` | `writes status` in `_System`/support text says `built: false` | wiring, `opentag writes on\|off\|status`, SIGUSR2, start-up check |
| `drivers/modbus_tcp` | the read-only guard tests (D-162 stays) | `write.rs` (FC05, FC06, FC15, FC16, FC22 builders), allow-list guard |
| `drivers/ab_logix` | read-only guard | `write.rs` (Write Tag 0x4D, Write Tag Fragmented 0x53), allow-list guard |

- `Driver` gains **no** method. A driver that can write also implements `Writer` (a separate trait in
  `opentag-core::writes`, `#[cfg(feature = "writes")]`): `async fn write(&mut self, req: &WriteFrame) ->
  WriteOutcome`. The registry returns `Option<&mut dyn Writer>`. The test `no_write_in_driver_trait` (D-162)
  keeps passing on the default build.
- **Guards become allow-lists** inside the feature (RFC §10): a driver builds a write frame only from a
  `WriteFrame` that the pipeline created, carrying the approved tag's address. The existing refusals
  (`WRITE_SERVICES`, FC checks) stay for every path that is not `Writer::write`; the read-only guard tests
  run unchanged on the default build, and a second run with the feature checks that a write frame can only be
  built through `Writer`.
- **No libplctag.** Logix is native CIP, Modbus is native; the FFI allow-list (`plc_tag_*`) is untouched and
  `plc_tag_write` stays forbidden. PCCC, S7, MC, FINS are phase 3.
- `WriteFrame` has no public constructor outside `opentag-core::writes::pipeline`.

## 3. Config keys

`node.yaml` (v2) or `poller.yaml` (v1 node): per node, never synced or exported.

```yaml
writes:
  enabled: false                 # master switch, default false
  interfaces: []                 # phase 1: [rest]
  audit_retention_days: 365      # minimum 365; lower values are refused at load
  maintenance_max_hours: 8       # window length cap (RFC §8); 8 is also the ceiling
  limits: {per_device_per_min: 60, per_principal_per_min: 30, per_node_per_min: 300,
           refusals_before_suspension: 20, suspension_minutes: 10}
  confirm_ttl_s: 60              # preview token (RFC §7)
  two_person_ttl_s: 300          # pending request
  idempotency_hours: 24
```

`project.json` (v2), exactly the RFC §4 shape: device `writes: {enabled, identity}` and tag
`write: {roles, interfaces, min, max, max_step, allowed, max_per_minute, confirm, interlocks,
maintenance_only, read_back}`. Rules enforced at load, with conformance cases in
`tests/conformance/config/` (the same JSON data for any engine): numbers need `min` and `max`, strings need
`max_length` or `allowed`, arrays and structs are not writable, `write` only on enabled tags of a device whose
driver implements `Writer`, `interfaces` a subset of the node's, no wildcard form exists in the schema.
`identity` of a device is read once and **pinned** by the engineer; `"none"` is allowed only for a protocol
with no identity and shows as a warning. On a build without the feature, a project that has grants loads with
one warning per grant ("this build has no write feature; the grant is ignored") and nothing else changes.

Kill switch file: `writes.disabled` next to `node.yaml`, checked on **every** request (a `stat`, no cache).

## 4. The pipeline

One function, `pipeline::submit(request) -> Outcome`, for every source (RFC §10). In order, the first refusal
ends it and is audited with its reason code:

```
build feature (compile time)
 → node writes.enabled → kill switch file → interface listed → device writes.enabled → tag grant
 → principal role in tag.roles → this node is the active node (ADR-0012)
 → type (exact dtype, no NaN/Inf, in range) → range min/max → inverse scale (+ raw range, invertible only)
 → allowed set → bit-in-word refusal (Modbus .b, Logix .n) → step against the last GOOD value (≤ 2 × scan)
 → interlocks (fresh and good, else refused) → maintenance window (maintenance_only)
 → rate limits (tag, device, principal, node) → idempotency key / timestamp (±60 s)
 → identity pin (device identity read this session, equals the pin)
 → confirmation (§5)
 → audit "pending"  (fail closed: if the line cannot be written, stop)
 → driver Writer::write (one attempt, never retried)
 → read-back (immediate read of the tag, or the next poll)
 → audit "done" with the outcome
```

Outcomes: `written`, `refused(reason)`, `unknown` (timeout after send, or connection lost after send; the
read-back decides and the line says `unknown` until then), `read_back_mismatch` (warning event with both
values). Writes to one device go out one at a time, in request order, between poll blocks, on the channel's
wire lock (D-015). A **timeout never becomes failed**. Reason codes are added to the closed list in
`opentag-core::reasons` (`write.*`), with a test that every refusal in the pipeline has one.

Modbus TCP (phase 1): coil FC05, holding register FC06 for 16-bit, FC16 for 32-bit and float32 (word order from
the tag's existing parameters), FC22 for a bit in a register **only when the device is configured to support
it** (default: refused). Logix: Write Tag (0x4D) for scalar BOOL, SINT, INT, DINT, REAL by symbolic path with
the type from the tag's dtype; strings, arrays, structs and `.n` bits are refused.

## 5. Confirmation and two-person state machine

State is **in memory**; a restart cancels everything pending (nothing is half-done: a write is sent only from
state `approved`, and that transition and the send are one step under the device lock).

```
              preview (single)            confirm {token, value}
 (none) ───────────────► PREVIEWED ─────────────────────────────► SENDING ──► DONE / UNKNOWN / FAILED
                          │  ttl 60 s → EXPIRED
 two_person:  submit ───► PENDING ──approve (other principal)──► SENDING
                          │ ttl 300 s → EXPIRED   │ cancel (requester) → CANCELLED
                          └─ failover / kill switch / restart → CANCELLED
```

- **Preview** returns the RFC §7 fields (device, identity, site, tag, current value with age and quality,
  requested and raw value) and a random 256-bit token held in memory, bound to
  `(principal, device, tag, value, config revision, identity pin)`. Any change of those between preview and
  confirm makes the token invalid. A token works once.
- **Two-person:** `PENDING` holds the same preview; the approver is a different principal **name**, has a write
  role for the tag, sees a fresh preview (values re-read) and the pipeline's checks run again at approval time
  (a value that went stale, an interlock that changed, a rate limit are refused then). The requester can
  cancel. Expired and cancelled requests are in the audit.
- `confirm: none` skips only this stage.
- The kill switch, a failover to standby (the node learns it is no longer active) and `writes.enabled` turning
  false at reload cancel every `PREVIEWED` and `PENDING` entry.

## 6. Audit

Same file and `AuditLog` writer as the config audit (D-118), entries with `action` starting `write.`
(`write.request`, `write.done`, `write.refused`, `write.cancelled`, `write.approved`, `write.killswitch`, ...).
Changes to the log itself, all made before any write code:

1. **Hash chain.** Every line gets `seq` and `prev` (SHA-256 of the previous line's bytes). Old lines without
   them stay valid; the chain starts at the first line that has `seq`. An `opentag audit verify` command
   walks it. A test deletes and edits a line and expects the break to be found.
2. **Rotation without loss.** At the size limit the file is renamed to `audit-<seq>.jsonl` (then gzip), never
   over an existing file; the new file's first line carries `prev` of the last line. Files are deleted only
   when every line in them is older than `audit_retention_days`. Today's `<name>.1` overwrite is replaced.
3. **Content** per RFC §11: who, role, approver, interface, client address, node and active flag, device with
   pinned and observed identity, tag and address, requested and raw value, previous good value with age,
   interlock results, request id or idempotency key, config revision, outcome with the wire status, latency.
4. **Fail closed.** If a `write.request` line cannot be written, the pipeline refuses and raises a critical
   event; `write.done` failing after a send raises the same event (the write happened; it is recorded in the
   next successful line as `unlogged_outcome`).
5. **Idempotency keys** are rebuilt at start-up from the last `idempotency_hours` of the audit file (no second
   store), so a restart does not reopen a replay window.

## 7. REST routes (all behind the features and switches of §3)

| Route | Purpose |
|---|---|
| `POST /api/v1/devices/{id}/tags/{tag}/write/preview` `{value}` | `single`: the preview and token (200) |
| `POST /api/v1/devices/{id}/tags/{tag}/write` `{value, token?}` + `Idempotency-Key` + `Date` | `single` with token: write (200); `two_person`: pending (202 `{request_id}`) |
| `POST /api/v1/writes/{request_id}/approve` · `/cancel` | the approver · the requester |
| `GET /api/v1/writes?state=pending` · `GET /api/v1/writes/status` | pending list · node state (built, enabled, kill switch, interfaces, counters) |
| `POST /api/v1/writes/off` | kill switch (any principal that can write, or admin): creates `writes.disabled` |

There is **no route that turns writes on** (RFC §13, §14.10); `opentag writes on --reason "…"` runs only on the
node, needs file access, and writes an audit line. Status codes: 403 role, layer or standby, 409 state (token
used or changed, pending expired), 422 validation with the reason code, 429 rate limit, 503 audit unavailable.
The UI never shows write controls unless `GET /api/v1/writes/status` says built and enabled; the guard test
(D-162) then skips only the `writes.` string prefix.

## 8. Tests (Rust only, simulators only)

All tests run against local simulators and `192.0.2.x`; with the feature enabled, a test configuration accepts
only loopback and documentation addresses (RFC §12, §14.1). New dev crate `opentag-testkit` (also the first
step of the Python removal plan): a Modbus TCP slave and a CIP/EtherNet-IP responder (or `opentag-ab-server`)
**behind a counting TCP proxy** that records every request's function or service code, so "zero write frames"
is measured on the wire, not inferred.

1. **Absence on the default build:** the existing read-only guards and `no_write_in_driver_trait`; a test that
   `Writer` and the routes are not in the binary (`strings`-free: a cargo test that the symbol cfg is off).
2. **Layer matrix** (feature on): for each layer of §4 switched off or failing alone, a write attempt ends in
   the right refusal with **0 write frames** at the proxy. Layers: node, kill switch, interface, device, tag
   grant, role, standby, each validation rule, interlock false and unknown, stale value, maintenance closed,
   each rate limit, replay (same key, old timestamp), identity mismatch, missing/expired/reused token, same
   principal approving, audit file unwritable.
3. **Property test:** over all combinations of the on/off layers (2^n with a small hand-rolled enumerator, no
   new dependency): a frame appears **iff** all are on.
4. **Round trips** (both drivers): the value arrives, read-back matches, audit has `request` then `done`;
   float32 word order; FC22 refused by default; Logix `.n` and strings refused; timeout after send gives
   `unknown`, and no retry (the proxy sees exactly one frame).
5. **State machine:** every transition and every expiry with an injected clock; failover and kill switch cancel
   pending; two-person with two tokens end to end over HTTP.
6. **Audit:** chain verify, tamper detection, rotation keeps files, retention deletes only older, fail-closed.
7. **Conformance vectors** `tests/conformance/write/` (JSON data): validation and inverse scaling, run by the
   Rust runner (no Python generator).
8. **Kill-switch acceptance:** `writes off` while a request is pending and while one is being sent: the pending
   one is cancelled, the sending one finishes and is audited, the next is refused; restart keeps it off.

## 9. Order of work (each its own small PR; the first three change no behaviour)

1. This note (docs). **Stop for the lead's OK.**
2. Audit chain and no-loss rotation (`AuditLog`), `opentag audit verify`, tests. No write code.
3. Config models and conformance cases for `writes` / `write` (inert), load warnings, `opentag-testkit` with
   the counting proxy and the two simulators.
4. `writes` feature skeleton: `Writer` trait, reasons, validation and scaling vectors, limits, interlocks,
   maintenance, kill switch. No driver implements it yet; nothing can send.
5. Modbus TCP `Writer` + layer matrix + round trips.
6. Logix `Writer` + the same.
7. REST routes, confirmation state machine, `opentag writes` CLI, UI gating.
8. Kill-switch acceptance, runbook (RFC §13), the owner's on-site commissioning checklist.

Enabling a write path in any build the owner can run (step 5 onward) needs the lead's OK again; the release
workflow keeps building without `writes` until the owner approves a build that has it.

## 10. Out of scope here

Phase 2 and later (OPC UA server writes, other drivers, DNP3 and IEC 104 select-before-operate, Sparkplug
DCMD, Modbus server), RFC 0005 in full, derived tags, anchoring the audit outside the node, and every item of
RFC §14.
