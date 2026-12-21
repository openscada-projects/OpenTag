# Configuration JSON Schema

Committed, **frozen** schemas of the configuration files (ADR-0003). They were generated from the Python models; since
D-157 they are edited by hand together with the Rust models in `engine/crates/opentag-core/src/config/models.rs`.
`engine/crates/opentag-core/tests/schema_drift.rs` loads every valid conformance fixture with the Rust models, writes it
out again and fails when the result has a key the schema does not list, or lacks a required one.

| File | Model | Document |
|---|---|---|
| `project.schema.json` | `ProjectV2` | `config/project.json` (the project) |
| `node.schema.json` | `NodeConfig` | `config/node.yaml` (this node) |
| `devices.schema.json` | `DevicesFile` | the `channels` and `excluded` of a project, the shape the config writer validates |
| `poller.schema.json` | `PollerConfig` | the node settings (the same model as `node.schema.json`, kept for the conformance fixtures) |

JSON Schema 2020-12; each file has `$id` and a top-level `version` (the schema contract version, bumped on a
non-additive config change together with a migration). Output is deterministic (sorted keys). Unknown keys are
rejected (`additionalProperties: false`), matching `extra="forbid"`. Driver `params` (and `publish`/`source`
dict overrides) are free-form objects here; per-driver schemas are future work (see `docs/driver_params.md`).

## Rules JSON Schema cannot express

Both engines must enforce these; each has an invalid fixture marked `"semantic": true`.

- **Device ids are unique across all channels** (`DevicesFile`) — `invalid/devices_duplicate_device_id_across_channels.json`.
- **Tag names are unique within a device** (`Device`) — `invalid/devices_duplicate_tag_names.json`.
- **Tag group objects** (`Device.groups`): paths are unique within a device, have no empty level, do not start
  with `_System` or `_Statistics`, and are neither the name of a tag of the device nor below one —
  `invalid/project_group_duplicate_path.json`, `project_group_empty_segment.json`, `project_group_reserved_system.json`,
  `project_group_is_also_a_tag.json`, `project_group_below_a_tag.json`.
- **Effective scan rate**: `effective_rate_ms(tag) = max(tag.scan_ms or device.scan_ms, device.min_scan_ms)`; tags
  with `enabled: false` are not polled. Exercised by `devices_scaled_tags.json` and `devices_publish_modes.json`.
- **`mqtt.topic_prefix`** is non-blank, has no `+`, `#` or NUL, does not start with `$`, and has no empty level —
  `invalid/poller_topic_prefix_*.json`.
- **Secrets are environment variables only**: config files carry the *name* of the variable
  (`mqtt.password_env`, `api.token_env`), never the secret.

## Conformance fixtures

`tests/conformance/config/valid/*.json` and `invalid/*.json`. Each file is
`{"document": "devices|poller|node|project", "data": {...}}`; invalid files add `expected_error` (a
substring of the error message from the Python engine; other engines match on the failing field) and
`semantic` (true = the JSON Schema accepts it, only the semantic rules above reject it). All data is synthetic
(RFC 5737 addresses, `192.0.2.x`).

## Script API

| File | What | Served at |
|---|---|---|
| `opentag-script.d.ts` | the TypeScript definition of the stream and derived-tag script API (RFC 0006 section 9.3, D-211): the source of truth for the IDE's IntelliSense and for the script host's allow-list | `GET /api/v1/scripts/api.d.ts` (with the script host, P3) |

`engine/crates/opentag-core/tests/script_api_dts.rs` keeps the file honest: it declares the entry point, lists the
trigger kinds of RFC 0006 section 4, and has no member that could change a tag.
