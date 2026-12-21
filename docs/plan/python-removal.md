# Deleting Python: what the Rust engine still lacks, and what depends on Python

Status: **decided** (owner, relayed by the lead, 2026-11-30): stop porting the Python tests; delete the Python engine and
driver code (`src/opentag`, `pyproject.toml`, the tests that only test it); write in Rust whatever is still missing. The
Python driver host (#49) is dropped. The `v0.1.0` tag still waits for field validation. This replaces the earlier
"port every test first" plan (the testkit PRs #318 and #319 were closed unmerged).

Read from `main` on 2026-11-30. Items marked *check* were not verified one by one.

Rules: one PR per step, Rust CI green on each, no test skipped to get green, `tests/conformance/` data and
`tests/fixtures/` kept, no new Python. The docs toolchain (`docs/requirements.txt`, mkdocs) stays: it is build-time
only and is not the engine.

## 1. What the Rust engine lacks compared with `src/opentag`

User-visible first. "Gap" means the Python engine has it and `opentag-engine` does not.

### Commands

| Python | Rust today | Gap |
|---|---|---|
| `opentag import-kep project.json [--format v1\|v2]` | `opentag-engine import-kep` (v1 layout; D-177) | KEPServerEX project import: JSON export to `devices.json`, `devices_map.yaml` stubs, `overrides.yaml`, `reports/import_summary.json`, `reports/same_address.csv` (`config/kep_import.py`, 1085 lines) |
| `opentag tags export` / `tags import` (CSV) | `opentag-engine tags export`/`import` (D-178) | KEPServerEX tag-list CSV import and export (`config/kep_csv.py`, 281 lines) |
| `opentag browse <device> --out tags.json` | none | read the tag list from a PLC (Logix; `core/browse.py`) |
| `opentag config migrate [--dry-run]` | none | v1 to project v2 (`config/migrate.py`) |
| `check`, `read`, `identity`, `info`, `run` | present (plus `drivers`, `healthcheck`, `service`) | none; `read` and `check` output parity was tested against Python, those goldens are not committed (section 3) |

### Configuration

| Gap | Detail |
|---|---|
| Project v2 | `project.json` + `node.yaml` load (ADR-0013, `config/loader.py`); the Rust loader reads v1 only (#186) |
| `serial_ports` COM-port mapping | `overrides.yaml` `serial_ports` is parsed but not applied by the Rust loader: serial devices need `transport` set per device |
| Config diff / yaml editing | `config/diff.py`, `config/yamledit.py` (comment-preserving edits of `devices_map.yaml` and `overrides.yaml`): the Rust writer covers channels and devices only |

### Admin API (`/api/v1`)

| Gap | Detail |
|---|---|
| Tag writes | `POST/PUT/PATCH/DELETE /devices/{id}/tags[/{tag}]`: answer 501 in Rust (core's #311) |
| Map and override writes | `PUT /map/defaults`, `/map/devices/{id}`, `/overrides/channels/{c}`, `/overrides/devices/{id}`: 501 in Rust |
| Project import | `POST /project/import`, `GET /project/import/{id}`, `POST .../apply`, `DELETE`: 501 in Rust; the Python wizard stages an import and shows a dry-run diff (`api/imports.py`) |
| Driver catalogue | `GET /api/v1/drivers`, `/drivers/{name}`: params JSON Schema, dtypes and address examples (`drivers/catalogue.py`, `_schema.py`); Rust has only `opentag-engine drivers` (a list) |
| JSON schemas | `GET /api/v1/project/schema` |
| Live WebSocket | `/api/v1/ws` (protocol `opentag.v1`, subscriptions with token in the subprotocol; `api/live.py`, 400+ lines). The UI's Quick Client uses it when present *check the Rust fallback*; no Rust server side |
| OpenAPI | Python serves `/openapi.json` and `/docs` (FastAPI) and `api/openapi.json` is generated from it; Rust serves neither |
| Renames | channel/device rename (the id moves with its map and override entries): 409 in Rust |

### Drivers and north interfaces

| Gap | Detail |
|---|---|
| OPC UA client subscriptions | Python subscribes to its nodes and uses the server's SourceTimestamp; the Rust client subscribes with `update_mode: subscribe` (D-461), polled reads stay the default |
| OPC UA server | Python server (`north/opcua_server.py`, `opcua_security.py`, `opcua_services.py`): the Rust server exists (`engine/north/opcua`); security policies, users, X.509 users, limits and `Bad_NotWritable` behaviour: *check parity against `tests/integration/test_opcua_server_hardening.py` before deleting it* |
| Sparkplug B, IoT Gateway JSON, system tags | present in Rust; conformance vectors exist for system tags, payload and sparkplug (section 3) |
| Python driver host | dropped (#49): `plugin: python` devices stop working; `opentag-plugin`'s Python host tests go with it |
| Redundancy | not in either engine |

Nothing else under `src/opentag` is user-visible and missing: the pollers, MQTT and outbox, the eight drivers (Modbus TCP and
RTU, AB Logix, PCCC and DF1, S7, MELSEC, FINS, simulator, OPC UA client), system tags, audit, events, health and metrics
exist in Rust.

## 2. What depends on the Python package

### Workflows

| Workflow | Python use | Plan |
|---|---|---|
| `rust-engine.yml` `conformance` | `pytest` on golden payloads, `test_rust_engine_*`, Sparkplug; `tests/conformance/config/compare.py` | drop; keep committed vectors read by Rust tests |
| `rust-engine.yml` `acceptance-rust` | `pytest -m acceptance` against the Rust binary; Python driver host tests | drop; keep Rust tests |
| `rust-engine.yml` `windows` | `pip install -e .[dev,all]` for the test broker; `deploy/windows/engine_service_smoke.py` | replace by a Rust or PowerShell smoke; no pip |
| `rust-engine.yml` path filters | `src/**`, `tests/**`, `pyproject.toml` | remove those paths |
| `ci.yml` | `tests (Python 3.12/3.13)`, `wheel and container image`, `Windows (Python 3.12)` (incl. WinSW smoke), `acceptance (PR)`, `acceptance (nightly)`, `changes` (path filter on `src/opentag`) | delete the file or reduce it to nothing the Python package needs |
| `bench.yml` | `pytest bench/test_bench.py`, `bench/run.py --engine python\|rust` | Rust-only bench (the Rust OPC UA bench exists: `north/opcua/tests/bench.rs`) or drop |
| `scada-l1.yml` | asyncua, open62541 and Milo clients driven by `tests/scada` (pytest) | keep the matrix only if it can run with a pinned test requirements file and no package; otherwise port the asyncua client to the Rust OPC UA client crate. Decision needed (section 4) |
| `licenses.yml` `python` | `scripts/check_licenses.py`, `licenses/python-allow.toml` | delete with `pyproject.toml`; the Rust and desktop `cargo-deny` jobs stay |
| `docs.yml` | `docs/requirements.txt` only | stays |
| `release.yml`, `desktop.yml` | Rust only (the `Dockerfile` is Rust-only) | none |

### Files

| Path | What | Plan |
|---|---|---|
| `src/opentag/` | 68 files, the Python engine, API, drivers, north, plugin host | delete |
| `pyproject.toml`, `.dockerignore` lines, `licenses/python-allow.toml` | | delete (keep `deny.toml`) |
| `tests/` (161 files) | helpers 8.4k lines, unit, integration, scada, ui | delete what only tests Python; keep `tests/conformance/` data (and the vectors' readers in Rust), `tests/fixtures/`, `tests/scada/` and `tests/ui/browser_smoke.js` if their jobs stay |
| `scripts/gen_conformance*.py` | generate the vectors from the Python engine | delete; vectors become frozen files |
| `scripts/gen_openapi.py`, `api/openapi.json` | OpenAPI from FastAPI | freeze `api/openapi.json`; add a small Rust drift test that checks it against the Rust route table |
| `schema/*.json`, `scripts` that write them | JSON schemas from the pydantic models | freeze; Rust drift test that validates the committed examples and the loader against them |
| `scripts/check_licenses.py` | Python licence gate | delete |
| `scripts/mkdocs_hooks.py` | docs build | stays |
| `bench/*.py` | Python bench | see `bench.yml` |
| `deploy/windows/*.py`, `opentag-service.xml` | WinSW and native-service smoke scripts | replace the engine one; delete the WinSW (Python) one |
| `demo/run_demo.sh`, `quickstart/` | use the Rust binary (*check*) | keep |
| `proto/` and `src/opentag/plugin/v1/*` | plugin stubs, drift test `test_plugin_proto.py` | the Python stubs and the test go; keep `proto/` for `opentag-plugin` only if the Rust plugin crate stays, otherwise drop with it (*decision*) |
| `README.md`, `CONTRIBUTING.md`, `docs/` | Python mentions | CONTRIBUTING and the dev docs need a Rust-only pass |

## 3. Vector directories and Rust readers

`tests/conformance/` data stays. The Rust crate `opentag-conformance` and the north crates read `ab_df1`, `ab_logix`, `ab_pccc`,
`config`, `melsec_mc`, `payload`, `reasons`, `s7`, `scaling`, `system_tags` and `timezones`. A search of the Rust sources finds no
runner for `modbus`, and only data-type or address code (no vector test) for `omron_fins`, `quality`, `simulator` and `sparkplug`:
each needs a Rust test that reads its vectors before its Python runner is deleted (or the vectors are dropped on purpose). The
golden publisher payloads and the `read`/`check` text goldens become committed files with a Rust comparison.

## 4. Decisions still open

1. **SCADA L1 matrix** (`scada-l1.yml`): keep as a Python-only test job with a pinned `requirements-test.txt` (no package), or
   port the asyncua client to Rust, or drop asyncua and keep Milo and open62541.
2. **`opentag-plugin` crate and `proto/`:** with the Python driver host dropped, remove them too, or keep the plugin protocol for
   future out-of-process drivers?
3. **Which gaps in section 1 block v0.1.0** and which wait (the lead gives the list to core).

## 5. Steps (each its own PR, Rust CI green)

1. **This document** (inventory): done by this PR.
2. **CI first, so main never goes red:** make `rust-engine.yml`, `ci.yml`, `bench.yml`, `scada-l1.yml`, `licenses.yml` (and
   `docs.yml` if needed) independent of the Python package; drop the pytest acceptance jobs that only test deleted code; replace
   the OpenAPI and schema generators by committed frozen files plus a small Rust drift test; keep Python only for mkdocs. Rust
   tests that check what the pytest suites checked and has no Rust equivalent yet are added or the check is dropped on purpose,
   with a line in the decision log.
3. **Delete:** `src/opentag`, `pyproject.toml`, the tests, helpers and scripts that only serve them, the Python wheel/image jobs
   (the `Dockerfile` stays Rust-only), the Python mentions in docs.

Not part of any step: new Python files.
