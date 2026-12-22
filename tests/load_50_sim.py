#!/usr/bin/env python3
"""The 50-device simulator load run: 50 simulator devices of 20 tags (200 ms scan), optionally N derived tags on top;
runs an opentag-engine binary for 5 s warm-up + 20 s and prints its CPU seconds (user+system, from /proc) and RSS.
  python3 tests/load_50_sim.py <opentag-engine> [derived_count]
Simulator devices only; the MQTT broker address is closed (publishes wait in the outbox), no PLC."""
import json, os, socket, subprocess, sys, tempfile, time, urllib.request

engine, extra = sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 0
d = tempfile.mkdtemp(prefix="opentag-load-")
os.makedirs(d + "/cfg")
devices = []
for i in range(50):
    tags = [{"name": f"T{t}", "address": "SINE(60000, 20, 95)" if t % 2 == 0 else "RAMP(30000, 0, 100)", "dtype": "float32"} for t in range(20)]
    devices.append({"id": f"Sim/D{i:02d}", "channel": "Sim", "name": f"D{i:02d}", "driver": "simulator", "host": "sim", "port": 0,
                    "scan_ms": 200, "min_scan_ms": 200, "publish": {"sub_device_id": f"SIM_D{i:02d}", "interval_ms": 500}, "tags": tags})
proj = {"version": 2, "revision": 1, "name": "load", "title": "Load", "channels": [{"name": "Sim", "devices": devices}]}
if extra:
    proj["derived"] = [{"id": f"d{i}", "path": f"Derived/G{i % 10}/X{i}", "dtype": "float64",
                        "inputs": {"a": f"Sim/D{i % 50:02d}/T0", "b": f"Sim/D{i % 50:02d}/T1"}, "expression": "a * 2 + b"} for i in range(extra)]
json.dump(proj, open(d + "/cfg/project.json", "w"))
s = socket.socket(); s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]; s.close()
open(d + "/cfg/node.yaml", "w").write(f"instance: load\nmqtt: {{host: 127.0.0.1, port: 1, client_id: load}}\nsaf: {{path: {d}/saf.sqlite}}\napi:\n  bind: 127.0.0.1\n  port: {port}\n")
p = subprocess.Popen([engine, "run", "--config", d + "/cfg"], cwd=d, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
def figures():
    st = open(f"/proc/{p.pid}/stat").read(); f = st[st.rindex(")") + 2:].split()
    rss = [l for l in open(f"/proc/{p.pid}/status") if l.startswith("VmRSS")][0].split()[1]
    return (int(f[11]) + int(f[12])) / 100.0, int(rss) // 1024
try:
    for _ in range(300):
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{port}/health/ready", timeout=1); break
        except Exception:
            time.sleep(0.2)
    time.sleep(5); c0, _ = figures(); time.sleep(20); c1, rss = figures()
    print(f"{engine}: derived={extra}: CPU {c1 - c0:.2f} s over 20 s ({(c1 - c0) / 20 * 100:.1f} % of one core), RSS {rss} MiB")
finally:
    p.kill()
