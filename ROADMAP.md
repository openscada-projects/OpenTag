# Roadmap: replacing KEPServerEX

The goal: everything a typical KEPServerEX installation does for data collection, in an
open-source server you can read, test and run anywhere.

**Read from `main` on 2026-12-30** (after PR #473). Released: `v3.2.0` (2026-12-30); what each version brought is in the
[release notes](docs/releases.md).

This page says what is left and what is built, one line each. How a thing works is in the [documentation](docs/index.md), why it
was made that way in [docs/decisions.md](docs/decisions.md), and what is untested in [known gaps](docs/known-gaps.md).

An item is done when its **acceptance criterion** is met by tests in CI, against simulators and independent implementations and
never a real plant. A **field check** on real equipment is a step of its own: it is run with `opentag-engine field-check`
([how](docs/commissioning/field-check.md)) and recorded in [field validation](docs/drivers/field-validation.md).

Status: ✅ done · 🚧 in progress · 📋 next · 💡 later

## What is left

### Waiting on the owner

None of this can be done in CI.

| Item | Done when |
|---|---|
| **Field checks** | A reviewed report for each driver is in [field validation](docs/drivers/field-validation.md). All 15 read "not yet validated"; the Phoenix Contact PLC is first |
| **PLC writes on a real PLC** | [The live check](docs/plan/writes-live-check.md) is passed; the approval of phase 3 is recorded on the board (D-590 has it from the chat only) |
| **SCADA products** | The [L2 checklist](docs/scada/l2-checklist.md) is run against each product. Every [recipe](docs/scada/index.md) says "not verified" until then |
| **Another KEPServerEX export** | One with readable Advanced Tags, Custom Alarms or IoT Gateway agents, put through `scripts/sanitize_kep_export.py`. The only real one has them as `*_HASHED_LEGACY_BLOB` ([what a converter needs](docs/import/index.md#advanced-tags-and-custom-alarms-in-a-real-export)) |
| **OPC DA bridge** | The questions of [RFC 0004](docs/rfc/0004-opc-da-bridge.md) §9 are answered: licence of the proxy/stub files, source of the values, first client, a Windows test machine |
| **Release decisions** | Code signing for Windows and Linux; a package repository for deb and rpm |
| **Checks by hand** | The MSI on a clean Windows 11 VM and on a domain machine; redundancy on two real hosts |

### Engineering

| Item | Status | Acceptance criterion |
|---|---|---|
| Client certificates for MQTT, Kafka and databases | 📋 | A connection of each kind shows a certificate to a server that demands one, tested against such a server; `ca_file` for the MQTT connections of streams |
| MQTT keeps up when the CPU is short | 📋 | In the [load test](docs/stress-test.md#api-and-ui-under-load-does-data-collection-hold-2026-12-19) with too little CPU the outbox does not grow while the polling holds; before and after are measured |
| PLC writes for more drivers | 📋 | One driver per change (D-590): its simulator takes writes, and no frame leaves while one of the switches is off |
| An Oracle sink | 📋 | A stream writes to an Oracle database, exactly once with a key; the client's licence passes [ADR-0007](docs/adr/0007-oss-licence-policy.md) |
| arm64 deb and rpm packages | 📋 | Built, installed and started in CI like those for amd64 |
| Changes of a whole channel on large projects | 📋 | A change of a channel checks that channel and not the whole project |
| Data logger: time-of-day triggers, nested conditions | 📋 | A group logs at a local time of day, also over a change to summer time |
| Output streams: inbound sources | 💡 | [RFC 0006](docs/rfc/0006-output-streams.md) |
| NATS credentials files and NKeys | 💡 | Waits for an `async-nats` with a fixed `curve25519-dalek` (D-801) |
| `async-opcua` 0.20; OPC UA `ServerUriArray` | 💡 | Our copy of its crypto crate is gone (D-802); a client finds the other node of a pair by itself |
| Writes: the fence between two redundant nodes; DNP3, IEC 104, Sparkplug and Modbus as ways in (phase 4) | 💡 | [RFC 0002](docs/rfc/0002-write-safety.md) §10 and §15; phase 4 needs the owner's approval |
| OPC DA client driver (Windows) | 💡 | Reads classic OPC DA servers through COM. Builds on the COM layer of the bridge; no GPL code |

**Housekeeping.** Two issues are open: the board (#1, mirror in [docs/BOARD.md](docs/BOARD.md)) and #169, which waits for material from a
KEPServerEX. [plan/checklist.md](plan/checklist.md), the KEPServerEX manual as a checklist, is not up to date with the work since November.

## What is built

### Drivers

Every driver is native Rust, reads only unless "Writes" says otherwise, and passes a simulator suite and conformance vectors. **None has been
checked in the field.** Parameters, addresses and limits are on the [driver pages](docs/drivers/index.md).

| Driver | Writes | Checked against, besides our own simulator | Still open |
|---|:-:|---|---|
| Modbus TCP | ✅ | | |
| Modbus RTU, serial or over TCP | ✅ | | A real RS-485 line |
| Allen-Bradley Logix, Micro800 | ✅ | pycomm3 | |
| Allen-Bradley PCCC (SLC, MicroLogix, PLC-5) | | libplctag's `ab_server` | `file_check` cannot be built on libplctag (D-599) |
| Allen-Bradley DF1 | | | A real SLC or MicroLogix |
| Siemens S7 | ✅ | | |
| Mitsubishi MELSEC MC | ✅ | | |
| Omron FINS, TCP and UDP | | | |
| DNP3 over TCP, UDP and serial, polls and events | | opendnp3 | |
| BACnet/IP, reads and COV | | a second BACnet stack | |
| SNMP v1, v2c, v3, walk; v1 and v2c traps | | net-snmp | MIB files; v3 notifications; AES-192/256 and SHA-2 against another agent |
| IEC 60870-5-104, redundancy groups and TLS | | lib60870-C | KEPServerEX address syntax |
| Beckhoff ADS, reads and notifications | | pyads, ads-rs | Symbol upload: no independent server exists |
| EtherNet/IP generic (`enip`) | | | An independent peer; several reads in one request |
| OPC UA client, polled or subscribed | | open62541 | |
| Simulator | ✅ | no network at all | |

### For SCADA

| Item | Status | What it does | Still open |
|---|:-:|---|---|
| [OPC UA server](docs/northbound/opcua-server/index.md) | ✅ | KEPServerEX-style NodeIds, security policies, users and limits, 100,000 tags (D-580), read-only Alarms & Conditions, a protocol trace. Tested with Eclipse Milo and open62541. Clients write granted tags only (D-820) | A real SCADA client; acknowledging alarms over OPC UA |
| OPC UA dynamic tags | ✅ | A client reads an address that the project does not list; off by default (D-650 to D-653) | Against a real KEPServerEX or SCADA client |
| [Modbus TCP server (north)](docs/northbound/modbus-server.md) | ✅ | Tags as a register map; writes refused | A commercial client |
| [IEC 60870-5-104 server (north)](docs/northbound/iec104-server.md) | ✅ | Interrogation and spontaneous data, redundancy groups, TLS; commands refused. Tested with lib60870-C | A commercial master |
| [DNP3 outstation (north)](docs/northbound/dnp3-outstation.md) | ✅ | Classes, events, unsolicited responses (off by default); writes and time sync refused. Tested with opendnp3 | A commercial master; secure authentication; serial and UDP |
| OPC DA server bridge (Windows) | 📋 | Design only: [RFC 0004](docs/rfc/0004-opc-da-bridge.md) | The owner's answers, see above |
| [Connection recipes](docs/scada/index.md) | 🚧 | One page per SCADA product, from vendor documentation | Every product |

### Publishing and data

| Item | Status | What it does | Still open |
|---|:-:|---|---|
| MQTT with store-and-forward | ✅ | An outbox on disk; a message is deleted only after the broker has it, in order. A cut may repeat up to `max_inflight` messages | See "MQTT keeps up" above |
| Sparkplug B | ✅ | Edge node with aliases, rebirth and a rate-limited replay of the outbox (D-640 to D-643) | Eclipse Tahu's compatibility checks; rows a broker never read are lost (QoS 0) |
| [Output streams](docs/configuration/streams.md) | ✅ | To MQTT, HTTP, files, PostgreSQL, MySQL/MariaDB, SQL Server, Kafka and NATS; shaped by fields, templates, jq or JavaScript; dead letters, test and preview | Creating the table; Kafka clusters and Redpanda; MySQL 8 |
| [Data logger](docs/configuration/data-logger.md) | ✅ | CSV, SQLite, PostgreSQL and ODBC, with retention, conditions and run windows; no row lost over a database outage; history and trends | ODBC ran against SQLite and PostgreSQL only |
| [Derived tags](docs/spec/derived-tags.md) | ✅ | Expressions, scripts, totalizers and time windows, kept over a restart; bad inputs give bad outputs | |
| Alarms | ✅ | Limit, digital and rate of change, with delay and acknowledgement, over MQTT, OPC UA and the API | |

### The node

| Item | Status | What it does | Still open |
|---|:-:|---|---|
| Polling | ✅ | One request at a time per channel, retries, backoff, demotion, stale marking; delays, other addresses and shared lines; scan on demand or as clients ask | |
| `opentag-engine check` | ✅ | Read plan, bad addresses, cycle time and advice, without opening a socket | |
| [PLC writes](docs/configuration/writes.md) | ✅ | Off by default. REST, web UI and OPC UA, through one pipeline: grants, ranges, interlocks, confirmation, rate limits, kill switch, audit log | See above |
| [Redundancy](docs/configuration/redundancy.md) | ✅ beta | Active and warm standby with a witness; project and alarm state copied, with mutual TLS if wanted | Two real hosts, real PLCs |
| [User accounts](docs/configuration/users.md) | ✅ | Roles of twelve permissions, or access by station; audited. No HTTPS, by decision (D-744) | Active Directory, OAuth; rights per device |
| Web UI, API and settings | ✅ | Everything is configured there; every change is a version that can be brought back (D-760 to D-763); field check, trends, tag picker, renaming and moving | |
| [KEPServerEX import](docs/import/index.md) | ✅ | Channels, devices, tags and log groups; three-way merge that keeps edits; report of what is left out; never credentials or write grants | Advanced Tags, alarms, IoT Gateway agents |
| Health, metrics, events | ✅ | Health endpoints, Prometheus, a catalogue of every event with what to do (D-770) | |

### Packages and documentation

| Item | Status | What it does | Still open |
|---|:-:|---|---|
| Releases | ✅ | Linux and Windows archives, MSI with a Windows service, deb and rpm, desktop apps, image for amd64 and arm64, SBOMs, checksums, all from CI | arm64 deb and rpm; signing |
| Documentation site | ✅ | Built from the repository in CI | |

## Rules that hold for every item

- Drivers stay behind the `Driver` interface, and nothing writes to a PLC except through the pipeline of [RFC 0002](docs/rfc/0002-write-safety.md).
- Tests come first for parsers and planners. Protocol tests run against simulators that the real client library talks to unmodified.
- What differs from what a reader would expect is written down in [docs/decisions.md](docs/decisions.md).
- No real site data in the repository.

The architecture and its decision records are in [docs/architecture/](docs/architecture/06-roadmap-and-migration.md).
