"use strict";
// Heavy-load run of opentag: engine A (simulator plant, MQTT, OPC UA server, alarms, derived, logger) + engine B (OPC UA
// client of A) + mosquitto, then concurrent REST workers, WebSocket subscribers and Playwright browsers on A's web UI.
// Measures whether data collection (poll cycles, scan overruns, MQTT rate and backlog) holds while the API and the UI are busy,
// and the latency of every endpoint, the WebSocket lag and the time each UI page takes to settle. Results and the numbers of
// 2026-12-19 are in docs/stress-test.md ("API and UI under load"); D-655 to D-657.
//
//   node tests/stress/load_ui.js <opentag-engine> <out-dir> [--plant-devices 2000] [--tags 100] [--fast-devices 20]
//        [--http 64] [--ws 100] [--browsers 4] [--secs 90] [--ua-devices 10] [--exclude <regex of endpoints>] [--mosquitto <path>]
//
// Needs Node.js 22 (fetch, WebSocket), `playwright` with Chromium, and mosquitto. <out-dir>/report.json has the results,
// <out-dir>/shots a screenshot of each page, <out-dir>/*.log the engines' and the broker's output. Nothing talks to a PLC.
const fs = require("fs"), path = require("path"), net = require("net"), os = require("os");
const { spawn, execFileSync } = require("child_process");
const { chromium } = require("playwright");
const { PASSWORD, writeAccounts } = require("../ui/accounts.js");

const argv = process.argv.slice(2);
const engine = path.resolve(argv[0]), OUT = path.resolve(argv[1]);
const opt = (k, d) => { const i = argv.indexOf("--" + k); return i >= 0 ? Number(argv[i + 1]) : d; };
const PLANT = opt("plant-devices", 2000), TAGS = opt("tags", 100), HTTPW = opt("http", 64), WSN = opt("ws", 100),
  BROWSERS = opt("browsers", 4), SECS = opt("secs", 90), FAST = opt("fast-devices", 20), UA_DEV = opt("ua-devices", 10);
const MOSQUITTO = (() => { const i = argv.indexOf("--mosquitto"); return i >= 0 ? argv[i + 1] : "mosquitto"; })();
const ADMIN = "ada", VIEWER = "vera";
fs.mkdirSync(path.join(OUT, "shots"), { recursive: true });
const work = fs.mkdtempSync(path.join(os.tmpdir(), "ocload-"));
const children = [];
const log = (...a) => { const s = `[${new Date().toISOString().slice(11, 19)}] ` + a.join(" "); console.log(s); fs.appendFileSync(path.join(OUT, "run.log"), s + "\n"); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const freePort = () => new Promise((r) => { const s = net.createServer(); s.listen(0, "127.0.0.1", () => { const p = s.address().port; s.close(() => r(p)); }); });
function run(cmd, args, name) {
  const f = fs.openSync(path.join(OUT, name + ".log"), "w");
  const c = spawn(cmd, args, { stdio: ["ignore", f, f] });
  c.name = name; children.push(c);
  c.on("exit", (code, sig) => { c.exited = { code, sig }; if (!stopping) log(`!! ${name} exited code=${code} sig=${sig}`); });
  return c;
}
let stopping = false;
function cleanup() { stopping = true; for (const c of children) try { c.kill("SIGTERM"); } catch (e) {} }
process.on("exit", cleanup);
process.on("SIGINT", () => { cleanup(); process.exit(1); });

// everybody signs in once at each engine
const sessions = {};
async function sessionOf(who, port) {
  const key = `${who}:${port}`;
  if (!sessions[key]) {
    const r = await fetch(`http://127.0.0.1:${port}/api/v1/login`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name: who, password: PASSWORD }) });
    if (!r.ok) throw new Error(`${who} cannot sign in: ${r.status}`);
    sessions[key] = (await r.json()).session;
  }
  return sessions[key];
}
async function api(port, method, p, body, who = ADMIN, extra) {
  const session = await sessionOf(who, port);
  const t = performance.now();
  const r = await fetch(`http://127.0.0.1:${port}${p}`, { method, headers: Object.assign({ "X-OpenTag-Session": session, "Content-Type": "application/json" }, extra || {}), body: body === undefined ? undefined : JSON.stringify(body) });
  const buf = await r.arrayBuffer();
  let json = null; try { json = JSON.parse(Buffer.from(buf).toString()); } catch (e) {}
  return { status: r.status, json, bytes: buf.byteLength, ms: performance.now() - t, headers: r.headers };
}
async function until(what, fn, ms = 120000) {
  const t0 = Date.now();
  for (;;) { try { const v = await fn(); if (v) return v; } catch (e) {} if (Date.now() - t0 > ms) throw new Error("timeout: " + what); await sleep(250); }
}
function procStat(pid) {
  try {
    const s = fs.readFileSync(`/proc/${pid}/stat`, "utf8").split(") ")[1].split(" ");
    const rss = Number(fs.readFileSync(`/proc/${pid}/status`, "utf8").match(/VmRSS:\s+(\d+)/)[1]) / 1024;
    const threads = Number(s[17]);
    return { cpu: (Number(s[11]) + Number(s[12])) / 100, rss, threads };
  } catch (e) { return null; }
}
async function metrics(port) {
  const r = await fetch(`http://127.0.0.1:${port}/metrics`);
  const out = {};
  for (const line of (await r.text()).split("\n")) {
    const m = line.match(/^([a-zA-Z_:][\w:]*)(\{[^}]*\})?\s+(\S+)$/);
    if (m) (out[m[1]] = out[m[1]] || []).push([m[2] || "", Number(m[3])]);
  }
  return out;
}
const tot = (m, n, f) => (m[n] || []).filter(([l]) => !f || l.includes(f)).reduce((a, [, v]) => a + v, 0);
function pct(a, p) { if (!a.length) return null; const s = [...a].sort((x, y) => x - y); return s[Math.min(s.length - 1, Math.floor(p * s.length))]; }

// ------------------------------------------------------------------------------------------------ configs
function plantProject() {
  const devs = [];
  for (let i = 0; i < PLANT; i++) {
    const id = `D${String(i).padStart(4, "0")}`;
    devs.push({ id: `Plant/${id}`, channel: "Plant", name: id, driver: "simulator", host: "sim", port: 0, scan_ms: 1000, min_scan_ms: 100,
      timeout_ms: 5000, retries: 1, publish: { sub_device_id: id, mode: "interval", interval_ms: 1000 },
      tags: Array.from({ length: TAGS }, (_, t) => ({ name: `T${t}`, address: t % 2 ? "RAMP(30000, 0, 100)" : `SINE(${20000 + (i % 40) * 1000}, 20, 95)`, dtype: "float32" })) });
  }
  const fast = [];
  for (let i = 0; i < FAST; i++) {
    const id = `F${String(i).padStart(3, "0")}`;
    fast.push({ id: `Fast/${id}`, channel: "Fast", name: id, driver: "simulator", host: "sim", port: 0, scan_ms: 100, min_scan_ms: 100,
      timeout_ms: 2000, retries: 0, publish: { sub_device_id: id, mode: "interval", interval_ms: 1000 },
      tags: Array.from({ length: 200 }, (_, t) => ({ name: `V${t}`, address: t % 3 === 0 ? "RANDOM(0, 100)" : `SINE(${5000 + t * 37}, 0, 100)`, dtype: "float64" })) });
  }
  const derived = Array.from({ length: 50 }, (_, i) => ({ id: `calc${i}`, path: `Derived/Calc/X${i}`, dtype: "float64",
    inputs: { a: `Fast/F${String(i % FAST).padStart(3, "0")}/V1`, b: `Plant/D${String(i).padStart(4, "0")}/T0` }, expression: "a + b" }));
  const alarms = Array.from({ length: Math.min(300, PLANT) }, (_, i) => ({ id: `al${i}`, tag: `Plant/D${String(i).padStart(4, "0")}/T0`, type: "limit",
    limits: { hi: { value: 85, message: `D${i} high` }, lo: { value: 25 } }, deadband: 1 }));
  alarms.push(...Array.from({ length: 20 }, (_, i) => ({ id: `dx${i}`, tag: `Derived/Calc/X${i}`, type: "limit", limits: { hi: { value: 170 } } })));
  const log_groups = [
    { id: "fast-1s", select: { include: ["Fast/F000/*", "Fast/F001/*"] }, trigger: { kind: "interval", every_ms: 1000 }, destination: "db", table: "fast" },
    { id: "plant-5s", select: { include: Array.from({ length: 50 }, (_, i) => `Plant/D${String(i).padStart(4, "0")}/*`) }, trigger: { kind: "interval", every_ms: 5000 }, destination: "db", table: "plant" },
  ];
  return { version: 2, revision: 1, name: "load", title: "Load test",
    channels: [{ name: "Plant", devices: devs }, { name: "Fast", devices: fast }], derived, alarms, log_groups };
}
function uaClientProject(uaPort) {
  const devs = [];
  for (let i = 0; i < UA_DEV; i++) {
    const src = `D${String(i).padStart(4, "0")}`;
    devs.push({ id: `UA/${src}`, channel: "UA", name: src, driver: "opcua_client", host: "127.0.0.1", port: uaPort, scan_ms: 500, min_scan_ms: 100,
      timeout_ms: 5000, retries: 1, params: { endpoint: `opc.tcp://127.0.0.1:${uaPort}/opentag`, security_policy: "None", message_mode: "None" },
      tags: Array.from({ length: TAGS }, (_, t) => ({ name: `T${t}`, address: `ns=2;s=Plant.${src}.T${t}`, dtype: "float32" })) });
  }
  return { version: 2, revision: 1, name: "ua-client", channels: [{ name: "UA", devices: devs }] };
}
function nodeYaml(dir, name, apiPort, mqttPort, extra) {
  return `instance: ${name}\nlog_level: WARNING\nmqtt: {host: 127.0.0.1, port: ${mqttPort}, client_id: ${name}}\nsaf: {path: ${dir}/saf.sqlite}\n` +
    `api:\n  bind: 127.0.0.1\n  port: ${apiPort}\n  audit_log: ${dir}/audit.jsonl\n` + (extra || "");
}

// ------------------------------------------------------------------------------------------------ load generators
const ENDPOINTS = [
  [10, () => "/api/v1/status"], [6, () => "/api/v1/devices"], [20, () => `/api/v1/devices/${rdev()}/values`],
  [10, () => `/api/v1/devices/${rdev()}/status`], [4, () => `/api/v1/devices/${rdev()}/tags`], [6, () => "/api/v1/alarms"],
  [2, () => "/api/v1/alarms/history"], [3, () => "/api/v1/system/tags"], [4, () => "/metrics"], [3, () => "/api/v1/opcua-server/status"],
  [3, () => "/api/v1/logger/status"], [3, () => "/api/v1/outboxes"], [3, () => "/api/v1/derived"], [2, () => "/api/v1/connections"],
  [2, () => "/api/v1/events"], [1, () => "/api/v1/audit"], [2, () => "/api/v1/channels"], [2, () => "/api/v1/alarms/definitions"],
  [1, () => "/api/v1/project/status"], [1, () => "/api/v1/north-servers"], [1, () => "/api/v1/streams/_status"], [0.3, () => "/api/v1/project"],
];
const rdev = () => Math.random() < 0.1 ? `Fast/F${String(Math.floor(Math.random() * FAST)).padStart(3, "0")}` : `Plant/D${String(Math.floor(Math.random() * PLANT)).padStart(4, "0")}`;
const EXCL = (() => { const i = argv.indexOf("--exclude"); return i >= 0 ? new RegExp(argv[i + 1]) : null; })();
if (EXCL) for (let i = ENDPOINTS.length - 1; i >= 0; i--) if (EXCL.test(ENDPOINTS[i][1]().replace(/Plant\/D\d+|Fast\/F\d+/, "{id}"))) ENDPOINTS.splice(i, 1);
const WSUM = ENDPOINTS.reduce((a, [w]) => a + w, 0);
function pick() { let r = Math.random() * WSUM; for (const [w, f] of ENDPOINTS) { r -= w; if (r <= 0) return f(); } return ENDPOINTS[0][1](); }
const keyOf = (p) => p.replace(/(Plant\/D\d+|Fast\/F\d+)/, "{id}").replace(/%2F/g, "/");

async function httpLoad(port, until_, stats) {
  async function worker(w) {
    while (Date.now() < until_) {
      const p = pick(), k = keyOf(p);
      const s = stats[k] = stats[k] || { n: 0, err: 0, codes: {}, ms: [], bytes: 0 };
      try {
        const r = await api(port, "GET", p.replace(/(Plant|Fast)\//, "$1%2F"), undefined, w % 4 === 0 ? VIEWER : ADMIN);
        s.n++; s.codes[r.status] = (s.codes[r.status] || 0) + 1; s.ms.push(r.ms); s.bytes += r.bytes;
        if (r.status >= 400) { s.err++; if (!s.sample) s.sample = `${r.status} ${p} ${JSON.stringify(r.json).slice(0, 200)}`; }
      } catch (e) { s.n++; s.err++; s.codes.exc = (s.codes.exc || 0) + 1; if (!s.sample) s.sample = String(e.cause || e).slice(0, 200); }
    }
  }
  await Promise.all(Array.from({ length: HTTPW }, (_, i) => worker(i)));
}

async function wsLoad(port, until_, ws) {
  const session = await sessionOf(VIEWER, port);
  return Promise.all(Array.from({ length: WSN }, (_, i) => new Promise((resolve) => {
    const sock = new WebSocket(`ws://127.0.0.1:${port}/api/v1/ws`, ["opentag.v1", "opentag.session." + session]);
    const devices = Array.from({ length: 20 }, rdev);
    sock.onopen = () => { ws.open++; sock.send(JSON.stringify({ subscribe: { devices } })); };
    sock.onmessage = (ev) => {
      ws.msgs++; ws.bytes += ev.data.length;
      try {
        const m = JSON.parse(ev.data); ws.types[m.type] = (ws.types[m.type] || 0) + 1;
        if (m.type === "changes" && m.changes && m.changes[0] && m.changes[0].source_ts) {
          const age = Date.now() - Date.parse(m.changes[0].source_ts); if (age >= 0 && age < 600000) ws.lag.push(age);
        }
        if (m.type === "error") ws.errors.push(m.detail);
      } catch (e) { ws.bad++; }
    };
    sock.onerror = (e) => { ws.err++; };
    sock.onclose = (e) => { if (Date.now() < until_ - 500) ws.early.push(`${e.code} ${e.reason}`); resolve(); };
    setTimeout(() => { try { sock.close(); } catch (e) {} resolve(); }, until_ - Date.now());
  })));
}

const ROUTES = ["#/dashboard", "#/tree", "#/tree/ch/Plant", "#/tree/dev/Plant/D0007", "#/tree/dev/Fast/F003", "#/quick", "#/alarms", "#/alarms/definitions",
  "#/alarms/history", "#/config", "#/logger", "#/logger/status", "#/logger/mapping", "#/north", "#/streams", "#/opcua", "#/opcua/clients",
  "#/opcua/security", "#/audit", "#/check", "#/import"];
async function browserLoad(browser, port, until_, ui, idx) {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  await ctx.addInitScript((s) => sessionStorage.setItem("opentag.session", s), await sessionOf(ADMIN, port));
  const page = await ctx.newPage();
  page.on("console", (m) => { if (m.type() === "error") ui.console.push(`[b${idx}] ${page.url().split("#")[1] || ""} ${m.text().slice(0, 250)}`); });
  page.on("pageerror", (e) => ui.pageerr.push(`[b${idx}] ${page.url().split("#")[1] || ""} ${e.message.slice(0, 250)}`));
  page.on("requestfailed", (r) => { if (!/ERR_ABORTED/.test(r.failure() && r.failure().errorText)) ui.reqfail.push(`[b${idx}] ${r.url()} ${r.failure() && r.failure().errorText}`); });
  page.on("response", (r) => { if (r.status() >= 500) ui.http5xx.push(`[b${idx}] ${r.status()} ${r.url()}`); else if (r.status() >= 400) (ui.http4xx = ui.http4xx || {})[`${r.status()} ${r.request().method()} ${new URL(r.url()).pathname}`] = ((ui.http4xx || {})[`${r.status()} ${r.request().method()} ${new URL(r.url()).pathname}`] || 0) + 1; });
  let first = true, pass = 0;
  while (Date.now() < until_) {
    for (const r of ROUTES) {
      if (Date.now() >= until_) break;
      const t = performance.now();
      try {
        if (first) { await page.goto(`http://127.0.0.1:${port}/ui/${r}`, { waitUntil: "load", timeout: 60000 }); first = false; }
        else await page.evaluate((h) => { location.hash = h; }, r);
        await page.waitForLoadState("networkidle", { timeout: 15000 }).catch(() => { (ui.noidle[r] = (ui.noidle[r] || 0) + 1); });
        await page.waitForTimeout(150);
        const ms = performance.now() - t;
        (ui.routes[r] = ui.routes[r] || []).push(ms);
        const txt = await page.evaluate(() => document.body.innerText);
        const m = txt.match(/(error|failed|could not|cannot|unavailable)[^\n]{0,120}/i);
        if (m) { const k = `${r}: ${m[0]}`; ui.texts[k] = (ui.texts[k] || 0) + 1; }
        if (idx === 0 && pass === 0) await page.screenshot({ path: path.join(OUT, "shots", r.replace(/[#/]+/g, "_").replace(/^_/, "") + ".png"), fullPage: false });
      } catch (e) { ui.fail.push(`[b${idx}] ${r}: ${String(e.message).split("\n")[0]}`); }
    }
    pass++;
  }
  ui.passes += pass;
  await ctx.close();
}

// ------------------------------------------------------------------------------------------------ main
(async () => {
  const report = { config: { PLANT, TAGS, FAST, HTTPW, WSN, BROWSERS, SECS, UA_DEV, plant_tags: PLANT * TAGS, fast_tags: FAST * 200 } };
  const [mq, apiA, apiB, ua] = [await freePort(), await freePort(), await freePort(), await freePort()];
  fs.mkdirSync(`${work}/mq`); fs.writeFileSync(`${work}/mq/m.conf`, `listener ${mq} 127.0.0.1\nallow_anonymous true\nmax_queued_messages 100000\nmax_inflight_messages 0\npersistence false\n`);
  run(MOSQUITTO, ["-c", `${work}/mq/m.conf`], "mosquitto");
  const A = `${work}/a`, B = `${work}/b`; fs.mkdirSync(A); fs.mkdirSync(B);
  fs.writeFileSync(`${A}/project.json`, JSON.stringify(plantProject()));
  fs.writeFileSync(`${A}/node.yaml`, nodeYaml(A, "loadA", apiA, mq,
    `opcua_server:\n  enabled: true\n  endpoint: opc.tcp://127.0.0.1:${ua}/opentag\n  anonymous: true\n  security_policies: [None]\n  pki_dir: ${A}/pki\n  max_sessions: 50\n` +
    `logger:\n  outbox_dir: ${A}/logout\n  destinations:\n    db: {type: sqlite, path: ${A}/log.sqlite}\n`));
  fs.writeFileSync(`${B}/project.json`, JSON.stringify(uaClientProject(ua)));
  fs.writeFileSync(`${B}/node.yaml`, nodeYaml(B, "loadB", apiB, mq, ""));
  report.project_mb = +(fs.statSync(`${A}/project.json`).size / 1e6).toFixed(1);
  for (const dir of [A, B]) writeAccounts(dir, { [ADMIN]: "admin", [VIEWER]: "viewer" });
  for (const [d, n] of [[A, "A"], [B, "B"]]) {
    try { execFileSync(engine, ["check", "--config", d], { stdio: "pipe" }); log(`check ${n}: ok`); }
    catch (e) { log(`check ${n} FAILED:\n` + (e.stdout || "") + (e.stderr || "")); report[`check_${n}`] = String(e.stdout || "") + String(e.stderr || ""); }
  }
  const t0 = Date.now();
  const eA = run(engine, ["run", "--config", A], "engineA");
  await until("A api", async () => (await api(apiA, "GET", "/api/v1/status")).status === 200, 180000);
  report.api_up_s = (Date.now() - t0) / 1000;
  await until("A tags good", async () => { const m = await metrics(apiA); return tot(m, "poll_cycle_seconds_count") >= PLANT + FAST; }, 180000);
  report.first_scan_s = (Date.now() - t0) / 1000;
  log(`A up in ${report.api_up_s}s, first scan in ${report.first_scan_s}s, project ${report.project_mb} MB`);
  await until("A serves OPC UA", async () => (await api(apiA, "GET", "/api/v1/opcua-server/status")).json.running === true, 60000).catch((e) => log("OPC UA not running: " + e.message));
  const eB = run(engine, ["run", "--config", B], "engineB");
  await until("B api", async () => (await api(apiB, "GET", "/api/v1/status")).status === 200, 60000);

  // samples over the whole run
  const samples = [];
  let lastCpu = null;
  const sampler = setInterval(async () => {
    const t = Date.now(), pa = procStat(eA.pid), pb = procStat(eB.pid), pm = procStat(children[0].pid);
    try {
      const m = await metrics(apiA);
      samples.push({ t, pa, pb, pm, cycles: tot(m, "poll_cycle_seconds_count"), overruns: tot(m, "poll_overrun_total"), failed: tot(m, "poll_failed_reads_total"),
        mqtt: tot(m, "mqtt_published_total"), backlog: tot(m, "north_backlog_messages", 'agent="mqtt"'), allbacklog: tot(m, "north_backlog_messages") });
    } catch (e) { samples.push({ t, pa, pb, pm, metricsErr: String(e.cause || e) }); }
  }, 2000);

  // phase 1: baseline
  log("phase 1: baseline 30 s (no clients)");
  await sleep(30000);
  report.idle_probe = {};
  for (const [, f] of ENDPOINTS.concat([[0, () => "/api/v1/project/revisions"], [0, () => "/api/v1/devices/Plant%2FD0001"]])) {
    const p = f().replace(/(Plant|Fast)\//, "$1%2F"), k = keyOf(p.replace(/%2F/, "/")), ms = [];
    for (let i = 0; i < 3; i++) { const r = await api(apiA, "GET", p); ms.push(Math.round(r.ms)); report.idle_probe[k] = { ms, KB: Math.round(r.bytes / 1024), status: r.status }; }
  }
  log("idle probe: " + JSON.stringify(report.idle_probe));
  await sleep(5000);
  // phase 2: load
  log(`phase 2: ${SECS}s of ${HTTPW} HTTP workers, ${WSN} WebSockets, ${BROWSERS} browsers`);
  const stats = {}, ws = { open: 0, msgs: 0, bytes: 0, types: {}, lag: [], err: 0, early: [], errors: [], bad: 0 };
  const ui = { routes: {}, console: [], pageerr: [], reqfail: [], http5xx: [], fail: [], texts: {}, noidle: {}, passes: 0 };
  const browser = await chromium.launch();
  const loadStart = samples.length, end = Date.now() + SECS * 1000;
  // phase 3 runs inside phase 2: config edits under load (admin)
  const edits = [];
  const editer = (async () => {
    await sleep(20000);
    for (let i = 0; i < 5 && Date.now() < end - 10000; i++) {
      const dev = `Plant%2FD${String(100 + i).padStart(4, "0")}`;
      const p = await api(apiA, "GET", "/api/v1/project/status");
      const rev = p.json && String(p.json.revision ?? p.json.project_revision ?? p.json.etag);
      const t = performance.now();
      const r = await api(apiA, "POST", `/api/v1/devices/${dev}/tags`, { name: `NEW${i}`, address: "RAMP(1000,0,10)", dtype: "float32" }, ADMIN, { "If-Match": rev });
      edits.push({ op: "add tag", status: r.status, ms: Math.round(r.ms), rev, body: r.status >= 300 ? JSON.stringify(r.json).slice(0, 300) : undefined });
      await sleep(5000);
    }
  })();
  await Promise.all([httpLoad(apiA, end, stats), wsLoad(apiA, end, ws),
    ...Array.from({ length: BROWSERS }, (_, i) => browserLoad(browser, apiA, end, ui, i)), editer]);
  const loadEnd = samples.length;
  await browser.close();
  log("phase 4: cool-down 15 s");
  await sleep(15000);
  clearInterval(sampler);

  // B's view
  const bvals = await api(apiB, "GET", "/api/v1/devices/UA%2FD0000/values");
  const bstat = await api(apiB, "GET", "/api/v1/devices/UA%2FD0000/status");
  const mB = await metrics(apiB);
  report.engineB = { values_status: bvals.status, good: bvals.json && Object.values(bvals.json).filter((v) => /good/i.test(v.quality || "")).length, total: bvals.json && Object.keys(bvals.json).length,
    sample: JSON.stringify(bvals.json).slice(0, 300), status: JSON.stringify(bstat.json).slice(0, 300), overruns: tot(mB, "poll_overrun_total"), failed: tot(mB, "poll_failed_reads_total") };
  const alarmsNow = await api(apiA, "GET", "/api/v1/alarms");
  report.alarms_raw = JSON.stringify(alarmsNow.json).slice(0, 400);
  report.alarms_active = Array.isArray(alarmsNow.json) ? alarmsNow.json.length : (alarmsNow.json && (alarmsNow.json.alarms || alarmsNow.json.active || []).length);
  report.logger = (await api(apiA, "GET", "/api/v1/logger/status")).json;
  report.opcua = (await api(apiA, "GET", "/api/v1/opcua-server/status")).json;
  try { report.sqlite_rows = execFileSync("python3", ["-c", `import sqlite3;c=sqlite3.connect('file:${A}/log.sqlite?mode=ro',uri=True);print({t:c.execute('select count(*) from '+t).fetchone()[0] for t in ('fast','plant')})`]).toString().trim(); } catch (e) { report.sqlite_rows = String(e.stderr || e).slice(0, 300); }

  // summarise
  const win = (a, b) => {
    const s = samples.slice(a, b).filter((x) => x.pa && x.cycles !== undefined); if (s.length < 2) return null;
    const f = s[0], l = s[s.length - 1], dt = (l.t - f.t) / 1000;
    return { secs: dt, cpuA: +((l.pa.cpu - f.pa.cpu) / dt).toFixed(2), rssA_max: Math.round(Math.max(...s.map((x) => x.pa.rss))),
      cpuB: l.pb && f.pb ? +((l.pb.cpu - f.pb.cpu) / dt).toFixed(2) : null, rssB_max: l.pb ? Math.round(Math.max(...s.filter((x) => x.pb).map((x) => x.pb.rss))) : null,
      cpuMosq: l.pm && f.pm ? +((l.pm.cpu - f.pm.cpu) / dt).toFixed(2) : null, threadsA: l.pa.threads,
      cycles_per_s: +((l.cycles - f.cycles) / dt).toFixed(1), expected_cycles_per_s: PLANT + FAST * 10, overruns: l.overruns - f.overruns, failed_reads: l.failed - f.failed,
      mqtt_per_s: +((l.mqtt - f.mqtt) / dt).toFixed(1), mqtt_backlog_start: f.backlog, mqtt_backlog_end: l.backlog, all_backlog_end: l.allbacklog };
  };
  report.baseline = win(Math.max(0, loadStart - 15), loadStart);
  report.under_load = win(loadStart, loadEnd);
  report.cooldown = win(loadEnd, samples.length);
  report.metrics_errors = samples.filter((s) => s.metricsErr).map((s) => s.metricsErr).slice(0, 5);
  report.http = {};
  let tn = 0, te = 0;
  for (const [k, s] of Object.entries(stats).sort((a, b) => pct(b[1].ms, 0.99) - pct(a[1].ms, 0.99))) {
    tn += s.n; te += s.err;
    report.http[k] = { n: s.n, err: s.err, codes: s.codes, p50: Math.round(pct(s.ms, 0.5)), p95: Math.round(pct(s.ms, 0.95)), p99: Math.round(pct(s.ms, 0.99)), max: Math.round(s.ms.reduce((a, b) => Math.max(a, b), 0)), avgKB: Math.round(s.bytes / s.n / 1024), sample: s.sample };
  }
  report.http_total = { requests: tn, errors: te, rps: Math.round(tn / SECS) };
  report.ws = { open: ws.open, of: WSN, msgs: ws.msgs, msgs_per_s: Math.round(ws.msgs / SECS), MB: +(ws.bytes / 1e6).toFixed(1), types: ws.types, errors: ws.err, closed_early: ws.early.slice(0, 10), closed_early_n: ws.early.length,
    proto_errors: ws.errors.slice(0, 5), lag_ms: { p50: pct(ws.lag, 0.5), p95: pct(ws.lag, 0.95), p99: pct(ws.lag, 0.99), max: ws.lag.reduce((a, b) => Math.max(a, b), 0) } };
  report.ui = { passes: ui.passes, routes: Object.fromEntries(Object.entries(ui.routes).map(([r, a]) => [r, { n: a.length, p50: Math.round(pct(a, 0.5)), p95: Math.round(pct(a, 0.95)), max: Math.round(a.reduce((x, y) => Math.max(x, y), 0)) }])),
    noidle: ui.noidle, console_errors: [...new Set(ui.console)].slice(0, 40), console_n: ui.console.length, pageerrors: [...new Set(ui.pageerr)].slice(0, 20), reqfail: [...new Set(ui.reqfail)].slice(0, 20), http5xx: [...new Set(ui.http5xx)].slice(0, 20), http4xx: ui.http4xx || {}, nav_fail: ui.fail.slice(0, 20), suspicious_text: ui.texts };
  report.config_edits = edits;
  report.engine_alive = { A: !eA.exited, B: !eB.exited };
  report.engineA_log_tail = fs.readFileSync(path.join(OUT, "engineA.log"), "utf8").split("\n").filter((l) => /ERROR|WARN|panic/i.test(l)).slice(-30);
  report.engineB_log_tail = fs.readFileSync(path.join(OUT, "engineB.log"), "utf8").split("\n").filter((l) => /ERROR|WARN|panic/i.test(l)).slice(-15);
  report.samples = samples.map((s) => ({ t: s.t, cpuA: s.pa && s.pa.cpu, rssA: s.pa && Math.round(s.pa.rss), overruns: s.overruns, backlog: s.backlog, mqtt: s.mqtt, cycles: s.cycles }));
  fs.writeFileSync(path.join(OUT, "report.json"), JSON.stringify(report, null, 1));
  log("done: " + path.join(OUT, "report.json"));
  cleanup();
  await sleep(500);
  process.exit(0);
})().catch((e) => { log("FATAL " + (e.stack || e)); cleanup(); process.exit(1); });
