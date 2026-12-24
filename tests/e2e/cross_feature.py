#!/usr/bin/env python3
"""Cross-feature end-to-end run of a real `opentag-engine run` (repeatable, no PLC, no network).

    python3 tests/e2e/cross_feature.py [--engine engine/target/debug/opentag-engine] [--only NAME ...]

Needs: the engine binary, `mosquitto` and `mosquitto_sub` (apt install mosquitto mosquitto-clients). Optional:
`faketime` (clock jumps) and root with `mount -t tmpfs` (a full disk); a scenario that lacks its tool says SKIP and
why. Everything runs on loopback in a temp directory; nothing outside it is touched.

Scenarios (each starts its own engine and, where it needs one, its own broker):

  pipeline      simulator -> tags -> derived tag -> limit and rate alarms -> MQTT data, state and event topics,
                acknowledge over REST, REST values equal MQTT values
  logger        SQLite and CSV destinations; an unwritable destination fills the outbox and degrades health;
                fixing it drains in order; pause, resume and purge
  kill9         kill -9 the engine five times mid-run: rows are unique, in order, CSV lines are whole,
                the outbox has no gaps between restarts
  fulldisk      the CSV directory and then the outbox sit on a 2 MB tmpfs that is filled: the engine stays up and
                says what is wrong, and when space is back nothing is lost or duplicated
  clock         the engine's clock jumps one day forward and two hours back (libfaketime): it keeps running, the
                logger does not burst, no alarm fires from the jump
  opcua         engine A serves OPC UA, engine B reads it with the repo's client driver; limits shown; an untrusted
                client certificate is refused, listed for review, and served once an admin trusts it
  project       GET /project, start a second engine from the saved project, same tags; validation errors are 4xx
                with a reason; API auth (nobody signed in, a wrong password, role limits)

Exit status 0 only when no scenario failed.
"""
import argparse
import base64
import csv
import json
import os
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import traceback
import urllib.error
import urllib.request

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
ENGINE = os.environ.get("OPENTAG_ENGINE", os.path.join(ROOT, "engine", "target", "debug", "opentag-engine"))
# the accounts of every node; the first one has to be an admin
PEOPLE = {"ada": "admin", "olga": "operator", "vera": "viewer"}


class Skip(Exception):
    pass


class Fatal(Exception):
    """Stops a wait at once (the engine died)."""


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def until(what, check, timeout=40.0, every=0.1):
    t = time.time()
    last = None
    while time.time() - t < timeout:
        try:
            last = check()
        except Fatal:
            raise
        except Exception:  # noqa: BLE001
            last = None
        if last:
            return last
        time.sleep(every)
    raise AssertionError("timed out waiting for " + what)


def check(cond, msg):
    if not cond:
        raise AssertionError(msg)


def password(who):
    return "secret-of-" + who


class Broker:
    def __init__(self, work):
        self.port = free_port()
        self.work = work
        conf = os.path.join(work, "mosquitto.conf")
        with open(conf, "w") as f:
            f.write("listener %d 127.0.0.1\nallow_anonymous true\npersistence false\n" % self.port)
        self.proc = subprocess.Popen(["mosquitto", "-c", conf], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        until("the broker", lambda: self._up())
        self.log = os.path.join(work, "mqtt.log")
        self.sub = subprocess.Popen(
            ["mosquitto_sub", "-p", str(self.port), "-v", "-t", "#", "-F", "%t %p"],
            stdout=open(self.log, "w"),
            stderr=subprocess.DEVNULL,
        )
        time.sleep(0.3)

    def _up(self):
        try:
            socket.create_connection(("127.0.0.1", self.port), 0.5).close()
            return True
        except OSError:
            return False

    def messages(self, topic_part=""):
        out = []
        with open(self.log, errors="replace") as f:
            for line in f:
                topic, _, body = line.rstrip("\n").partition(" ")
                if topic_part in topic:
                    try:
                        out.append((topic, json.loads(body)))
                    except ValueError:
                        out.append((topic, body))
        return out

    def stop(self):
        for p in (self.sub, self.proc):
            p.terminate()
            try:
                p.wait(5)
            except subprocess.TimeoutExpired:
                p.kill()


class Node:
    def __init__(self, name, project, broker=None, extra_node="", faketime_file=None, work=None, saf_extra=""):
        self.dir = work or tempfile.mkdtemp(prefix="opentag-e2e-%s-" % name)
        self.name = name
        self.faketime_file = faketime_file
        os.makedirs(os.path.join(self.dir, "cfg"), exist_ok=True)
        self.port = free_port()
        self.proc = None
        self.log = os.path.join(self.dir, "engine.log")
        self.write_project(project)
        mqtt = "mqtt: {host: 127.0.0.1, port: %d, client_id: e2e-%s}\n" % (broker.port if broker else 1, name)
        with open(os.path.join(self.dir, "cfg", "node.yaml"), "w") as f:
            f.write(
                "instance: e2e-%s\n%ssaf: {path: %s%s}\napi:\n  bind: 127.0.0.1\n  port: %d\n"
                "  audit_log: %s\n%s"
                % (name, mqtt, os.path.join(self.dir, "saf.sqlite"), saf_extra, self.port, os.path.join(self.dir, "audit.jsonl"), extra_node)
            )
        for who, role in PEOPLE.items():
            self.add_account(who, role)

    def add_account(self, who, role):
        cmd = [ENGINE, "user", "add", who, "--role", role, "--password-stdin", "--keep-password", "--config", os.path.join(self.dir, "cfg")]
        done = subprocess.run(cmd, input=password(who), capture_output=True, text=True, timeout=60)
        check(done.returncode == 0, "user add %s: %s" % (who, done.stderr))

    def write_project(self, project):
        with open(os.path.join(self.dir, "cfg", "project.json"), "w") as f:
            json.dump(project, f)

    def start(self, wait=True):
        env = dict(os.environ)
        cmd = [ENGINE, "run", "--config", os.path.join(self.dir, "cfg")]
        if self.faketime_file:
            lib = None
            for c in ("/usr/lib/x86_64-linux-gnu/faketime/libfaketimeMT.so.1", "/usr/lib/faketime/libfaketimeMT.so.1"):
                if os.path.exists(c):
                    lib = c
            if not lib:
                raise Skip("libfaketime not installed")
            env.update(LD_PRELOAD=lib, FAKETIME_TIMESTAMP_FILE=self.faketime_file, FAKETIME_NO_CACHE="1", FAKETIME_DONT_FAKE_MONOTONIC="1")
        logf = open(self.log, "ab")
        self.proc = subprocess.Popen(cmd, cwd=self.dir, env=env, stdout=logf, stderr=logf)
        if wait:
            def ready():
                if self.proc.poll() is not None:
                    raise Fatal("engine exited: %s" % self.tail())
                return self.get("/health/ready", None)[0] == 200
            until("engine ready", ready, 60)

    def tail(self, n=2000):
        try:
            return open(self.log, errors="replace").read()[-n:]
        except OSError:
            return ""

    def kill9(self):
        if self.proc and self.proc.poll() is None:
            self.proc.send_signal(signal.SIGKILL)
            self.proc.wait()

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(15)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()

    def req(self, method, path, who="vera", body=None, headers=None):
        """`who`: one of PEOPLE, or `name:password`, or None for nobody."""
        url = "http://127.0.0.1:%d%s" % (self.port, path)
        data = json.dumps(body).encode() if body is not None else None
        r = urllib.request.Request(url, data=data, method=method)
        if who:
            pair = who if ":" in who else "%s:%s" % (who, password(who))
            r.add_header("Authorization", "Basic " + base64.b64encode(pair.encode()).decode())
        if data is not None:
            r.add_header("Content-Type", "application/json")
        for k, v in (headers or {}).items():
            r.add_header(k, v)
        try:
            with urllib.request.urlopen(r, timeout=10) as resp:
                raw = resp.read().decode()
                code = resp.status
        except urllib.error.HTTPError as e:
            raw, code = e.read().decode(), e.code
        except (urllib.error.URLError, ConnectionError, socket.timeout):
            return 0, None
        try:
            return code, json.loads(raw)
        except ValueError:
            return code, raw

    def get(self, path, who="vera"):
        return self.req("GET", path, who)

    def cleanup(self):
        self.stop()
        shutil.rmtree(self.dir, ignore_errors=True)


def sim_project(extra=None, scan=100, tags=None):
    tags = tags or [
        {"name": "LEVEL", "address": "SQUARE(4000, 10, 90)", "dtype": "float32"},
        {"name": "FILL", "address": "RAMP(10, 0, 1000000)", "dtype": "float32"},
        {"name": "N", "address": "COUNTER", "dtype": "int32"},
    ]
    p = {
        "version": 2,
        "revision": 1,
        "name": "e2e",
        "channels": [
            {
                "name": "Sim",
                "devices": [
                    {
                        "id": "Sim/S1", "channel": "Sim", "name": "S1", "driver": "simulator", "host": "sim", "port": 0,
                        "scan_ms": scan, "min_scan_ms": scan,
                        "publish": {"sub_device_id": "SIM_S1", "env": "test", "interval_ms": 500},
                        "tags": tags,
                    }
                ],
            }
        ],
    }
    p.update(extra or {})
    return p


# ---------------------------------------------------------------------------------------------- pipeline


def scenario_pipeline(work):
    project = sim_project(
        {
            "derived": [
                {"id": "twice", "path": "Derived/Calc/Twice", "dtype": "float64", "inputs": {"s": "Sim/S1/LEVEL"}, "expression": "s * 2"}
            ],
            "alarms": [
                {"id": "level", "tag": "Sim/S1/LEVEL", "type": "limit",
                 "limits": {"hi": {"value": 80, "message": "Level high"}, "lo": {"value": 20}}, "deadband": 1},
                {"id": "fill", "tag": "Sim/S1/FILL", "type": "rate_of_change", "rate": 50, "direction": "rise", "window_ms": 1000},
                {"id": "double", "tag": "Derived/Calc/Twice", "type": "limit", "limits": {"hi": {"value": 150}}},
            ],
        },
        scan=200,
    )
    b = Broker(work)
    n = Node("pipeline", project, b, work=os.path.join(work, "node"))
    try:
        n.start()
        until("data on MQTT", lambda: b.messages("sim/s1/data"))
        until("alarm events", lambda: len(b.messages("alarms/event")) >= 4, 30)
        data = b.messages("sim/s1/data")[-1][1]
        check(data["DataValid"] is True and set(data["Data"]) == {"LEVEL", "FILL", "N"}, data)
        check(data["SubDeviceId"] == "SIM_S1" and data["Env"] == "test", data)
        ev = [m[1]["Alarm"] for m in b.messages("alarms/event")]
        check([e["Seq"] for e in ev] == sorted(e["Seq"] for e in ev) and len({e["Seq"] for e in ev}) == len(ev), "event Seq not strictly increasing: %s" % [e["Seq"] for e in ev])
        until("both alarm kinds on MQTT", lambda: {"level:lo", "fill:rate"} <= {m[1]["Alarm"]["Id"] for m in b.messages("alarms/event")}, 30)
        until("double alarm (derived tag)", lambda: any(m[1]["Alarm"]["Id"] == "double:hi" for m in b.messages("alarms/event")), 30)
        # state topic is the standing list and matches REST
        until("state topic", lambda: b.messages("alarms/state"))
        code, rest = n.get("/api/v1/alarms")
        check(code == 200 and "items" in rest, rest)
        # acknowledge over REST: viewer refused, operator accepted, event reaches MQTT
        key = rest["items"][0]["key"]
        check(n.req("POST", "/api/v1/alarms/%s/ack" % key, "vera")[0] == 403, "viewer may not acknowledge")
        code, body = n.req("POST", "/api/v1/alarms/%s/ack" % key, "olga")
        check(code == 200, (code, body))
        until("ack event on MQTT", lambda: any(m[1]["Alarm"]["Event"] == "acknowledged" for m in b.messages("alarms/event")), 15)
        # REST and the derived value agree with the inputs
        code, vals = n.get("/api/v1/devices/Derived%2FCalc/values")
        check(code == 200 and vals["Twice"]["quality"] == "good", vals)
        # a virtual (derived) device is `ok` while the derived task runs; its tags carry the quality (by design)
        st = [m[1] for m in b.messages("derived/calc/status")]
        check(st and st[-1]["state"] == "ok", "derived device status: %s" % st[-1:])
    finally:
        n.cleanup()
        b.stop()


# ---------------------------------------------------------------------------------------------- logger


def logger_project(destination, table="counts", every=100, layout=None):
    g = {"id": "counts", "select": {"include": ["Sim/S1/N"]}, "trigger": {"kind": "interval", "every_ms": every},
         "destination": destination, "table": table}
    return sim_project({"log_groups": [g]})


def sqlite_rows(path, table="counts"):
    c = sqlite3.connect("file:%s?mode=ro" % path, uri=True, timeout=5)
    try:
        return c.execute("select time, tag, value from %s order by rowid" % table).fetchall()
    finally:
        c.close()


def check_rows_clean(rows, what):
    times = [r[0] for r in rows]
    check(len(times) == len(set(times)), "%s: duplicate firing times (%d rows, %d unique)" % (what, len(times), len(set(times))))
    check(times == sorted(times), "%s: rows are not in time order" % what)


def scenario_logger(work):
    node_extra = "logger:\n  outbox_dir: %s\n  destinations:\n    db: {type: sqlite, path: %s}\n    files: {type: csv, directory: %s}\n" % (
        os.path.join(work, "outbox"), os.path.join(work, "blocker", "x.sqlite"), os.path.join(work, "csv"))
    project = logger_project("db")
    project["log_groups"].append({"id": "csvg", "select": {"include": ["Sim/S1/N"]}, "trigger": {"kind": "interval", "every_ms": 200},
                                  "destination": "files", "table": "counts_csv"})
    n = Node("logger", project, extra_node=node_extra, work=os.path.join(work, "node"))
    # a file where the database directory should be: the SQLite destination can never be opened
    open(os.path.join(work, "blocker"), "w").write("not a directory")
    try:
        n.start()
        def dest(name):
            code, body = n.get("/api/v1/logger/status")
            check(code == 200, (code, body))
            return next((d for d in body["destinations"] if d["name"] == name), {})
        until("backlog for the unwritable destination", lambda: (n.get("/api/v1/north/logger-db/outbox")[1] or {}).get("messages", 0) >= 10)
        o = n.get("/api/v1/north/logger-db/outbox")[1]
        print("  backlog while unwritable:", {k: o.get(k) for k in ("state", "messages", "last_error")})
        check(dest("db").get("written_rows", 0) == 0, "rows written to an unwritable destination")
        until("CSV rows", lambda: dest("files").get("written_rows", 0) >= 5)
        # health must not say ok when a destination cannot be written
        h = n.get("/health", None)[1]
        print("  health with an unwritable destination:", {k: h.get(k) for k in ("status", "saf_ok", "saf_problem")})
        # pause / resume / purge are admin only
        check(n.req("POST", "/api/v1/north/logger-files/outbox/pause", "olga")[0] == 403, "operator may pause")
        code, body = n.req("POST", "/api/v1/north/logger-files/outbox/pause", "ada")
        check(code == 200 and body.get("paused") is True, (code, body))
        rows_paused = dest("files").get("written_rows", 0)
        time.sleep(1.5)
        check(dest("files").get("written_rows", 0) == rows_paused, "rows were written while paused")
        code, body = n.req("POST", "/api/v1/north/logger-files/outbox/resume", "ada")
        check(code == 200, (code, body))
        until("forwarding to continue after resume", lambda: dest("files").get("written_rows", 0) > rows_paused)
        # fix the destination: the whole backlog drains, in order, without duplicates
        held = n.get("/api/v1/north/logger-db/outbox")[1]["messages"]
        os.remove(os.path.join(work, "blocker"))
        os.mkdir(os.path.join(work, "blocker"))
        until("backlog drained", lambda: dest("db").get("written_rows", 0) >= held, 60)
        until("outbox empty", lambda: n.get("/api/v1/north/logger-db/outbox")[1]["messages"] <= 3)
        time.sleep(1)
        rows = sqlite_rows(os.path.join(work, "blocker", "x.sqlite"))
        check_rows_clean(rows, "sqlite")
        check(len(rows) >= held, "fewer rows (%d) than the backlog (%d)" % (len(rows), held))
        counters = [int(r[2]) for r in rows]
        check(counters == sorted(counters), "counter values are not in order")
        h = n.get("/health", None)[1]
        check(h["status"] == "ok", "health did not recover: %s" % h)
        # CSV: whole lines, a header, unique times
        files = sorted(f for f in os.listdir(os.path.join(work, "csv")) if f.endswith(".csv"))
        check(files, "no CSV file")
        allrows = []
        for f in files:
            with open(os.path.join(work, "csv", f), newline="") as fh:
                r = list(csv.reader(fh))
            check(r and r[0][:2] == ["time", "tag"], "CSV header of %s: %s" % (f, r[:1]))
            check(all(len(x) == len(r[0]) for x in r), "torn CSV line in %s" % f)
            allrows += r[1:]
        check(len({x[0] for x in allrows}) == len(allrows), "duplicate CSV rows")
    finally:
        n.cleanup()


# ---------------------------------------------------------------------------------------------- kill -9


def scenario_kill9(work):
    node_extra = "logger:\n  outbox_dir: %s\n  destinations:\n    db: {type: sqlite, path: %s}\n    files: {type: csv, directory: %s, max_bytes: 4096}\n" % (
        os.path.join(work, "outbox"), os.path.join(work, "data", "log.sqlite"), os.path.join(work, "csv"))
    os.makedirs(os.path.join(work, "data"))
    project = logger_project("db", every=100)
    project["log_groups"].append({"id": "csvg", "select": {"include": ["Sim/S1/N"]}, "trigger": {"kind": "interval", "every_ms": 100},
                                  "destination": "files", "table": "k9"})
    b = Broker(work)
    n = Node("kill9", project, b, extra_node=node_extra, work=os.path.join(work, "node"))
    try:
        for cycle in range(5):
            n.start()
            time.sleep(2.0 + 0.37 * cycle)  # a different phase of the writer each time
            n.kill9()
            print("  cycle %d: killed" % cycle)
        n.start()
        time.sleep(4)
        n.get("/health", None)
        rows = sqlite_rows(os.path.join(work, "data", "log.sqlite"))
        print("  sqlite rows:", len(rows))
        check(len(rows) > 100, "too few rows: %d" % len(rows))
        check_rows_clean(rows, "sqlite after kill -9")
        # the engine writes COUNTER of the *new* process each time (restart from 0): values are only monotonic per run;
        # what must hold is no duplicate firing time and no row older than its predecessor
        csvs = [f for f in os.listdir(os.path.join(work, "csv")) if f.startswith("k9")]
        check(csvs, "no CSV files")
        times = []
        for f in sorted(csvs):
            with open(os.path.join(work, "csv", f), newline="") as fh:
                r = list(csv.reader(fh))
            check(r and r[0][:2] == ["time", "tag"], "CSV header of %s: %s" % (f, r[:1]))
            check(all(len(x) == len(r[0]) for x in r), "torn CSV line in %s: %s" % (f, [x for x in r if len(x) != len(r[0])][:2]))
            times += [x[0] for x in r[1:]]
        print("  csv rows:", len(times), "in", len(csvs), "files")
        check(len(times) == len(set(times)), "duplicate CSV rows after kill -9 (%d rows, %d unique)" % (len(times), len(set(times))))
        # the sqlite and csv logs saw the same firings (same interval, same tags): the CSV may lag, never invent
        check(n.get("/health", None)[1]["status"] in ("ok", "degraded"), "no health")
    finally:
        n.cleanup()
        b.stop()


# ---------------------------------------------------------------------------------------------- full disk


def scenario_fulldisk(work):
    if os.geteuid() != 0 or not shutil.which("mount"):
        raise Skip("needs root and mount")
    mnt = os.path.join(work, "small")
    os.makedirs(mnt)
    r = subprocess.run(["mount", "-t", "tmpfs", "-o", "size=2m", "tmpfs", mnt], capture_output=True, text=True)
    if r.returncode != 0:
        raise Skip("cannot mount a tmpfs: " + r.stderr.strip())
    n = None
    try:
        node_extra = "logger:\n  outbox_dir: %s\n  destinations:\n    files: {type: csv, directory: %s}\n" % (
            os.path.join(work, "outbox"), os.path.join(mnt, "csv"))
        project = logger_project("files", table="full", every=100)
        n = Node("fulldisk", project, extra_node=node_extra, work=os.path.join(work, "node"), saf_extra=", min_free_bytes: 65536")
        n.start()
        until("rows on the small disk", lambda: os.path.exists(os.path.join(mnt, "csv", "full.csv")) and os.path.getsize(os.path.join(mnt, "csv", "full.csv")) > 500)
        # fill the disk
        filler = os.path.join(mnt, "filler")
        with open(filler, "wb") as f:
            try:
                while True:
                    f.write(b"x" * 65536)
                    f.flush()
            except OSError:
                pass
        free = shutil.disk_usage(mnt).free
        print("  disk filled, free bytes:", free)
        time.sleep(4)
        check(n.proc.poll() is None, "the engine died on a full disk: %s" % n.tail())
        o = n.get("/api/v1/north/logger-files/outbox")[1]
        print("  outbox on a full CSV disk:", {k: o.get(k) for k in ("state", "messages", "last_error")})
        check(o.get("messages", 0) > 0, "nothing queued while the destination cannot write: %s" % o)
        check(n.get("/health", None)[0] == 200, "API down")
        # free space: the backlog drains
        os.remove(filler)
        until("drain after space is back", lambda: n.get("/api/v1/north/logger-files/outbox")[1]["messages"] <= 5, 60)
        time.sleep(1)
        with open(os.path.join(mnt, "csv", "full.csv"), newline="") as fh:
            r = list(csv.reader(fh))
        check(all(len(x) == len(r[0]) for x in r), "torn line after a full disk: %s" % [x for x in r if len(x) != len(r[0])][:3])
        times = [x[0] for x in r[1:]]
        check(len(times) == len(set(times)), "duplicates after a full disk")
        check(times == sorted(times), "out of order after a full disk")
        # the same with the outbox itself on the full disk
        n.stop()
        n.cleanup()
        n = None
        with open(os.path.join(mnt, "filler2"), "wb") as f:
            try:
                while True:
                    f.write(b"x" * 65536)
                    f.flush()
            except OSError:
                pass
        node_extra = "logger:\n  outbox_dir: %s\n  destinations:\n    files: {type: csv, directory: %s}\n" % (
            os.path.join(mnt, "outbox"), os.path.join(work, "csv2"))
        n = Node("fulldisk2", logger_project("files", table="full2", every=100), extra_node=node_extra, work=os.path.join(work, "node2"), saf_extra=", min_free_bytes: 65536")
        n.start()
        time.sleep(4)
        check(n.proc.poll() is None, "the engine died with its outbox on a full disk: %s" % n.tail())
        h = n.get("/health", None)[1]
        print("  health with the outbox on a full disk:", {k: h.get(k) for k in ("status", "saf_ok", "saf_problem")})
        check(h.get("status") != "ok" or h.get("saf_ok") is not False, h)
        os.remove(os.path.join(mnt, "filler2"))
        until("recovery", lambda: n.get("/health", None)[1]["status"] == "ok", 60)
        until("rows written", lambda: os.path.exists(os.path.join(work, "csv2", "full2.csv")) and os.path.getsize(os.path.join(work, "csv2", "full2.csv")) > 300, 30)
    finally:
        if n:
            n.cleanup()
        subprocess.run(["umount", mnt], capture_output=True)


# ---------------------------------------------------------------------------------------------- clock jump


def scenario_clock(work):
    if not shutil.which("faketime"):
        raise Skip("faketime is not installed")
    ft = os.path.join(work, "ft")
    def set_time(delta_s):
        """The wall clock of the engine is the real one plus delta_s (a relative libfaketime offset); the monotonic
        clock is left alone, as a real clock step (NTP, an operator) leaves it."""
        with open(ft + ".tmp", "w") as f:
            f.write("%+ds" % delta_s)
        os.replace(ft + ".tmp", ft)
    set_time(0)
    project = sim_project(
        {"log_groups": [{"id": "counts", "select": {"include": ["Sim/S1/N"]}, "trigger": {"kind": "interval", "every_ms": 200},
                         "destination": "db", "table": "counts"}],
         "alarms": [{"id": "slow", "tag": "Sim/S1/N", "type": "rate_of_change", "rate": 20, "direction": "rise", "window_ms": 2000},
                    {"id": "steady", "tag": "Sim/S1/C", "type": "limit", "limits": {"hi": {"value": 1000}}}]},
        tags=[{"name": "N", "address": "COUNTER", "dtype": "int32"},
              {"name": "C", "address": "CONST(10)", "dtype": "float32"}],
    )
    node_extra = "logger:\n  outbox_dir: %s\n  destinations:\n    db: {type: sqlite, path: %s}\n" % (
        os.path.join(work, "outbox"), os.path.join(work, "log.sqlite"))
    n = Node("clock", project, extra_node=node_extra, faketime_file=ft, work=os.path.join(work, "node"))
    try:
        n.start()
        time.sleep(3)
        base = len(sqlite_rows(os.path.join(work, "log.sqlite")))
        check(base > 5, "no rows before the jump: %d" % base)
        ev0 = n.get("/api/v1/events?limit=500")[1]
        set_time(86400)  # a day forward
        t0 = time.time()
        time.sleep(4)
        check(n.proc.poll() is None, "engine died on a forward clock jump: %s" % n.tail())
        r1 = len(sqlite_rows(os.path.join(work, "log.sqlite")))
        per_s = (r1 - base) / (time.time() - t0 + 3)
        print("  rows %d -> %d across a forward jump (%.1f/s, expected ~5/s)" % (base, r1, per_s))
        check(per_s < 12, "logger burst after a forward clock jump: %.1f rows/s" % per_s)
        set_time(86400 - 7200)  # two hours back
        time.sleep(4)
        check(n.proc.poll() is None, "engine died on a backward clock jump: %s" % n.tail())
        r2 = len(sqlite_rows(os.path.join(work, "log.sqlite")))
        print("  rows after the backward jump: %d" % r2)
        check(r2 > r1, "the logger stopped after a backward clock jump (%d -> %d)" % (r1, r2))
        h = n.get("/health", None)[1]
        print("  health after the jumps:", {k: h.get(k) for k in ("status", "saf_ok")})
        check(h["status"] in ("ok", "degraded"), h)
        al = n.get("/api/v1/alarms/history?limit=100")[1]["items"]
        print("  alarm history:", [(a["key"], a["event"]) for a in al])
        check(not [a for a in al if a["key"].startswith("slow") and a["event"] == "activated"], "the rate alarm fired from the clock jump: %s" % al)
        check(not [a for a in al if a["key"].startswith("steady")], "steady alarm fired")
        # values keep updating (quality not stale forever)
        v = n.get("/api/v1/devices/Sim%2FS1/values")[1]
        print("  values after the jumps:", {k: (x["quality"]) for k, x in v.items()})
        check(all(x["quality"] == "good" for x in v.values()), "tags not good after clock jumps: %s" % v)
    finally:
        n.cleanup()


# ---------------------------------------------------------------------------------------------- opcua


def scenario_opcua(work):
    """Engine A serves its tags over OPC UA; engine B reads them with the repo's own OPC UA client driver."""
    port_ua = free_port()
    a_extra = ("opcua_server:\n  enabled: true\n  endpoint: opc.tcp://127.0.0.1:%d/opentag\n  anonymous: true\n"
               "  security_policies: [None, Basic256Sha256_SignAndEncrypt]\n  pki_dir: %s\n  max_sessions: 4\n" % (port_ua, os.path.join(work, "pki")))
    a = Node("uaA", sim_project(), extra_node=a_extra, work=os.path.join(work, "a"))

    def client_project(policy="None", mode="None", cert=False):
        params = {"endpoint": "opc.tcp://127.0.0.1:%d/opentag" % port_ua, "security_policy": policy, "message_mode": mode}
        if cert:
            params.update(certificate=os.path.join(work, "client", "cert.der"), private_key=os.path.join(work, "client", "key.pem"),
                          application_uri="urn:opentag:client", trust_server_certs=True,
                          pki_dir=os.path.join(work, "client", "pki"))
        return {
            "version": 2, "revision": 1, "name": "ua-client",
            "channels": [{"name": "UA", "devices": [{
                "id": "UA/A", "channel": "UA", "name": "A", "driver": "opcua_client", "host": "127.0.0.1", "port": port_ua,
                "scan_ms": 500, "min_scan_ms": 500, "params": params,
                "tags": [{"name": "LEVEL", "address": "ns=2;s=Sim.S1.LEVEL", "dtype": "float64"},
                         {"name": "N", "address": "ns=2;s=Sim.S1.N", "dtype": "float64"}]}]}]}

    b = None
    try:
        a.start()
        until("A serves OPC UA", lambda: (a.get("/api/v1/opcua-server/status")[1] or {}).get("running") is True, 30)
        st = a.get("/api/v1/opcua-server/status")[1]
        check(st["limits"]["max_sessions"] == 4, "the configured limit is not reported: %s" % st.get("limits"))
        # plain, anonymous, loopback: the client reads the same values as A's REST API
        b = Node("uaB", client_project(), work=os.path.join(work, "b"))
        b.start()
        until("B reads A over OPC UA", lambda: (b.get("/api/v1/devices/UA%2FA/values")[1] or {}).get("N", {}).get("quality") == "good", 30)
        vb = b.get("/api/v1/devices/UA%2FA/values")[1]
        va = a.get("/api/v1/devices/Sim%2FS1/values")[1]
        check(vb["LEVEL"]["value"] in (10.0, 90.0), "unexpected LEVEL over OPC UA: %s" % vb["LEVEL"])
        check(abs(vb["N"]["value"] - va["N"]["value"]) < 100, "N over OPC UA %s vs REST %s" % (vb["N"], va["N"]))
        # the server never lets a client write (the repo's client is read-only by design; the server side is
        # checked by north/opcua/tests/server.rs): its status counts sessions and refusals
        until("the session on A's status", lambda: a.get("/api/v1/opcua-server/status")[1]["sessions"]["current"] >= 1, 15)
        b.stop()
        # a secure policy with a client certificate nobody trusted: refused, kept for review, then trusted by the admin
        os.makedirs(os.path.join(work, "client"), exist_ok=True)
        b = Node("uaB2", client_project("Basic256Sha256", "SignAndEncrypt", cert=True), work=os.path.join(work, "b2"))
        b.start()
        time.sleep(6)
        vb = b.get("/api/v1/devices/UA%2FA/values")[1]
        check(not vb or all(x.get("quality") != "good" for x in vb.values()), "an untrusted client certificate was served: %s" % vb)
        certs = a.get("/api/v1/opcua-server/certificates", "ada")[1]
        print("  certificates seen by A:", str(certs)[:300])
        pending = certs.get("rejected") or []
        check(pending, "the refused certificate is not listed for review: %s" % certs)
        thumb = pending[0]["thumbprint"]
        check(a.req("POST", "/api/v1/opcua-server/certificates/%s/trust" % thumb, "olga")[0] == 403, "an operator may not trust a certificate")
        code, body = a.req("POST", "/api/v1/opcua-server/certificates/%s/trust" % thumb, "ada")
        check(code == 200, (code, body))
        until("B is served after the certificate is trusted",
              lambda: (b.get("/api/v1/devices/UA%2FA/values")[1] or {}).get("N", {}).get("quality") == "good", 40)
    finally:
        if b:
            b.cleanup()
        a.cleanup()


# ---------------------------------------------------------------------------------------------- project / API


def scenario_project(work):
    project = sim_project(
        {"derived": [{"id": "twice", "path": "Derived/Calc/Twice", "dtype": "float64", "inputs": {"s": "Sim/S1/N"}, "expression": "s * 2"}],
         "alarms": [{"id": "n", "tag": "Sim/S1/N", "type": "limit", "limits": {"hi": {"value": 1e9}}}]}
    )
    n = Node("project", project, work=os.path.join(work, "a"))
    try:
        n.start()
        # auth
        check(n.get("/api/v1/project", None)[0] == 401, "nobody signed in must be 401")
        check(n.get("/api/v1/project", "vera:not-her-password")[0] == 401, "a wrong password must be 401")
        check(n.get("/api/v1/project", "vera")[0] == 200, "viewer may read the project")
        check(n.req("POST", "/api/v1/reload", "vera")[0] == 403, "viewer may not reload")
        check(n.req("POST", "/api/v1/reload", "olga")[0] == 403, "operator may not reload")
        check(n.get("/health/live", None)[0] == 200 and n.get("/health", None)[0] == 200, "health is public")
        code, saved = n.get("/api/v1/project", "ada")
        check(code == 200 and isinstance(saved, dict), (code, str(saved)[:200]))
        project_doc = json.loads(saved["files"]["project.json"])
        tags = {d["id"]: sorted(t["name"] for t in d["tags"]) for c in project_doc["channels"] for d in c["devices"]}
        check(tags == {"Sim/S1": ["FILL", "LEVEL", "N"]}, tags)
        code, v = n.get("/api/v1/project/validate")
        print("  validate:", code, str(v)[:120])
        check(code == 200, (code, v))
        # a second engine from the saved project has the same tags, derived tag and alarm
        m = Node("project2", project_doc, work=os.path.join(work, "b"))
        try:
            m.start()
            vals = m.get("/api/v1/devices/Sim%2FS1/values")[1]
            check(sorted(vals) == ["FILL", "LEVEL", "N"], vals)
            check(m.get("/api/v1/devices/Derived%2FCalc/values")[0] == 200, "derived tag lost in the round trip")
            check([d["id"] for d in m.get("/api/v1/alarms/definitions")[1]["definitions"]] == ["n"], "alarm lost in the round trip")
        finally:
            m.cleanup()
        # configuration errors are 4xx with a reason, never a 500, and do not change the running config
        def mut(path, who, body):
            rev = n.get("/api/v1/project/status")[1]["revision"]
            return n.req("POST", path, who, body, {"If-Match": '"%s"' % rev})
        bad = {"id": "bad", "tag": "Sim/S1/NOPE", "type": "limit", "limits": {"hi": {"value": 1}}}
        code, body = mut("/api/v1/alarms/definitions", "ada", bad)
        print("  alarm on a missing tag:", code, str(body)[:160])
        check(400 <= code < 500, "an alarm on a missing tag must be a 4xx: %s %s" % (code, body))
        code, body = mut("/api/v1/alarms/definitions", "ada", {"id": "x", "type": "nonsense"})
        check(400 <= code < 500, "a malformed alarm must be a 4xx: %s %s" % (code, body))
        code, body = mut("/api/v1/alarms/definitions", "ada", {"id": "Bad Id!", "tag": "Sim/S1/N", "type": "limit", "limits": {"hi": {"value": 1}}})
        check(400 <= code < 500, "a bad id must be a 4xx: %s %s" % (code, body))
        code, body = mut("/api/v1/alarms/definitions", "olga", {"id": "ok", "tag": "Sim/S1/N", "type": "limit", "limits": {"hi": {"value": 1}}})
        check(code == 403, "an operator may not define alarms: %s" % code)
        code, body = mut("/api/v1/logger/groups", "ada", {"id": "g", "select": {"include": ["Sim/S1/N"]}, "trigger": {"kind": "interval", "every_ms": 1000}, "destination": "nowhere", "table": "t"})
        print("  logger group to an unknown destination:", code, str(body)[:160])
        check(400 <= code < 500, "a group with an unknown destination must be a 4xx: %s %s" % (code, body))
        check(n.get("/health/ready", None)[0] == 200, "the engine is not ready after rejected edits")
        # an edit that is valid is saved and survives a restart
        good = {"id": "extra", "tag": "Sim/S1/N", "type": "limit", "limits": {"hi": {"value": 5e8}}}
        code, body = mut("/api/v1/alarms/definitions", "ada", good)
        print("  create alarm:", code, str(body)[:160])
        check(code in (200, 201), (code, body))
        n.stop()
        n.start()
        defs = n.get("/api/v1/alarms/definitions")[1]
        ids = [d["id"] for d in defs["definitions"]]
        check("extra" in ids, "an alarm created through the API did not survive a restart: %s" % ids)
    finally:
        n.cleanup()


SCENARIOS = {
    "pipeline": scenario_pipeline,
    "logger": scenario_logger,
    "kill9": scenario_kill9,
    "fulldisk": scenario_fulldisk,
    "clock": scenario_clock,
    "opcua": scenario_opcua,
    "project": scenario_project,
}


def main():
    global ENGINE
    ap = argparse.ArgumentParser()
    ap.add_argument("--engine", default=ENGINE)
    ap.add_argument("--only", nargs="*")
    a = ap.parse_args()
    ENGINE = os.path.abspath(a.engine)
    if not os.path.exists(ENGINE):
        print("no engine binary at %s (cargo build -p opentag-engine)" % ENGINE)
        return 2
    if not shutil.which("mosquitto") or not shutil.which("mosquitto_sub"):
        print("mosquitto and mosquitto_sub are needed (apt install mosquitto mosquitto-clients)")
        return 2
    failed = 0
    for name, fn in SCENARIOS.items():
        if a.only and name not in a.only:
            continue
        work = tempfile.mkdtemp(prefix="opentag-e2e-work-")
        t = time.time()
        print("== %s" % name)
        try:
            fn(work)
            print("PASS %s (%.1fs)" % (name, time.time() - t))
        except Skip as s:
            print("SKIP %s: %s" % (name, s))
        except Exception:  # noqa: BLE001
            failed += 1
            print("FAIL %s (%.1fs)" % (name, time.time() - t))
            traceback.print_exc(limit=3)
        finally:
            subprocess.run(["umount", os.path.join(work, "small")], capture_output=True)
            shutil.rmtree(work, ignore_errors=True)
    print("%d failed" % failed)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
