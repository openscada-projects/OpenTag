# Release notes

Releases are published on [GitHub](https://github.com/openscada-projects/OpenTag/releases) with the Linux and Windows
archives, the desktop installers, the container image and `SHA256SUMS`. Versions follow [SemVer](https://semver.org/):
an incompatible change to the config files, the MQTT payload or the admin API needs a new major version.
Pre-releases (`1.1.0-rc.1`) are marked as such and are not `:latest`.

## Unreleased

- **Check this before you update, OPC UA client:** a device with a user name and password and `security_policy` None no longer
  connects, because the password would travel unencrypted. Set a security policy, or `allow_insecure_password: true` to go on as before.
- **Desktop app for Windows and Linux, built anew:** it starts and stops the engine of the computer with itself, starts it again
  after a crash, and gives its memory back while it is in the tray. The project, the outbox and the port of 1.0.1 stay.
- **First-login setup page:** a fresh node asks for the admin token and the MQTT broker in the browser; they are kept in `opentag.ui.env` next to `node.yaml`.
- **Output streams, your own rows without a template or SQL:** a [Fields tab](configuration/streams.md#step-by-step-readings-into-a-database-table) names the fields of a message, with type, unit conversion and decimals, a row per reading or one of all tags; the database sink takes a table name and writes the INSERT itself, each row once with a key column; the preview shows the exact row and finds a misspelt field before the stream is saved.
- **Web UI fixes:** the Project tab, the wizard, alarm saving, a second save right after the first one that was refused as somebody else's change, and several display bugs.
- **Documentation:** a [Features](features.md) page, a [Build from source](build.md) page, and the docs no longer talk about a "project v2": there is one project format, `project.json` plus `node.yaml`.

## 1.0.1

The first release with downloadable files. `v1.0.0` was tagged while the engine and the desktop app still said 0.1.0,
so its release run stopped at the version check and nothing was attached. The engine, the payload's `FirmVersion` and
the desktop installers now all say 1.0.1.

**New since the `v1.0.0` tag**

- Subscriptions (push) for five drivers: OPC UA client subscriptions, BACnet COV, DNP3 events between scans, ADS device
  notifications and SNMP v1/v2c traps and informs. No driver can write a value through these.
- Data types `bcd16`, `bcd32`, `date`, `int8`, `uint8` and one- and two-dimensional arrays, also in the KEPServerEX importer.
- Tag groups with an `enabled` switch and their own scan rate. Renaming a tag takes its references along; deleting a tag,
  device or channel that something still names is now refused.
- `opentag-engine field-check`: a read-only first check of a driver against a real device, with Markdown and JSON reports.

## 0.1.0

The first release of the Rust engine.

**Included**

- Drivers: Modbus TCP and RTU, Allen-Bradley Logix, PCCC and DF1, Siemens S7, Mitsubishi MC, Omron FINS, OPC UA client
  (polled reads) and a simulator.
- MQTT publishing (QoS 1) through a local outbox, with retained status topics and a last-will message; Sparkplug B and the
  IoT Gateway JSON format as options.
- OPC UA server for SCADA clients (off by default, read-only).
- Admin API, health endpoints and Prometheus metrics; web UI with a Configuration window, Quick Client, diagnostics and
  event log; add, edit and delete channels and devices with an audit log.
- `check`, `read`, `identity`, `info` and `drivers` commands; reload with SIGHUP or `POST /api/v1/reload`.
- Linux and Windows builds (the Windows build can run as a service), a container image and a desktop app.

**Known limits**

- Some drivers (S7, MELSEC, FINS, OPC UA) have not yet been checked against real equipment.
- PLC writes (Modbus TCP and Logix only, REST and the web UI) are compiled in and **off by default**: a node must set `writes.enabled`,
  a device must set `writes.enabled` with its identity (a pin, or `"none"` where the protocol has none), and each writable tag needs its own `write` grant in `project.json`
  ([PLC writes](configuration/writes.md)). Everything is audited, writes can be stopped with a kill switch, and a second person can
  be required. They have only been tested against simulators: nothing is validated on a real PLC until you run the live check
  ([docs/plan/writes-live-check.md](plan/writes-live-check.md)). There is no fence between two nodes: enable writes on **one** node per plant.
- Tags, the device map and overrides are edited in the config files, not in the web UI.
- KEPServerEX project import is not available.
- The `serial_ports` COM-port mapping is not applied; set serial `transport` on each device.
- The OPC UA client has no subscriptions, and secure policies are untested against real PLCs.
