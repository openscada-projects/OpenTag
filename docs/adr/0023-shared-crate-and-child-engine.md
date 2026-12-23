# 0023. The desktop app and the engine share one small crate, and the app runs the engine as a child

- Status: Accepted
- Date: 2026-12-22
- Deciders: technical lead (owner to confirm at merge)
- Follows: ADR-0007 (licences), ADR-0018 (one engine), D-143 (tray and start at login)

## Context
The desktop app (`desktop/`) can run an engine of its own on the computer it is installed on. It has to choose a port and a
token, know when the engine answers, say why it does not, stop it, and never leave one behind. It did so from outside: it
wrote a port into `node.yaml`, asked `/health/live` until something answered, took the reason of a failure from the last lines
of the log, and on Windows stopped the engine by killing it, because there is no signal to send. When the app itself was
killed, the engine went on polling without a window.

The app is a Cargo workspace of its own: Tauri brings some hundred crates that the engine has nothing to do with, and the
engine brings TLS stacks, databases and drivers that the app does not need. So nothing was shared, and what both need (writing
a file as a whole, a lock file, a log that does not grow for ever) was there twice or missing on one side.

## Decision
1. **The engine stays a program of its own.** It is not linked into the app. A crash of a driver does not close the window, the
   engine in the app is the same program as the one in the service and in the container, and the two can be tested apart.
2. **One small crate for both:** `engine/crates/opentag-shared`, which the app names by its path. It holds files that are written
   as a whole, locks on a file, a log with a limit and its last lines, and both ends of the protocol below. It depends on
   `serde`, `serde_json`, `fs4` and `getrandom`, not on `opentag-core` or an async runtime. Its feature `https` adds the HTTP
   client both have (`ureq` with `rustls`), which trusts whom the operating system trusts. A test holds the whole list, since
   everything on it comes into the app. `opentag-core` hands `files` and `sync` on, so the engine's code does not change.
3. **`opentag-engine run --child`** is the engine for a parent:
   - The parent gives it the token of the API in `OPENTAG_API_TOKEN`; without one it does not start. It listens on 127.0.0.1,
     whatever `api.bind` says, on the port of `--api-port` (0: one that is free). It writes its log to `--log-file`.
   - It writes one line of JSON to its standard output: `{"event":"ready","port":…,"version":…}` once the project is loaded,
     the devices are polled and the API listens, or `{"event":"failed","reason":…,"message":…}`. The reasons are those of
     `api.bind_failed` (D-079) and `folder_in_use`.
   - It stops when its standard input closes. The parent closes it to stop the engine; the operating system closes it when the
     parent ends, however it ends. That works the same on Windows and Linux and needs no signal and no list of processes. If the
     stop takes more than 20 s, the engine ends itself.
4. **One engine for an outbox.** An engine locks `<saf.path>.lock` as long as it runs. A child that finds it locked does not start
   (`folder_in_use`). An engine that a person or the service manager started only warns (`outbox.shared`): two of them on one
   project with different `--site` were allowed before.

## Alternatives considered
- **The engine as a library in the app.** One process less, but every driver, database client and C library in the app, a panic
  that takes the window along, and two engines to test.
- **A named pipe or a local socket for the protocol.** It would allow more than "ready" and "stop", which nobody needs: for all
  else there is the API. It also needs a name that no other user can take.
- **Job objects on Windows and `PR_SET_PDEATHSIG` on Linux** end a child with its parent. Both need `unsafe` code or another
  crate, are different on the two systems, and kill the engine instead of asking it to stop.

## Consequences
- The app no longer writes to `node.yaml` to start its engine and does not read its log to say what is wrong.
- What an older app or engine does not know does not break it: other fields of the line are ignored, and a reason that is not
  known is shown with its message.
- A crate that the shared one needs is a decision about the app too; the test makes that visible.

## As built (RFC 0005, 2026-12-23)
- The parent gives a child its secret in `OPENTAG_APP_SECRET`, not in `OPENTAG_API_TOKEN` as point 3 says. It is a session of the admin
  `desktop` that does not expire, goes with each request as `X-OpenTag-Session`, and makes no account. The engine takes the variable
  out of its environment at once. Without it, `--child` does not start.
- A child counts as an engine that has accounts: it answers nobody without the secret or an account, offers no first login, and makes no
  accounts of tokens or of `OPENTAG_ADMIN_PASSWORD`.
- The app uses the same secret for every start of its engine while it runs, so its windows stay signed in when the engine is started
  again.

## Revisit when
The app needs something of the engine that neither the API nor this line can give.
