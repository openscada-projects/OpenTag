# JavaScript engine spike for RFC 0006 (output streams, level 3 shaping and derived tags)

Question: which embeddable JavaScript engine runs the stream scripts of [RFC 0006](../rfc/0006-output-streams.md): **Boa** (pure Rust, ADR-0018 order a) or **rquickjs / QuickJS** (C through FFI, order b)?

Code: `engine/spikes/js-engine` (a throw-away workspace of its own, `--features boa` or `--features quickjs`). CI: `.github/workflows/js-spike.yml` builds and runs both engines on Linux x86-64, Linux arm64 and Windows (MSVC). All six jobs passed (PR #356). Versions: `boa_engine` 0.22.0, `rquickjs` 0.15.0.

## Workloads

| | script | what it does |
|---|---|---|
| W1 | `shape(samples)` | 100 samples (tag, value, quality, timestamp) to a JSON document, 1.5 KB out |
| W2 | `step(values)` | 1000-tag moving average, state kept between calls, 38 KB out |
| W3 | `derive(a, b)` | a one-line derived-tag expression |

Threshold from RFC 0006 section 16: W1 at 50 calls/s under 25 % of one core; W2 at 50 calls/s under 100 % of one core; W3 well above 100 000 calls/s; an infinite loop, a memory bomb and a catastrophic regex all stopped cleanly, in the same process, within the limit.

## Speed and size (release builds)

| | Linux x86-64 | Linux arm64 | Windows MSVC |
|---|---|---|---|
| **Boa** W1 mean per call | 1.92 ms | 2.93 ms | 4.62 ms |
| Boa W1 at 50 calls/s | 9.6 % core | 14.7 % | 23.1 % |
| Boa W2 mean per call | 16.3 ms | 24.5 ms | 35.8 ms |
| Boa W2 at 50 calls/s | 82 % core | 123 % | 179 % |
| Boa W3 | 4.6 M calls/s | 3.0 M | 1.8 M |
| Boa context create + load | 0.34 ms | 0.51 ms | 1.19 ms |
| Boa memory per context | 427 KiB | 430 KiB | n/a (not measured on Windows) |
| Boa binary | 16.7 MB | 16.3 MB | 14.4 MB |
| Boa clean build | 61 s | 77 s | 175 s |
| **QuickJS** W1 mean per call | 0.33 ms | 0.40 ms | 0.45 ms |
| QuickJS W1 at 50 calls/s | 1.6 % core | 2.0 % | 2.2 % |
| QuickJS W2 mean per call | 2.57 ms | 3.35 ms | 3.41 ms |
| QuickJS W2 at 50 calls/s | 12.9 % core | 16.7 % | 17.1 % |
| QuickJS W3 | 4.7 M calls/s | 3.9 M | 3.4 M |
| QuickJS context create + load | 0.12 ms | 0.14 ms | 0.19 ms |
| QuickJS memory per context | 197 KiB | 198 KiB | n/a |
| QuickJS binary | 2.0 MB | 2.0 MB | 1.5 MB |
| QuickJS clean build | 39 s | 37 s | 34 s |

(Binary size includes the spike harness, so the difference between the engines, about 14 MB, is the figure that matters.)

Boa is 6 to 10 times slower than QuickJS on the realistic workloads (W1, W2) and fails the W2 threshold on arm64 and Windows (and is at 82 % of a core on Linux x86-64). W3 is fine on both.

## Language support

Both pass 25 of 28 feature probes (modern syntax and library: let/const, arrow functions, default arguments, template literals, optional chaining, `??`, ES2023 array methods, JSON, ISO dates, and the rest of the probe list in `features()`). Both lack `TextEncoder`/`TextDecoder`, `structuredClone` and `Intl`; these are not needed (the host provides `encode`/`hex`/`base64` helpers in the script API). Boa also ships `Temporal`. Neither has a module loader or any I/O global by default: no `fetch`, `require`, `process`, `fs`, `setTimeout`.

## Sandbox

Same hardening prelude for both: delete `eval` and `Function`, and replace the `constructor` of functions, async functions and generators with a thrower, so no string can become code. Without the prelude, `eval`, `new Function`, `(f).constructor` and `[].constructor.constructor` all run code in both engines. With it, all of them fail in both engines (checked in CI on all three platforms). `Date` and `Math.random` can be replaced from the script on both (determinism test passes).

Limits, run in a child process under `ulimit -v` (Linux only):

| test | Boa | QuickJS |
|---|---|---|
| infinite loop | stopped by the loop-iteration budget (44 ms) | stopped by the interrupt handler at the 50 ms deadline |
| loop that allocates | budget reached after 2.97 s | stopped at 24 ms (memory cap) |
| memory bomb (array/object growth) | **no limit: 20 s, killed by timeout** | stopped at 15 ms (16 MiB cap) |
| 1 GB string | **process aborted (SIGABRT, core dumped)** | stopped, 0 ms |
| big array | **no limit: 20 s, killed by timeout** | stopped at 18 ms |
| deep recursion | stopped (recursion limit) | stopped (stack limit) |
| catastrophic regex | **no limit: 20 s, killed by timeout** | stopped at the 50 ms deadline |
| output larger than the cap | produced a 1 GiB result in 0.9 s | stopped at 0 ms |

Boa 0.22 has a loop-iteration budget, a recursion limit and a stack limit, but **no wall-time interrupt and no memory cap**. Regexes and built-in calls do not count against the loop budget, and an allocation failure aborts the process. With Boa the only safe isolation is a child process per script, which defeats the purpose (latency, memory, process management on Windows services). QuickJS has a memory limit (`set_memory_limit`), a stack limit and an interrupt handler (called during loops, regexes and built-ins), and all seven cases ended cleanly inside the process.

## Licences and supply chain

- Boa: MIT or Unlicense; about 175 crates in the dependency tree (the ICU4X family among them, Unicode licence).
- rquickjs 0.15: MIT; the QuickJS C sources are bundled by `rquickjs-sys` (MIT). Build dependency: a C compiler (`cc` crate); the CI runners had one on all three platforms, and the engine already needs one for the bundled SQLite (`rusqlite`). 12 crates in the dependency tree.
- ADR-0018 order is "a Rust crate before FFI". This is the case where the rule's own exception applies: the pure-Rust option cannot enforce the limits RFC 0006 section 12 requires (CPU, wall, memory), so it fails the security threshold, not only the speed threshold.
- Licences follow the crate metadata (MIT or Unlicense for Boa, MIT for rquickjs); the spike is a workspace of its own and is not run through the engine's `cargo deny` gate, so adopting either crate in the engine goes through that gate in the same PR (ADR-0007). rquickjs adds `unsafe` through FFI; the wrapper crate is used only inside one module (`opentag-streams::js`), with the limits set before any script runs.

## Recommendation

Use **rquickjs (QuickJS)** for stream scripts and derived tags (decision D-210). It is the only one of the two that can enforce no-I/O, a wall-time timeout and a memory cap inside the process, it is 6 to 10 times faster, and its binary is 14 MB smaller. It builds on all three platforms in CI with no extra tooling.

Keep the engine behind a small internal trait (`compile`, `call(state, input) -> output`, limits) so that Boa can replace it when it gains an interrupt and a memory cap: re-run this spike (the workflow stays in the repo until P3 starts) against each Boa release.

Conditions for adopting it: (1) the hardening prelude and the limits are part of the engine wrapper and are tested by the limit tests above, which move from the spike into `opentag-streams` tests; (2) one OS thread pool for scripts, never the tokio runtime threads; (3) a script can hold no reference into the engine's state after a call fails (a fresh context after any limit error).
