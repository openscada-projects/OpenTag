# Deploying OpenTag

OpenTag is one long-running process: `opentag run`. It needs:

- **a config directory**: a project, `project.json` (channels, devices, tags, streams) and `node.yaml` (what
  differs per node). `opentag-engine init --config <dir>` writes both into an empty directory. The engine
  reads them at start and on reload; the web UI and the config API write `project.json` (atomically, with
  a `.bak` of the file before the change and an audit line), so the directory must be **writable** by the
  service user if you want editing (below). `opentag-engine import-kep` writes them too.
- **a writable working directory** for the store-and-forward outbox. `saf.path` defaults to
  `data/saf.sqlite`, relative to the working directory. Keep it on persistent storage: it
  holds every message the broker has not acknowledged yet.
- **secrets in environment variables**: `node.yaml` only names the variables
  (`mqtt.password_env`, `api.token_env`). The template is
  [`deploy/opentag.env.example`](../deploy/opentag.env.example).
  **MQTT without its password:** if `mqtt.username` is set but the variable `mqtt.password_env` names is empty or unset, the broker would
  refuse every connection, so OpenTag **queues nothing for MQTT** (the outbox stays empty instead of filling up) and logs
  `mqtt_credentials_missing` once at start. Set the variable and restart. A broker with no `mqtt.username` (anonymous) is not affected.
- **network access** to the PLCs, the MQTT broker and, if you use it, the admin API port.

Pick one of the three ways below. Each restarts OpenTag when it fails, sends the JSON logs to
the platform's log system, and stops it cleanly. On a clean stop OpenTag publishes `offline`
on its LWT topic and closes PLC connections.

## Docker

The [`Dockerfile`](../Dockerfile) builds on `python:3.12-slim`, adds `tzdata`, and runs as
the non-root user `opentag` (uid 10001) from `/opentag`. The entrypoint is `opentag`, and
the default command is `run --config /opentag/config`.

```bash
docker build -t opentag .                                   # drivers: modbus, ab, serial lines (+ north side)
docker build --build-arg EXTRAS=modbus,ab,north,serial,s7 -t opentag .   # more drivers
```

Volumes:

| Path in the container | Content | Mount |
|---|---|---|
| `/opentag/config` | config files | read-only bind mount (`:ro`); read-write and owned by uid 10001 if you edit the config in the web UI or the config API |
| `/opentag/data` | `saf.sqlite` outbox | named volume or a directory owned by uid 10001 |

```bash
docker run -d --name opentag --restart unless-stopped \
  -v "$PWD/config:/opentag/config:ro" \
  -v opentag-data:/opentag/data \
  --env-file /etc/opentag/opentag.env \
  -p 127.0.0.1:8080:8080 \
  opentag
```

- **Admin API inside a container:** `api.bind: 127.0.0.1` (the default) is reachable only
  from inside the container. To publish the port, set `api.bind: 0.0.0.0` in `node.yaml`
  **and** set `OPENTAG_API_TOKEN`. OpenTag refuses to bind a non-loopback address without a
  token. Publish the port only on the host's loopback or VPN address, as above.
- **Editing the config in the web UI or the config API** needs a writable config mount owned
  by the container user: `sudo chown -R 10001:10001 config` and `-v "$PWD/config:/opentag/config"`
  (no `:ro`). With `:ro` the UI shows editing as off and config writes answer 503 with the path.
  The audit log of config changes goes to `data/audit.jsonl`, in the data volume.
- **Importing a KEPServerEX project in the web UI** stages the importer's output in
  `<config dir>/.import-staging/` (0700) for up to an hour; the export itself is deleted as soon as it is read and
  credentials are never kept (D-087). If you keep the config directory in git, ignore that folder.
- **Quick Client (live values)** uses the WebSocket `/api/v1/ws` on the same port. A reverse proxy in front must
  pass the WebSocket upgrade (`Upgrade` and `Connection` headers) and keep the `Host` header, or list the public
  origin in `api.cors_origins`: browsers may open the feed only from the API's own origin (D-067).
- **Local serial ports** (`modbus_rtu` and `ab_df1` with `transport: serial`): the engine opens them itself,
  nothing extra to install. Pass the device into the container and give the container user access to it.
  The user is uid 10001, not in the host's `dialout` group, so add the group's id:
  `docker run ... --device /dev/ttyUSB0:/dev/ttyUSB0 --group-add "$(getent group dialout | cut -d: -f3)"`.
  Use a stable name (`/dev/serial/by-id/...`) on the host side, and keep the path in `host` / `serial_ports`
  the same as the container path. Serial-over-TCP gateways (`transport: tcp`, `rfc2217`) need no device.
- **Health check:** the image runs `opentag-engine healthcheck`, which probes
  `http://127.0.0.1:8080/health/live`. If you change `api.port`, set `OPENTAG_HEALTH_URL`.
- **Other commands** run the same way:
  `docker run --rm -v "$PWD/config:/opentag/config:ro" opentag check` (the image's entrypoint is
  `opentag-engine`). The KEPServerEX importer (`import-kep`) is Python-only for now: run it where the
  Python tool is installed and mount the result.
- **Reload** without a restart: `docker kill --signal HUP opentag`.
- **Stop:** `docker stop` sends SIGTERM. OpenTag stops within a few seconds, well inside
  Docker's default 10 s grace period.

## Linux: systemd

[`deploy/opentag.service`](../deploy/opentag.service) expects:

| Path | Content |
|---|---|
| `/opt/opentag/venv` | a virtualenv with OpenTag installed |
| `/etc/opentag/` | config files |
| `/etc/opentag/opentag.env` | secrets (mode 0640, group `opentag`) |
| `/var/lib/opentag/` | working directory; `data/saf.sqlite` lives here (`StateDirectory=`) |

```bash
sudo useradd --system --home-dir /var/lib/opentag --shell /usr/sbin/nologin opentag
sudo python3.12 -m venv /opt/opentag/venv
sudo /opt/opentag/venv/bin/pip install "opentag[modbus,ab,north] @ git+https://github.com/openscada-projects/OpenTag"
# sticky directory: opentag may replace its config files, never root's opentag.env
sudo install -d -m 1775 -o root -g opentag /etc/opentag
sudo install -m 0640 -o opentag -g opentag config/node.yaml config/project.json /etc/opentag/
sudo install -m 0640 -o root -g opentag deploy/opentag.env.example /etc/opentag/opentag.env
sudoedit /etc/opentag/opentag.env
sudo cp deploy/opentag.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now opentag
```

- **Outbox durability** (`saf.sync` in `node.yaml`): `normal` (the default) keeps every message queued before a crash of the engine, but a loss of power or a crash of the operating system can lose the last few messages that were queued (the file itself stays sound). `full` writes each batch to disk before it is acknowledged: nothing queued is lost on a power cut, at the cost of a flush per batch. The data logger and the alarm store always use `full`.
- `WatchdogSec=60`: the engine sends `WATCHDOG=1` every 30 s, but only while its runtime schedules work and the poller
  answers within 10 s. A deadlock or a hung runtime stops the pings and systemd restarts the unit; `Restart=on-failure`
  alone cannot notice a process that is alive but stuck. Remove the line to turn it off.
- A north agent (alarms, data logger, streams, MQTT publisher, Sparkplug, OPC UA server) whose task ends because of a
  panic or an error is started again by the engine, after 5 s, then 10, 20, 40 and at most 60 s while it keeps failing.
  Meanwhile `/health` says `status: degraded` and lists it in `north_failed`; `north_restarts` counts the restarts and the
  log has `north.plugin_failed` and `north.plugin_restarted`. Polling and the API are not affected.
- `Restart=on-failure` with `RestartSec=5` and no start limit. A clean stop
  (`systemctl stop`) is not restarted.
- `systemctl reload opentag` sends SIGHUP, which re-reads the config and restarts only the
  channels that changed (`POST /reload` does the same).
- The unit is hardened (`ProtectSystem=strict`, no capabilities, `PrivateDevices=yes`). The
  serial drivers need the port: the comment at the end of the unit shows what to change.
- **Config editing (web UI, config API):** the unit sets `ReadWritePaths=/etc/opentag`, and the
  commands above make the directory sticky (`1775`, `root:opentag`) with the config files owned
  by `opentag`. OpenTag can then replace its config files atomically and keep `.bak` copies,
  but cannot replace or delete `opentag.env`, which stays root's. The audit log goes to
  `/var/lib/opentag/data/audit.jsonl`. For a read-only configuration, remove `ReadWritePaths=`
  from the unit and keep `/etc/opentag` and its files root-owned (`0755`/`0644`): the UI then
  shows editing as off, and config writes answer 503 with the path.

## Waiting for readiness

`GET /health/live` answers 200 while the process serves requests. `GET /health/ready` answers 200 once
the config is loaded, the north servers are started and every enabled device has finished one poll
cycle (a device that failed its first cycle is `offline` and counts, a demoted one too); until then it
answers 503 with `{"ready": false, "waiting": ["<channel>/<device>", ...]}`. Both are open (no token).
Readiness is sticky: once reached it stays until a restart. `/health` also shows `initial_scan_complete`
and `initial_scan_ms`. The OPC UA server is `Running` from the start, so clients may connect earlier.

A SCADA start script (Linux):

```bash
until curl -fsS http://127.0.0.1:8080/health/ready >/dev/null; do sleep 2; done
```

On Windows (PowerShell), with a limit of two minutes:

```powershell
$deadline = (Get-Date).AddMinutes(2)
while ((Get-Date) -lt $deadline) {
  try { Invoke-WebRequest -UseBasicParsing http://127.0.0.1:8080/health/ready | Out-Null; break }
  catch { Start-Sleep -Seconds 2 }
}
```

A systemd unit that must start after OpenTag has its first values:

```ini
[Service]
ExecStartPre=/usr/bin/curl -fsS --retry 60 --retry-delay 2 --retry-connrefused http://127.0.0.1:8080/health/ready
```

A container health check can use `/health/live` (the image probes `/health`); a readiness probe in an
orchestrator uses `/health/ready`.

`opentag info` prints a support summary (versions, platform, drivers, north interfaces, config revision)
that is safe to paste into an issue: no addresses, host names or secrets. The same data is at
`GET /api/v1/support` (viewer token); `GET /api/v1/about` (open) has only the product and version.

## Logs and log rotation

OpenTag writes **one JSON object per line to stdout**: `timestamp` (ISO-8601 UTC), `level`
(`debug`, `info`, `warning`, `error`), `event` and `instance`, plus fields. The Rust engine writes the same keys
and spelling (D-107), so the filters below work on both. Every `warning` and `error` carries `reason`, a stable
code (`timeout`, `refused`, `reset`, `address_rejected`, ...), next to the free-text `error`; `GET /devices/{id}`
shows `last_reason` next to `last_error`. A warning that repeats for the same event, device and reason is written
once; the next line after a minute carries `suppressed` (how many repeats it stands for). State changes
(`device.demoted`, `mqtt_disconnected`, ...) are never suppressed. It never writes log files itself, so the platform owns rotation:

| Platform | Where logs go | Rotation |
|---|---|---|
| systemd | journald | `SystemMaxUse=` / `MaxRetentionSec=` in `/etc/systemd/journald.conf` |
| Docker | the container's log driver | default `json-file`: set `--log-opt max-size=10m --log-opt max-file=5`, or the same `log-opts` in `/etc/docker/daemon.json`; or use `--log-driver journald` |
| Windows service | `C:\ProgramData\opentag\logs\opentag-engine.log`, and the Application event log | none: the engine appends; rotate or trim the file yourself |

```bash
journalctl -u opentag -f -o cat                       # follow, JSON only
journalctl -u opentag -o cat | jq 'select(.level == "warning")'
docker logs -f opentag | jq -c 'select(.event == "device.demoted")'
```

The INFO level logs only state changes, plus one `device.stats` line per device every
`stats_interval_s` (default 300 s). Set `log_level: DEBUG` in `node.yaml` only while
investigating: it logs every request.

## Windows service

The engine runs on Windows as the native service `opentag-engine`, installed by an MSI or by
`opentag-engine.exe service install` (no WinSW, no Python). Install, upgrade, account, permissions, logs and
recovery: [Install on Windows](install-windows.md); design: [ADR-0021](adr/0021-windows-service-and-msi.md).

## Rust engine (opentag-engine) as a service

The Rust engine reads the same config directory and behaves the same way (ADR-0002). It is a
single binary, `opentag-engine`, so it needs no Python and no service wrapper. Run it **or**
the Python `opentag` on a machine, not both: they share the config directory and the API port.
`opentag-engine drivers` lists which drivers your build has.

### Linux: systemd (`deploy/opentagd.service`)

The same layout and hardening as `opentag.service` above, with two differences:
`ExecStart=/usr/local/bin/opentag-engine run --config /etc/opentag`, and `Type=notify`. The
engine tells systemd it is ready only once the config has loaded, the poller has started and
the API listens, so `systemctl start opentagd` waits for that and fails when the config does
not load. `systemctl reload opentagd` sends SIGHUP: a diff reload, reported to systemd as
reloading and ready again.

```bash
sudo install -m 0755 opentag-engine /usr/local/bin/opentag-engine
sudo useradd --system --home /var/lib/opentag --shell /usr/sbin/nologin opentag   # if not there yet
sudo cp deploy/opentagd.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now opentagd
journalctl -u opentagd -f -o cat
```

CI checks the unit with `systemd-analyze verify`, and the readiness, reload and stop
notifications against the real binary (`tests/integration/test_rust_engine_sdnotify.py`).

### Windows: a native service

An MSI and a portable zip install it as the service `opentag-engine` (automatic start, restart on failure,
LocalService, config under `%ProgramData%\opentag` with restrictive ACLs): see
[Install on Windows](install-windows.md). CI installs, upgrades and removes it on windows-latest
(`.github/workflows/windows-installer.yml`) and runs the service smoke test
(`engine/crates/opentag-engine/tests/windows_service.rs`). It has not been tried on plant hardware yet.

## Commissioning a Siemens S7 or Mitsubishi PLC

The S7 and MC drivers are tested against simulators only (D-058). On the first real PLC of
each kind, before the cut-over:

1. `opentag identity "<channel>/<S7 device>"`: CPU module and order code (SZL), firmware,
   run/stop, and the PDU the CPU negotiated (`pdu_negotiated`). If it is below
   `pdu_requested`, set `params.max_pdu` to it on the device (`project.json`) so blocks are planned to
   fit (D-051). A connect that fails during the ISO handshake may mean the link type: try
   `params.link_type: 1` (PG), D-050.
2. `opentag identity "<channel>/<MELSEC device>"`: CPU model from "read CPU model". It confirms
   that the importer's `plc_type: Q` guess talks to this PLC (D-054). Check `protocol`
   (TCP/UDP) too.
3. `opentag read "<channel>/<device>"`: compare with the KEPServerEX Quick Client, especially
   S7 timers and counters (milliseconds, BCD) and MELSEC 32-bit values (`first_word_low`).

## Upgrades and backups

- **Upgrade:** stop, `pip install --upgrade ...` (or pull and rebuild the image), start.
  Messages queued in `saf.sqlite` are kept and sent after the restart.
- **Back up** the config directory: `project.json` holds your devices, tags and every edit you made in
  the web UI (`project.json.bak` is only the version before the last change), `node.yaml` the node's settings.
  `GET /api/v1/project?download=true` returns the same project over the API. A KEPServerEX re-import is a
  three-way merge into `project.json`: your edits win.
- **Do not copy `saf.sqlite` while OpenTag runs** (SQLite WAL). Stop it first, or simply let
  it drain.
