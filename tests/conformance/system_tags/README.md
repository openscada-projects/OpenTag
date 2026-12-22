# System-tag conformance vectors

Vectors for the system and diagnostic tags of [`docs/spec/system-tags.md`](../../../docs/spec/system-tags.md)
(ADR-0014): a state of the engine and the tags it must give. Format 1, area `system_tags`; the format and the tagged
values are in [`../README.md`](../README.md#file-format). Read by
`engine/crates/opentag-conformance/tests/system_tags.rs`, which hands the state to `evaluate` in
`engine/crates/opentag-core/src/system_tags.rs`. The running engine uses the functions `evaluate` is made of, one level
at a time.

| File | What |
|---|---|
| `node.json` | the node: identity, clock, redundancy (spec §5.1, §5.2, §5.5) |
| `counts.json` | counts and links of the node (spec §5.3) |
| `north.json` | the agents and servers of the north side (spec §6) |
| `north_outbox.json` | an outbox that is paused, low on disk or running from memory (SAF-04, SAF-06, SAF-16, D-407) |
| `channel.json` | the settings of a channel and its statistics (spec §7, §8.3) |
| `device.json` | the state of a device and its settings (spec §8, §9) |
| `device_sequences.json` | the state of a device over time (spec §9) |
| [`../system_tags_catalogue.json`](../system_tags_catalogue.json) | every system tag as data ([below](#the-catalogue)) |

`expected` holds only the tags the vector is about. A tag is `{"dtype", "value"}`: the dtype is `bool`, `uint32`,
`uint64`, `float64`, `string`, `datetime` or `string_array`, the value is a tagged value. A `datetime` is an ISO 8601
text in UTC with milliseconds and `Z`, or `none`.

## `snapshot` vectors

```json
"input":    {"kind": "snapshot", "state": {...}, "paths": ["_System._ProductName"], "absent": ["_System._North"]},
"expected": {"tags": {"_System._ProductName": {"dtype": "string", "value": {"t": "str", "v": "opentag"}}}, "absent": ["_System._North"]}
```

`paths` are the tags to compare. `absent` are paths that must not exist, nor anything below them; `expected` lists those
that really do not. `state` is the engine at one instant:

```json
{
  "now": "2026-11-18T10:00:00.000Z",
  "node": {"product_version": "0.1.0", "engine": "rust", "instance": "opentag-1",
           "project_name": "plant-a", "project_title": "", "project_revision": "…",
           "start_time": "…Z", "timezone": "Asia/Kolkata",
           "sessions": [{"server": "opcua_server", "kind": "opcua_server", "name": "SCADA B"}],
           "redundancy": null},
  "north": [{"name": "mqtt", "kind": "mqtt", "enabled": true, "connected": true, "published": 10,
             "last_error": null,
             "outbox": {"messages": 0, "bytes": 0, "oldest": null, "max_bytes": 2147483648,
                        "full": false, "disk_free_bytes": null, "disk_low": false,
                        "available": true, "dropped": 0, "forward_mode": null}},
            {"name": "opcua_server", "kind": "opcua_server", "enabled": true, "running": true,
             "clients": 1, "last_error": null}],
  "channels": [{"name": "Plant A", "enabled": true, "description": null,
                "in_flight": 0, "max_in_flight": 1,
                "devices": [{"name": "PLC1", "enabled": true, "driver": "modbus_tcp",
                             "host": "192.0.2.10", "port": 502, "params": {},
                             "scan_ms": 1000, "timeout_ms": 3000, "retries": 2,
                             "demote_after": 3, "demote_for_ms": 30000, "description": null,
                             "tags_enabled": 10, "tags_scanned": 10, "counts_bytes": false,
                             "status": {"state": "ok", "consecutive_failures": 0,
                                        "error_since": null, "last_good": "…Z", "errors": 0,
                                        "last_error": null, "cycle_ms": 12.5,
                                        "connected": true, "last_connect_failed": false},
                             "counters": {"ok": 0, "timeout": 0, "conn_error": 0,
                                          "bad_config": 0, "error": 0, "failed_reads": 0,
                                          "overruns": 0, "rx_bytes": 0, "tx_bytes": 0}}]}]
}
```

- The settings of a device are the *effective* values. One that is left out takes the built-in default (`scan_ms` 1000,
  `timeout_ms` 3000, `retries` 2, `demote_after` 3, `demote_for_ms` 30000); a serial parameter that is left out takes
  the default of the driver (`baudrate` 19200, `bytesize` 8, `parity` `N`, `stopbits` 1; `transport` `tcp` for
  `modbus_rtu`, `unmapped` for `ab_df1`).
- `status` is the health of the device plus the two fields of spec §9. It is ignored, and may be `null`, for a disabled
  device or a device on a disabled channel.
- `counters` are the counters behind `/metrics` since the process started; a missing key is 0.
- Only a durable agent has an `outbox`.

The full list of fields is `State` in `engine/crates/opentag-core/src/system_tags.rs`. A field added there has a
default, so that the vectors stay valid.

## `device_sequence` vectors

```json
"input":    {"kind": "device_sequence",
             "device": {"name": "PLC1", "driver": "modbus_tcp", "host": "192.0.2.10", "port": 502,
                        "demote_after": 3, "demote_for_ms": 10000},
             "start": "2026-11-18T10:00:00.000Z",
             "steps": [{"at": "2026-11-18T10:00:01.150Z", "event": "cycle_failed", "error": "...", "cycle_ms": 9001.2,
                        "observe": ["_Error"]}]},
"expected": {"steps": {"0": {"_Error": {"dtype": "bool", "value": {"t": "bool", "v": true}}}}}
```

The events happen in order, each at its time `at` (the monotonic time is the seconds since `start`):

| Event | Effect |
|---|---|
| `connect_ok` | `connected` true, `last_connect_failed` false |
| `connect_failed` | `connected` false, `last_connect_failed` true |
| `cycle_good` | `DeviceHealth::record_good`; `error_since` is cleared; `last_error` is the `error` of the step (none when it is left out: a cycle that was good in full clears it) |
| `cycle_failed` | `DeviceHealth::record_failure`; `error_since` is `at` when no run of failures is open; `last_error` is `error`; a demotion, the first or a later one, drops the connection |
| `cycle_neutral` | the health does not change; `last_error` is `error` when it is given |
| `tick` | time passes |

`cycle_ms` becomes `_CycleMs`. `observe` names tags of the `_System` folder of the device, without a path; they are read
at the time `at`, after the event. The key in `expected.steps` is the index of the step, from 0.

## The catalogue

`system_tags_catalogue.json` has one entry for each tag: `level` (the folder, see `levels` in the file), `name`,
`dtype`, `update` (`config`, `event` or `tick`), `present` (when the tag exists, see `presence`) and `kep` (whether
KEPServerEX has the same name with the same meaning). The folder `_System._Streams` of the output streams (RFC 0006
§11.1) is not in it.

The tests compare it with the engine: the names that are evaluated on a tick, the order of the device tags, and the name and
dtype of every tag the snapshots give. No test compares it with the text of the spec, so change the two together.

## Adding a vector

Write the expected values by hand from the spec, not from what the engine answers, then run
`cargo test -p opentag-conformance --test system_tags` in `engine/`. When the spec leaves the answer open, fix the spec
first.
