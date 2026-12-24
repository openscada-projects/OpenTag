# 0021. Windows: a native service on `windows-service`, an MSI built with WiX 5, installed and tested in CI

- Status: Accepted
- Date: 2026-12-03
- Deciders: technical lead (owner to confirm at merge)
- Follows: ADR-0018 (Rust-only engine, open source first), ADR-0007 (licence policy), ADR-0010 (one UI, web and Tauri)

## Context
KEPServerEX users run on Windows and expect to install a Windows service product: an installer, a service that
starts with the machine and restarts after a failure, a data folder in ProgramData with sensible permissions, a
Start menu entry, an uninstall that keeps their project. The engine already had a hand-written service wrapper
(`service install|uninstall|run`, #57) and a smoke test; there was no installer, no start/stop/status command, the
service ran as LocalSystem and `C:\ProgramData\opentag` kept the permissions it inherits (every user may read it).

## Decision
1. **The service code stays on the `windows-service` crate** (0.8.1, MIT OR Apache-2.0; it wraps the
   service control manager and the dispatcher, and it is the only crate that touches `unsafe` FFI: the engine
   itself has none). cargo-deny (licences, bans, sources, advisories) passes with it on Windows targets. It is
   listed in the workspace and linked only on Windows. Alternatives: the raw `windows`/`windows-sys` crates
   (a lot of `unsafe` of our own), WinSW or NSSM as a wrapper (a second executable and XML to ship, a console
   process in between, a stop that is a Ctrl+C), `sc.exe` calls only (cannot answer the SCM's start and stop
   handshake, which `ServiceMain` has to).
2. **Account and permissions.** The default account is `NT AUTHORITY\LocalService` (no password, low privilege,
   enough for outbound PLC and broker connections). `NetworkService`, `LocalSystem` and `DOMAIN\user` are options
   (`--account`; `SERVICE_ACCOUNT` and `SERVICE_PASSWORD` in the MSI). `%ProgramData%\opentag` and its
   `config`, `data` and `logs` folders do not inherit from ProgramData; Administrators and SYSTEM have full
   control, the service account may modify the three subfolders but only read the root, where the secrets file
   `opentag.env` lives (loaded before the engine starts, as `EnvironmentFile=` does on Linux). Ordinary users
   have no access: they use the API with tokens (RT-05; with user accounts since RFC 0005). The ACLs are set with `icacls` and well-known SIDs
   (works on a localised Windows), by `opentag-engine service prepare`, which both installers run, so
   there is one code path and one set of unit tests (`svcplan.rs`, on every platform).
3. **Logs and events.** JSON lines in `logs\opentag-engine.log` plus "started", "stopped" and failure events
   under source `opentag-engine` in the Application log (as before, D-174).
4. **Recovery.** The service restarts 5 s after each of the first three failures; the count resets after a day.
   A non-zero exit counts as a failure (`service install`); the MSI sets the restart actions with the WiX Util
   extension. The SCM's stop and shutdown run the same graceful stop as SIGTERM on Linux.
5. **The installer is an MSI built with WiX Toolset 5.0.2** (`deploy/windows/opentag-engine.wxs`,
   `build-msi.ps1`). WiX 5 is MS-RL and is a build tool only: nothing of it is in the MSI or in the repository,
   and no licence obligation reaches the product. (WiX 6 and later ask open source users for a maintenance fee;
   5.0.2 does not, and nothing in the installer needs 6.) `cargo-wix` was not used: it targets WiX 3 and
   hard-codes a package layout that does not fit a service with a data folder outside the install directory.
   The MSI uses the native `ServiceInstall`/`ServiceControl` tables (so an upgrade stops the old service, replaces
   the file and starts the new one, and the SCM state is Windows Installer's own), a Registry entry for the event
   source, a Start menu `.url` shortcut to the web UI, optional firewall rules (feature "Windows Firewall rules",
   off by default: `ADDLOCAL=ALL` turns them on) for TCP 8080 and 4840 from the local subnet, and one custom
   action, `service prepare`. Uninstall keeps `%ProgramData%\opentag`; `REMOVEDATA=1` deletes it.
6. **Also a portable zip** (the engine, LICENSE, NOTICE, an example config, `install-service.cmd`,
   `uninstall-service.cmd`, a README): `opentag-engine service install` does the same job as the MSI for people
   who want no installer.
7. **Tested in CI as a user would** (`.github/workflows/windows-installer.yml`, `deploy/windows/smoke-msi.ps1` on
   windows-latest): silent install, service exists/automatic/LocalService/running, recovery actions, `/health`,
   Start menu entry, ACLs, event log, stop/start, kill the process and see it come back, upgrade over the install
   (data kept, firewall feature), uninstall (data kept), uninstall with `REMOVEDATA=1`, and the portable zip's
   scripts. The release workflow calls it and attaches the MSI; nothing is published by it.
8. **Not signed.** Code signing needs a certificate and an owner decision; the MSI and the binary are unsigned and
   SmartScreen will say so (docs/install.md).

## Consequences
- One Windows story for the engine: the MSI for most users, the zip for the rest, one CLI for both
  (`service install|uninstall|start|stop|status|prepare`).
- LocalService cannot read a config directory outside ProgramData (for example in a user's profile): the docs say
  to grant it read access with `icacls`, and `service install` prints a note when `--config` points elsewhere.
- Changing the account with `sc config` is not recorded in the MSI: an upgrade puts back `SERVICE_ACCOUNT`
  (default LocalService); pass the property again.
- The desktop app's MSI (Tauri, per-user, engine as a sidecar) is a separate product with its own upgrade code and
  does not register the service.

## Alternatives considered
- WinSW or NSSM around the console process (the earlier template, D-031): rejected as above.
- A custom action that calls `service install` instead of the MSI tables: simpler to share with the zip but gives up
  Windows Installer's own handling of stop/replace/start on upgrade and of rollback.
- Inno Setup or NSIS: no MSI, which managed Windows estates (Group Policy, SCCM, Intune) want.

## Revisit when
- A code-signing certificate exists (sign the binary and the MSI).
- The owner wants a per-user, non-service install of the engine (the desktop app covers it today).
- WiX 5 stops being available or a licence-compatible newer WiX is wanted.
