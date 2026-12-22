# Install and run

OpenTag is one program, `opentag-engine`. It needs:

- **a config directory** with `project.json` and `node.yaml` ([Configuration](configuration/index.md));
  `opentag-engine init --config <dir>` writes a new one;
- **a writable working directory** for the store-and-forward outbox. `saf.path` defaults to
  `data/saf.sqlite`, relative to the working directory. Keep it on persistent storage: it holds every
  message the broker has not acknowledged yet;
- **secrets in environment variables**: the config files only name the variables
  (`mqtt.password_env`, `api.token_env`). A template is `deploy/opentag.env.example` in the
  repository;
- **network access** to your PLCs, the MQTT broker and, if you use it, the API port.

Pick one way to run it. All of them restart it on failure, keep the JSON logs on the platform's log
system and stop it cleanly (`offline` is published on the status topic and PLC connections are closed).

## Download

Each release lists these files:

| File | For |
|---|---|
| `opentag-engine-X.Y.Z-linux-x86_64.tar.gz` | Linux x86_64 |
| `opentag-engine-X.Y.Z-linux-amd64.deb`, `opentag-engine-X.Y.Z-1.x86_64.rpm` | Debian, Ubuntu, Fedora, RHEL and relatives: installs the service, [Linux packages](#linux-deb-and-rpm) |
| `opentag-engine-X.Y.Z-windows-x86_64.msi` | Windows x86_64: installs the service, [Install on Windows](install-windows.md) |
| `opentag-engine-X.Y.Z-windows-x86_64.zip` | Windows x86_64, portable (service scripts included) |
| `opentag-desktop` installers (`.msi`, `.deb`, `.AppImage`) | the desktop app, see below |
| `ghcr.io/openscada-projects/opentag:X.Y.Z` | container image |
| `SHA256SUMS`, SBOMs | verification and inventory |

Check the download against `SHA256SUMS` before you run it.

## Linux: deb and rpm

```bash
sudo apt install ./opentag-engine-*-linux-amd64.deb          # Debian, Ubuntu
sudo dnf install ./opentag-engine-*.x86_64.rpm               # Fedora, RHEL, Rocky, Alma
```

The package installs `/usr/bin/opentag-engine`, the systemd service `opentagd`
(`/usr/lib/systemd/system/opentagd.service`), the `opentag` service user, a first config in
`/etc/opentag/` (written by `opentag-engine init`, only when none is there), a secrets file
`/etc/opentag/opentag.env` (mode 0640, from the template) and the working directory
`/var/lib/opentag` with the outbox. An example project is in `/usr/share/opentag/example-config`.
The service is **not started** by the install: set `OPENTAG_API_TOKEN` and the broker, then

```bash
sudoedit /etc/opentag/opentag.env
sudo systemctl enable --now opentagd
journalctl -u opentagd -f -o cat
```

An upgrade keeps your config and secrets and restarts a running service. `apt remove` /
`dnf remove` keep `/etc/opentag`, `/var/lib/opentag` (the outbox holds messages the broker has not
acknowledged) and the user; `apt purge` deletes them. CI installs, upgrades, removes and purges both
packages on every change to `deploy/linux/` ([linux-packages.yml](https://github.com/openscada-projects/OpenTag/blob/main/.github/workflows/linux-packages.yml));
amd64 only so far, and neither package is signed.

## Linux: tarball

```bash
tar xzf opentag-engine-*-linux-x86_64.tar.gz && cd opentag-engine-*-linux-x86_64
./opentag-engine --version
./opentag-engine drivers                         # which drivers this build has
./opentag-engine check --config example-config -v
OPENTAG_API_TOKEN=<secret> ./opentag-engine run --config example-config
```

The archive holds the binary, `LICENSE`, `NOTICE` and `example-config/` (two simulated devices).
You also need an MQTT broker; for a test, `sudo apt install mosquitto mosquitto-clients`.
Open <http://127.0.0.1:8080/ui/> for the web UI. Stop with Ctrl-C.

![Output of opentag-engine drivers](assets/guide/t-drivers.png)
*`drivers` lists what this build can talk to.*

![Output of opentag-engine check](assets/guide/t-check.png)
*`check` before `run`: the read plan and cycle-time estimate.*

![Health endpoint](assets/guide/t-health.png)
*Once `run` is up, `/health/ready` answers 200.*

![Login page](assets/guide/01-login.png)
*The web UI asks for the token.*


`OPENTAG_API_TOKEN` is the admin token. Without it the API and web UI answer only on localhost and
cannot change the configuration. See [the web UI guide](web-ui.md#tokens-and-roles).

### As a systemd service

```bash
sudo install -m 0755 opentag-engine /usr/local/bin/opentag-engine
sudo useradd --system --home /var/lib/opentag --shell /usr/sbin/nologin opentag
sudo mkdir -p /etc/opentag /var/lib/opentag && sudo chown opentag: /var/lib/opentag
sudo cp -r example-config/. /etc/opentag/
# secrets, mode 0640, group opentag:
printf 'OPENTAG_API_TOKEN=%s\n' "$(openssl rand -hex 24)" | sudo tee /etc/opentag/opentag.env
sudo cp deploy/opentagd.service /etc/systemd/system/      # from the repository, or write the unit below
sudo systemctl daemon-reload && sudo systemctl enable --now opentagd
journalctl -u opentagd -f -o cat
```

The unit uses `Type=notify`: `systemctl start` waits until the config has loaded and the API
listens, and fails if the config does not load. `systemctl reload opentagd` sends SIGHUP, which
re-reads the config and restarts only the channels that changed. The essential lines:

```ini
[Service]
Type=notify
User=opentag
EnvironmentFile=-/etc/opentag/opentag.env
WorkingDirectory=/var/lib/opentag
ExecStart=/usr/local/bin/opentag-engine run --config /etc/opentag
ExecReload=/bin/kill -HUP $MAINPID
Restart=on-failure
RestartSec=5
TimeoutStopSec=30
```

## Windows

Run the MSI (`msiexec /i opentag-engine-X.Y.Z-windows-x86_64.msi /qn`): it installs the service
`opentag-engine` (automatic start, restart on failure, LocalService), creates `C:\ProgramData\opentag` with
restricted permissions and a Start menu entry for the web UI. The zip does the same with
`install-service.cmd`. Upgrades keep the config and the outbox; an uninstall keeps `C:\ProgramData\opentag`
unless you pass `REMOVEDATA=1`. Everything, including accounts, ACLs, logs, the firewall option and
`opentag-engine.exe service start|stop|status`: [Install on Windows](install-windows.md).

## Docker

After the container is up, the web UI is at `http://<host>:8080/ui/`:

![The web UI after login](assets/guide/03-project-tree.png)


```bash
docker run -d --name opentag --restart unless-stopped \
  -v "$PWD/config:/opentag/config:ro" \
  -v opentag-data:/opentag/data \
  --env-file /etc/opentag/opentag.env \
  -p 127.0.0.1:8080:8080 \
  ghcr.io/openscada-projects/opentag:X.Y.Z
```

The image runs as the non-root user `opentag` (uid 10001). Its entrypoint is `opentag-engine` and
the default command is `run --config /opentag/config`.

| Path in the container | Content |
|---|---|
| `/opentag/config` | the config files. Mount read-only (`:ro`), or read-write and owned by uid 10001 if you edit the configuration in the web UI |
| `/opentag/data` | the outbox `saf.sqlite` and the audit log; a named volume or a directory owned by uid 10001 |

- **API inside a container.** `api.bind: 127.0.0.1` is reachable only from inside the container.
  To publish the port set `api.bind: 0.0.0.0` in `node.yaml` **and** `OPENTAG_API_TOKEN`; the engine
  refuses a non-loopback address without a token. Publish the port on the host's loopback or a
  VPN address only.
- **Editing in the web UI** needs a writable config mount: `sudo chown -R 10001:10001 config` and
  no `:ro`. With `:ro` the UI turns editing off and configuration writes answer 503.
- **Live values** use a WebSocket on the API port. A reverse proxy must pass the upgrade headers and
  keep the `Host` header, or list the public origin in `api.cors_origins`.
- **Serial ports.** Pass the device and its group:
  `--device /dev/ttyUSB0:/dev/ttyUSB0 --group-add "$(getent group dialout | cut -d: -f3)"`. Serial-over-TCP gateways need no device.
- **Health check.** The image runs `opentag-engine healthcheck`, which probes `/health/live`. If you
  change `api.port`, set `OPENTAG_HEALTH_URL`.
- **Other commands:** `docker run --rm -v "$PWD/config:/opentag/config:ro" <image> check`.
- **Reload:** `docker kill --signal HUP opentag`. **Stop:** `docker stop` (SIGTERM; the engine stops
  within about ten seconds).

## Desktop app

The desktop app (Linux `.AppImage` and `.deb`, Windows `.msi`) keeps connection profiles for local
and remote engines, shows each engine's health and opens its web UI in a native window. Tokens are
stored in the system keychain, never in a file. Optional switches (tray icon, start at login) are in
the launcher's Preferences and are off by default. See [the web UI guide](web-ui.md#desktop-app).

## Upgrade, back up, uninstall

- **Upgrade:** stop the engine, replace the binary (or pull the new image), start it. Run
  `check` against your config first.
- **Back up:** the config directory and the outbox (`data/`). `GET /api/v1/project?download=true` returns the whole configuration.
- **Uninstall:** stop the engine and delete the binary. The config and outbox stay where you put them.

## Upgrading from opencap

OpenTag was called opencap until release 1.0.1, and every name changed with the project. The configuration format is
the same, so a project directory works as it is; what moves is where things live and what they are called.

| What | opencap | OpenTag |
|---|---|---|
| Binary | `opencap-engine` | `opentag-engine` |
| Linux service, user, packages | `opencapd`, `opencap`, `opencap-engine` | `opentagd`, `opentag`, `opentag-engine` |
| Linux config and working directory | `/etc/opencap`, `/var/lib/opencap` | `/etc/opentag`, `/var/lib/opentag` |
| Environment file | `opencap.env` | `opentag.env` |
| Environment variables | `OPENCAP_*` (for example `OPENCAP_API_TOKEN`) | `OPENTAG_*` (`OPENTAG_API_TOKEN`) |
| Windows service and data | `opencap-engine`, `C:\ProgramData\opencap` | `opentag-engine`, `C:\ProgramData\opentag` |
| Container image and paths | `ghcr.io/openscada-projects/opencap`, `/opencap/config` | `ghcr.io/openscada-projects/opentag`, `/opentag/config` |

Defaults that SCADA clients and MQTT consumers see also changed. **Set them in your configuration to the old values** if
consumers must not notice the upgrade:

- MQTT topic prefix and Sparkplug group ID: `opencap` became `opentag`.
- OPC UA server: endpoint path `/opencap`, server name, application URI `urn:opencap:server` and namespace URI
  `urn:opencap` became `/opentag`, `opentag`, `urn:opentag:server` and `urn:opentag`. A client that stores NodeIds with
  the namespace URI must be re-browsed if this changes.
- The data logger's ODBC bookkeeping table `opencap_logger_state` is now `opentag_logger_state`. Rename it in the
  database (`ALTER TABLE opencap_logger_state RENAME TO opentag_logger_state`) before the first start, or the logger
  starts again from the oldest row it still holds.

On Linux, with the engine stopped and the new package installed:

```sh
sudo systemctl disable --now opencapd
sudo cp -a /etc/opencap/. /etc/opentag/ && sudo mv /etc/opentag/opencap.env /etc/opentag/opentag.env
sudo sed -i 's/OPENCAP_/OPENTAG_/g' /etc/opentag/opentag.env
sudo cp -a /var/lib/opencap/. /var/lib/opentag/ && sudo chown -R opentag:opentag /etc/opentag /var/lib/opentag
sudo systemctl enable --now opentagd
```

Then remove the old package (`opencap-engine`). Its uninstall keeps `/etc/opencap` and `/var/lib/opencap`; delete them
once the new service runs. On Windows, uninstall the opencap MSI (it keeps `C:\ProgramData\opencap`), install the
OpenTag MSI, and copy the project and `data` folders across before starting the service.
