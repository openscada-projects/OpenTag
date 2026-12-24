# Release notes

Releases are published on [GitHub](https://github.com/openscada-projects/OpenTag/releases) with the Linux and Windows
archives, the desktop installers, the container image and `SHA256SUMS`. Versions follow [SemVer](https://semver.org/):
an incompatible change to the config files, the MQTT payload or the admin API needs a new major version.
Pre-releases (`1.1.0-rc.1`) are marked as such and are not `:latest`.

## Unreleased

- **Check this before you update, everybody who uses the API or the web UI:** people sign in with a
  [user name and a password](configuration/users.md). API tokens are gone. Yours go on working as passwords, so nobody is locked out, but
  scripts that send `Authorization: Bearer` have to be changed: [From API tokens to user accounts](#from-api-tokens-to-user-accounts).
- **Check this before you update, OPC UA client:** a device with a user name and password and `security_policy` None no longer
  connects, because the password would travel unencrypted. Set a security policy, or `allow_insecure_password: true` to go on as before.
- **Desktop app for Windows and Linux, built anew:** it starts and stops the engine of the computer with itself, starts it again
  after a crash, and gives its memory back while it is in the tray. The project, the outbox and the port of 1.0.1 stay.
- **First-login setup page:** a fresh node asks for the first account and the MQTT broker in the browser.
- **A node whose API listens on the network starts without an account too,** and reads its PLCs. It answers `/health` and `/metrics` until there is
  one. A token whose variable is not set stops it no more.
- **Output streams, your own rows without a template or SQL:** a [Fields tab](configuration/streams.md#step-by-step-readings-into-a-database-table) names the fields of a message, with type, unit conversion and decimals, a row per reading or one of all tags; the database sink takes a table name and writes the INSERT itself, each row once with a key column; the preview shows the exact row and finds a misspelt field before the stream is saved.
- **Output streams, connections in the web UI:** an admin makes, changes, tries and deletes the brokers, web services, databases and folders that the
  streams send to under [Streams > Connections](web-ui.md#connections), or over the API. Their passwords are kept outside of `node.yaml`
  and are never shown. A file connection made there writes only below the folders of `streams.file_dirs` in `node.yaml`
  (`data/exports` when it is not set); those written by hand go on as they are.
- **Trends:** the new tab [Trends](web-ui.md#trends) draws up to eight tags from the last minutes to 30 days, from a SQLite database of
  the data logger, and goes on with the live values. It marks what is not known and saves the values as CSV.
- **Web UI fixes:** the Project tab, the wizard, alarm saving, a second save right after the first one that was refused as somebody else's change, and several display bugs.
- **Documentation:** a [Features](features.md) page, a [Build from source](build.md) page, and the docs no longer talk about a "project v2": there is one project format, `project.json` plus `node.yaml`.

### From API tokens to user accounts

**What the update does.** At its first start the new version makes an account of every API token it finds: the name and the role stay, and the
password is the token. The token of `OPENTAG_API_TOKEN` (`api.token_env`) becomes the account **`admin`**. The engine's log says which
account came from which token. A token that `node.yaml` names (`api.tokens`, `api.token_env`) and whose variable is not set at that start
gets its account at the first start at which it is; until then the log and `opentag-engine check` name it. When `node.yaml` names none and
you only have the variable `OPENTAG_API_TOKEN`, start the new version with it the first time: later the engine does not look at it any more.

**What you do then,** in most installations: nothing, but sign in with the user name `admin` and the old token as the password. Choose a
password of your own when it suits you.

| Your installation | What to do |
|---|---|
| Linux package or a service set up as described, Windows service, first login made in the web UI | nothing |
| Container or service whose configuration folder is read-only for the engine | nothing at once: the accounts are made of the tokens at each start, so keep the tokens. To change accounts, set [`api.users_file`](configuration/users.md#containers) to a file the engine can write, such as `/opentag/data/users.json` in the container or `/var/lib/opentag/users.json` on Linux |
| No token at all | the web UI on the computer of the engine offers to make the [first account](configuration/users.md#the-first-account) |
| Only viewers and operators among the tokens | make an admin: `opentag-engine user add <name> --role admin` ([on which folder](configuration/users.md#managing-accounts)) |
| Redundant pair | update as always. Each node makes its accounts of its own tokens. While one node is still the older version, a script needs the token there and the account here |
| Desktop app | nothing. An engine in its list keeps the token you saved, as the password of `admin`; if it was a token with another name, type that name there |

**Scripts** send the name and the password where they sent the token:

| Before | Now |
|---|---|
| `curl -H "Authorization: Bearer $OPENTAG_API_TOKEN" ...` | `curl -u "admin:$OPENTAG_API_TOKEN" ...` |
| `curl -H "Authorization: Bearer $OPENTAG_TOKEN_GRAFANA" ...`, a token with the name `grafana` in `api.tokens` | `curl -u "grafana:$OPENTAG_TOKEN_GRAFANA" ...` |
| WebSocket `/api/v1/ws` with the subprotocol `opentag.bearer.<token>` | `POST /api/v1/login`, then the subprotocol `opentag.session.<session>`; or HTTP Basic, where the program can set headers |

The new version answers a `Bearer` with 401 and `"reason": "tokens_are_gone"`. A change of a password ends a script that uses the old one, so
give each script [an account of its own](configuration/users.md#scripts).

**Names.** A character that a user name cannot have becomes `-`, and a name that is reserved gets `user-` in front. A token called `admin`
that is no admin becomes `admin-2` when `OPENTAG_ADMIN_PASSWORD` makes the account `admin` at the same start. The log names the old and the
new one.

**When you are sure of the update,** take the tokens away: they are the passwords of accounts in the clear. `opentag-engine check` and the
engine's log say what is left. That is `api.token_env` and `api.tokens` in `node.yaml`, and the variables where the engine gets them from,
`/etc/opentag/opentag.env` or `C:\ProgramData\opentag\opentag.env`. A token that the web UI stored at the first login is in the
engine's own `opentag.ui.env` beside `node.yaml` instead: give its account `admin` a new password, and the engine takes the line out. An
engine that keeps its accounts in memory still needs the tokens, and says so.

### Going back to an older version

The older version knows the tokens only. Before you start it:

1. **See that a token is there:** `OPENTAG_API_TOKEN` in the environment of the service, or what `api.tokens` names. Without one, and with
   `api.bind` on the network, the older version does not start. Set a token, or `api.bind: 127.0.0.1`.
2. **Take `api.users_file`, `api.manage_users` and `streams.file_dirs` out of `node.yaml`,** as far as they are in it. The older version does not
   know them and does not start with them.

The old tokens are valid again there, also those whose account was deleted or got another password. `users.json` stays where it is, and when you
update again its accounts are in force as you left them. If you would rather have them made of the tokens anew, delete `users.json` before
the new version starts.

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
