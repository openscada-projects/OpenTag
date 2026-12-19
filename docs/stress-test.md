# Stress test: how many tags before something gives

Measured with `tests/stress/stress.py` (the script is in the repository, so you can repeat it on your own hardware), first on
**2026-12-16** and again on **2026-12-17** after three changes: the MQTT drain became a sliding window (D-620 to D-623), the
north agents stopped keeping a copy of every tag (D-630 to D-633), and `Tag` got smaller. Both are shown where both were measured.
**These are one machine's numbers**: a 4 vCPU Intel Xeon at 2.3 GHz with 15 GB of RAM, Linux, the release build of
`opencap-engine`. The broker (Mosquitto 2.0.18 at its defaults, Nagle's algorithm on), the Modbus slave and the measuring script
ran on the **same machine**, so they took CPU from the engine. A bigger machine, a real network and real devices will give
different numbers; no PLC was involved.

Each step writes a project, starts the engine with MQTT publishing on, waits for the first complete scan, warms up for 10 s and
then measures 20 s. A step is marked **broken** when the engine dies, does not get ready, misses its scan period (overruns),
serves tags that are not good quality, falls behind on MQTT publishing (the outbox grows) or needs more RAM than the limit set.

```bash
python3 tests/stress/stress.py <opencap-engine> --kind sim --tags-per-device 1000 --steps 100000,250000,500000,1000000
python3 tests/stress/stress.py <opencap-engine> --kind modbus --tags-per-device 500 --steps 25000,100000,250000
tests/stress/memory_guard.sh <opencap-engine>        # 50,000 tags, fails above the memory per tag it allows
```

## Where it breaks, in short

| Limit | Before (2026-12-16) | Now (2026-12-17) |
|---|---|---|
| **Memory** | **11 to 12 KB per tag**: 100,000 tags 1.1 GB, 1,000,000 tags 11 GB | **about 2 KB per tag** (1.8 to 3.0 KB): 100,000 tags 0.2 GB, 1,000,000 tags **1.8 GB** |
| **MQTT publishing** (QoS 1, in order, store-and-forward outbox) | **about 720 messages/s** (windows of 32 with a stop between them; against Mosquitto's defaults the last acknowledgements of each window waited for a delayed ACK) | **at least 3,000 messages/s** with the outbox not growing (300,000 tags in 3,000 devices); the polling limit came first. Over a link with round trip time `T` the rate is at most `mqtt.max_inflight` (64) / `T` |
| **Polling, simulator, 1 s scan** | 500,000 tags work, **1,000,000 do not** (16,189 overruns, 11 GB) | 500,000 tags work; **1,000,000 almost do** (965 of 1,000 cycles per second, 1,568 overruns in 20 s, p99 cycle 2 s, 2.0 cores, 1.8 GB) |
| **Polling, 100 ms scan** | 100,000 tags work, **250,000 do not** | 100,000 tags work, **250,000 do not** (1,116 of 2,500 cycles per second): CPU bound, not changed |
| **One device with many tags** | 250,000 on one device work, 500,000 do not | the same: 250,000 work, **500,000 do not** (11 overruns, p99 2 s); the API's value list of such a device takes 0.8 s at 250,000 and 2.6 s at 500,000 tags |
| **Modbus TCP on loopback** | 250,000 tags (500 devices, 4,000 requests/s) work, **500,000 do not**; the Python test slave was at its limit too, so this is at least partly the test slave | not repeated |

What remains is CPU: the engine needs about 2 cores at 1,000,000 tags and a 1 s scan, and a 100 ms scan needs about five times the CPU of a 1 s scan at the same size (1.2 cores at 100,000 tags against 0.23).


## Simulator driver, 1 s scan, 100 tags per device (2026-12-17)

| Tags | Devices | Ready | CPU (cores) | RAM | KB/tag | Poll cycles/s (expected) | p99 cycle | MQTT msgs/s | Result |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| 50,000 | 500 | 0.5 s | 0.21 | 145 MB | 2.98 | 499.6 (500) | 0.05 s | 499.6 | ok |
| 100,000 | 1,000 | 0.8 s | 0.49 | 256 MB | 2.62 | 998.3 (1000) | 0.25 s | 1033.9 | ok |
| 200,000 | 2,000 | 1.7 s | 0.85 | 475 MB | 2.43 | 1992.7 (2000) | 0.25 s | 1993.3 | ok |
| 300,000 | 3,000 | 2.6 s | 1.26 | 694 MB | 2.37 | 2984.4 (3000) | 0.5 s | 2984.4 | ok |

Before (2026-12-16, 100 tags per device): 100,000 tags in 1,000 devices needed 1,139 MB, published 722 messages/s and the outbox grew by 5,536 messages in 20 s (**MQTT behind**).


## Simulator driver, 1 s scan, 1,000 tags per device (2026-12-17)

| Tags | Devices | Ready | CPU (cores) | RAM | KB/tag | Poll cycles/s (expected) | p99 cycle | MQTT msgs/s | Result |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| 100,000 | 100 | 0.7 s | 0.23 | 223 MB | 2.28 | 100 (100) | 0.05 s | 100 | ok |
| 250,000 | 250 | 1.8 s | 0.51 | 525 MB | 2.15 | 249.9 (250) | 0.25 s | 249.9 | ok |
| 500,000 | 500 | 3.3 s | 1.1 | 948 MB | 1.94 | 499.6 (500) | 0.5 s | 499.6 | ok |
| 1,000,000 | 1,000 | 6.7 s | 2.02 | 1,790 MB | 1.83 | 965.3 (1000) | 2.0 s | 998.3 | **1568 scan overruns; p99 poll cycle 2.0 s is longer than the 1000 ms scan** |

Before (2026-12-16): 100,000 tags 1,161 MB; 250,000 tags 2,856 MB; 500,000 tags 5,491 MB; 1,000,000 tags **10,986 MB** with 16,189 overruns.


## Simulator driver, 100 ms scan, 1,000 tags per device (2026-12-17)

| Tags | Devices | Ready | CPU (cores) | RAM | KB/tag | Poll cycles/s (expected) | p99 cycle | MQTT msgs/s | Result |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| 100,000 | 100 | 0.6 s | 1.18 | 241 MB | 2.47 | 1000 (1000) | 0.1 s | 100.4 | ok |
| 250,000 | 250 | 1.6 s | 1.64 | 517 MB | 2.12 | 1116.3 (2500) | 0.5 s | 249.8 | **22345 scan overruns; p99 poll cycle 0.5 s is longer than the 100 ms scan; only 1116.3 poll cycles/s of 2500.0 expected** |

Before (2026-12-16): 25,000 to 100,000 tags worked; 250,000 tags completed 1,185 of 2,500 cycles per second (23,713 overruns).


## One device with all the tags (simulator, 1 s scan, 2026-12-17)

| Tags | Ready | CPU (cores) | RAM | KB/tag | p99 cycle | API value list | Result |
|---:|---:|---:|---:|---:|---:|---:|---|
| 250,000 | 3.0 s | 0.86 | 600 MB | 2.46 | 1.0 s | 772 ms | ok |
| 500,000 | 5.1 s | 1.43 | 1,312 MB | 2.69 | 2.0 s | 2558 ms | **11 scan overruns; p99 poll cycle 2.0 s is longer than the 1000 ms scan** |
| 750,000 | 6.8 s | 1.62 | 1,516 MB | 2.07 | 5.0 s | 2838 ms | **10 scan overruns; p99 poll cycle 5.0 s is longer than the 1000 ms scan; only 0.5 poll cycles/s of 1.0 expected** |

Before (2026-12-16): 250,000 tags 2,810 MB; 500,000 tags 5,452 MB with 3 overruns.


## Modbus TCP over loopback, 1 s scan, 500 tags per device (float32), measured 2026-12-16

Not repeated after the changes of 2026-12-17; the memory per tag in these rows is the old figure.

| Tags | Devices | Modbus requests/s | CPU (cores) | RAM | Poll cycles/s (expected) | p99 cycle | Result |
|---:|---:|---:|---:|---:|---:|---:|---|
| 5,000 | 10 | 91.3 | 0.01 | 87 MB | 10 (10) | 0.05 s | ok |
| 25,000 | 50 | 454.2 | 0.06 | 319 MB | 50 (50) | 0.05 s | ok |
| 50,000 | 100 | 897.4 | 0.13 | 615 MB | 100 (100) | 0.25 s | ok |
| 100,000 | 200 | 1723 | 0.23 | 1,171 MB | 199.9 (200) | 0.25 s | ok |
| 250,000 | 500 | 4024.2 | 0.57 | 2,937 MB | 499.6 (500) | 1.0 s | ok |
| 500,000 | 1,000 | 4996.7 | 0.96 | 5,857 MB | 698.6 (1000) | 2.0 s | **14000 scan overruns; p99 poll cycle 2.0 s is longer than the 1000 ms scan; only 698.6 poll cycles/s of 1000.0 expected** |
| 750,000 | 1,500 | 4586.6 | 1.14 | 8,655 MB | 673.2 (1500) | 5.0 s | **13500 scan overruns; p99 poll cycle 5.0 s is longer than the 1000 ms scan; only 673.2 poll cycles/s of 1500.0 expected** |

No tag was ever served with bad quality in any step, and no device went offline: the engine fell behind (late scans, a growing
outbox) before it failed.

## The web UI under load

The browser run `tests/ui/explore_large.js` opens every page of the web UI on a node with the OPC UA server, the Modbus TCP
server, the IEC 104 server and the DNP3 outstation all on, a live broker, an alarm and a derived tag. With 100,000 tags in
500 devices every page showed in under 400 ms and the browser logged no error; the engine used 1.6 GB (2026-12-16, before the
memory change). The API took 411 ms for the device list and 84 ms for the project at that size.

## API and UI under load: does data collection hold? (2026-12-19)

Measured with `tests/stress/load_ui.js` (and `tests/stress/probe_ui.js` for one page at a time). Engine A: 2,000 simulator
devices of 100 tags (200,000 tags, 1 s scan), 20 devices of 200 tags at 100 ms, 50 derived tags, 320 limit alarms, two
data-logger groups into SQLite, MQTT (about 2,100 messages/s) and the OPC UA server; engine B reads 1,000 of its tags over OPC UA.
The load is 64 REST workers over 22 endpoints, 100 WebSocket subscribers, 4 Chromium browsers walking all 21 pages, and tag
additions through the API. **Everything, browsers included, ran on the one 4 vCPU machine above**, so the browsers took CPU from the engine.

```bash
node tests/stress/load_ui.js engine/target/release/opencap-engine /tmp/load --http 64 --ws 100 --browsers 4 --secs 120
node tests/stress/load_ui.js engine/target/release/opencap-engine /tmp/load20k --plant-devices 200 --secs 90
```

Before D-655 to D-657 every API read of the configuration read, hashed and parsed `project.json` again (0.7 to 1.9 s a request
at 200,000 tags), on the same threads as the pollers; the UI polled on a timer whatever the server's answer time.

| Run (60 to 120 s) | Poll cycles/s, before → after | Scan overruns, before → after | MQTT msg/s, before → after |
|---|---|---|---|
| 20,000 tags, everything at once (expected 400 cycles/s, 273 msg/s) | 72 → **400** | 2,845 → **0** | 117 → **277** |
| 200,000 tags, REST only (expected 2,200 cycles/s, 2,100 msg/s) | 212 → **2,330** | 6,765 → **0** | 481 → **2,258** |
| 200,000 tags, one browser | 2,046 → **2,183** | 2,891 → **0** | normal |
| 200,000 tags, four browsers | 50 → 1,850 | 690 → 35,352 | 83 (44,128 behind) → **2,108** (none behind) |
| 200,000 tags, everything at once | 81 → 1,451 | 4,345 → 89,645 | 39 (39,480 behind) → **2,082** (none behind) |

Other numbers, before → after: browser console errors over a full run 6,584 → 28 (no failed request); WebSocket lag p50 at
20,000 tags 950 → 116 ms; REST throughput at 20,000 tags 106 → 242 requests/s with no error; a repeated read of
`/api/v1/project/status` at 200,000 tags 1,500 to 1,900 → 5 ms, `/api/v1/derived` 330 → 4 ms, `/api/v1/devices` 800 → 45 to 80 ms
(the first read after a change still parses, about 0.9 s).

**Not solved yet:**
- With four browsers on 200,000 tags on this machine, the engine still overruns. The browsers themselves need about a core each
  (a 200-tag device at 100 ms builds 35,000 DOM nodes and keeps the browser's main thread busy). With the engine pinned to two cores
  and the browsers to the other two it still overran, at 1.7 of its 2 cores. At this size the engine needs about 1.3 cores with no
  client, so this machine cannot show whether the overruns remain on a real server. Large pages need virtualised lists.
- Memory: the cached configuration costs about 0.6 GB at 200,000 tags (1.6 GB with no client instead of 1.0 GB). Under API load the
  engine grows to 4 to 6 GB and keeps it after the load stops (allocator retention from multi-megabyte answers: `/api/v1/system/tags`
  is 8.5 MB, `/metrics` 2.4 MB, `/api/v1/project` 16 MB).
- A tag added through the API under this load takes 4 to 14 s (1.1 to 1.7 s at 20,000 tags).

## What to do with this

- Plan **about 2 KB of RAM per tag** plus about 33 MB, and keep below half of the machine's RAM.
- The outbox publishes at least 3,000 messages per second; for more devices than that publishing every second, publish fewer,
  larger messages (more tags per device, a longer `interval_ms`) or use several nodes. If the broker is Mosquitto, `set_tcp_nodelay true`
  in `mosquitto.conf` removes a 40 ms stall that matters on slow links.
- Measure on your own hardware with the script above before you size a production node. The numbers here carry no promise.
