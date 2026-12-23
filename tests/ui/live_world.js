"use strict";
// Shared by the Playwright browser tests (browse_dialogs.js, wizards.js): the world they run against (a Logix simulator, an OPC UA
// server, the engine under test), the pseudo language that checks every string comes from the table, and small helpers.
const fs = require("fs");
const os = require("os");
const path = require("path");
const net = require("net");
const { spawn } = require("child_process");
let playwright;
try { playwright = require("playwright"); } catch (e) { playwright = require("playwright-core"); }
const { chromium } = playwright;

const [engineArg, simArg, shots] = process.argv.slice(2);
const engineBin = engineArg && path.resolve(engineArg), simBin = simArg && path.resolve(simArg);
if (!engineArg || !simArg) { console.error("usage: node <test>.js <opentag-engine> <logix_browse_sim> [screenshot-dir]"); process.exit(2); }
const problems = [];
const children = [];
let tmp = "";
const ADMIN = "t-admin", VIEWER = "t-viewer";

function check(cond, what) {
  if (!cond) throw new Error("check failed: " + what);
  console.log("ok   " + what);
}
function freePort() {
  return new Promise((resolve) => { const s = net.createServer(); s.listen(0, "127.0.0.1", () => { const p = s.address().port; s.close(() => resolve(p)); }); });
}
function spawnLogged(cmd, args, opts, name) {
  const child = spawn(cmd, args, Object.assign({ stdio: ["ignore", "pipe", "pipe"] }, opts));
  child.out = "";
  child.stdout.on("data", (d) => { child.out += d; });
  child.stderr.on("data", (d) => { child.out += d; });
  child.name = name;
  children.push(child);
  return child;
}
async function waitFor(fn, what, ms = 60000) {
  const t0 = Date.now();
  for (;;) {
    try { const v = await fn(); if (v) return v; } catch (e) { /* not yet */ }
    if (Date.now() - t0 > ms) throw new Error("timed out waiting for " + what);
    await new Promise((r) => setTimeout(r, 100));
  }
}
async function http(port, method, urlPath, token, body) {
  const resp = await fetch(`http://127.0.0.1:${port}${urlPath}`, {
    method, headers: Object.assign({ "Content-Type": "application/json" }, token ? { Authorization: "Bearer " + token } : {}),
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await resp.text();
  let json = null;
  try { json = JSON.parse(text); } catch (e) { /* not JSON */ }
  return { status: resp.status, json };
}

function nodeConfig(name, port, devices, extraYaml) {
  const dir = path.join(tmp, name);
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, "node.yaml"),
    `instance: ui-${name}\nlog_level: WARNING\nmqtt: {host: 127.0.0.1, port: 1, client_id: ui-${name}}\nsaf: {path: ${path.join(dir, "saf.sqlite")}}\n` +
    `api:\n  bind: 127.0.0.1\n  port: ${port}\n  audit_log: ${path.join(dir, "audit.jsonl")}\n  tokens:\n    - {name: ada, role: admin, token_env: UI_ADMIN}\n    - {name: vera, role: viewer, token_env: UI_VIEWER}\n` + (extraYaml || ""));
  const dev = (id, driver, host, port, params, tags) => {
    const [channel, nm] = id.split("/");
    return { id, channel, name: nm, driver, host, port, params, scan_ms: 1000, min_scan_ms: 100, timeout_ms: 1500, retries: 0, tags };
  };
  const chans = {};
  for (const d of devices) (chans[d.id.split("/")[0]] = chans[d.id.split("/")[0]] || []).push(dev(d.id, d.driver, d.host, d.port, d.params || {}, d.tags || []));
  fs.writeFileSync(path.join(dir, "project.json"), JSON.stringify({ version: 2, revision: 1, channels: Object.entries(chans).map(([n, ds]) => ({ name: n, devices: ds })) }));
  return dir;
}
function startEngine(name, dir) {
  return spawnLogged(engineBin, ["run", "--config", dir], { cwd: path.join(tmp, name), env: Object.assign({}, process.env, { UI_ADMIN: ADMIN, UI_VIEWER: VIEWER }) }, name);
}

let shooting = false;
function setShooting(on) { shooting = on; }
async function shot(page, name) { if (shots && shooting) await page.screenshot({ path: path.join(shots, name + ".png") }); }
function watch(page, label) {
  page.on("console", (m) => {
    if ((m.type() === "error" || m.type() === "warning") && !/status of 4\d\d|status of 50[29]/.test(m.text())) problems.push(`${label} console ${m.type()}: ${m.text()}`);
  });
  page.on("pageerror", (e) => problems.push(`${label} pageerror: ${e.message}`));
}

// ---- every visible string comes from the table (the pseudo language of tests/ui/browser_smoke.js, trimmed)
const OPEN = "⟦", CLOSE = "⟧";
async function pseudoContext(browser, en) {
  const ctx = await browser.newContext({ viewport: { width: 1360, height: 900 }, locale: "de-DE" });
  const pseudo = {};
  for (const [k, v] of Object.entries(en)) pseudo[k] = OPEN + v + CLOSE;
  const json = (b) => (route) => route.fulfill({ contentType: "application/json", body: JSON.stringify(b) });
  await ctx.route("**/ui/i18n/languages.json", json({ en: "English", de: "Pseudo" }));
  await ctx.route("**/ui/i18n/de.json", json(pseudo));
  return ctx;
}
async function untranslated(page, scope, data) {
  const found = await page.evaluate(([sel, open, close]) => {
    const root = document.querySelector(sel), out = [];
    const shown = (el) => el.checkVisibility({ visibilityProperty: true });
    // the marker depth runs on across text nodes: a string with <code> or <strong> in it (x-rich) is several nodes inside one pair of markers
    const run = { n: 0 };
    const outside = (text, depth) => { const d = depth || { n: 0 }; let rest = ""; for (const ch of text) { if (ch === open) d.n += 1; else if (ch === close) d.n = Math.max(0, d.n - 1); else if (d.n === 0) rest += ch; } return rest; };
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    for (let n = walker.nextNode(); n; n = walker.nextNode()) {
      const el = n.parentElement;
      if (!el || el.closest("script, style, template, option") || !shown(el)) continue;
      const rest = outside(n.data, run);
      if (/[A-Za-z]{2}/.test(rest)) out.push(rest.trim());
    }
    for (const el of root.querySelectorAll("*")) {
      if (!shown(el)) continue;
      for (const a of ["placeholder", "title", "aria-label"]) { const v = el.getAttribute(a); if (v && /[A-Za-z]{2}/.test(outside(v))) out.push(outside(v).trim()); }
    }
    return out;
  }, [scope, OPEN, CLOSE]);
  const known = [...data].filter((s) => /[A-Za-z]{2}/.test(s)).sort((a, b) => b.length - a.length);
  return found.filter((text) => { let rest = text; for (const s of known) if (rest.includes(s)) rest = rest.split(s).join(" "); return /[A-Za-z]{2}/.test(rest.replace(/[A-Za-z_]+…/g, " ")); });
}
async function collectData(page) {
  const data = new Set(["opentag"]);
  const add = (v) => {
    if (typeof v === "string") { data.add(v); v.split(/[/.\[\],;= ]+/).forEach((p) => data.add(p)); }
    else if (Array.isArray(v)) v.forEach(add);
    else if (v && typeof v === "object") for (const [k, x] of Object.entries(v)) { add(k); add(x); }
  };
  await page.route("**/api/v1/**", async (route) => {
    try {
      const resp = await route.fetch();
      try { add(JSON.parse(await resp.text())); } catch (e) { /* not JSON */ }
      await route.fulfill({ response: resp });
    } catch (e) {
      // a page that navigates, reloads or closes with a request in flight leaves nobody to answer it; that is not a failure of the UI.
      // Anything else (the engine refusing the connection, say) is a problem and fails the run through `problems`.
      if (!/has been closed|disposed|already handled|Target page|Failed to find browser context/i.test(String(e && e.message))) problems.push("route " + route.request().url() + ": " + (e && e.message));
    }
  });
  return data;
}

// a fresh directory for the nodes of a world (stopWorld removes it)
function makeTmp() { tmp = fs.mkdtempSync(path.join(os.tmpdir(), "opentag-ui-")); return tmp; }

// ---- the world: a Logix simulator, an OPC UA server, the engine under test (an ab_logix, an opcua_client and a modbus_tcp device)
async function startWorld() {
  makeTmp();
  const sim = spawnLogged(simBin, [], {}, "logix");
  const logixPort = parseInt((await waitFor(() => /listening on 127\.0\.0\.1:(\d+)/.exec(sim.out), "the Logix simulator"))[1], 10);
  const uaApi = await freePort(), uaPort = await freePort();
  const uaDir = nodeConfig("ua", uaApi, [{ id: "Site/PLC", driver: "simulator", host: "sim", port: 0, tags: [
    { name: "Pump.Speed", address: "SINE(60000,0,3000)", dtype: "float32" }, { name: "Pump.Running", address: "SQUARE(4000,0,1)", dtype: "bool" },
    { name: "Pump.Starts", address: "COUNTER", dtype: "int32" }, { name: "Tank.Level", address: "RAMP(30000,0,100)", dtype: "float64" },
    { name: "Tank.Name", address: "K1", dtype: "string" }] }],
    `opcua_server:\n  enabled: true\n  endpoint: opc.tcp://127.0.0.1:${uaPort}/opentag\n  anonymous: true\n  update_ms: 100\n  pki_dir: ${path.join(tmp, "ua-pki")}\n`);
  startEngine("ua", uaDir);
  await waitFor(async () => (await http(uaApi, "GET", "/health/ready")).status === 200, "the OPC UA engine");
  await waitFor(() => new Promise((res) => { const s = net.connect(uaPort, "127.0.0.1", () => { s.destroy(); res(true); }); s.on("error", () => res(false)); }), "the OPC UA port");
  const port = await freePort();
  const dir = nodeConfig("main", port, [
    { id: "Plant/CLX", driver: "ab_logix", host: "127.0.0.1", port: logixPort, tags: [{ name: "Existing", address: "SP", dtype: "int32" }] },
    { id: "Plant/UA", driver: "opcua_client", host: "127.0.0.1", port: uaPort, params: { endpoint: `opc.tcp://127.0.0.1:${uaPort}/opentag`, pki_dir: path.join(tmp, "client-pki") } },
    { id: "Plant/MB", driver: "modbus_tcp", host: "192.0.2.10", port: 502 },
  ]);
  startEngine("main", dir);
  await waitFor(async () => (await http(port, "GET", "/health")).status === 200, "the engine under test");
  const tagCount = async (id) => ((await http(port, "GET", `/api/v1/devices/${id}/tags`, ADMIN)).json.tags || []).length;
  return { port, base: `http://127.0.0.1:${port}`, logixPort, uaPort, dir, tmp, tagCount };
}
// ---- the BACnet world: the testkit's BACnet/IP device (`bacnet_sim`) and the engine under test reading it
async function startBacnetWorld() {
  makeTmp();
  const sim = spawnLogged(simBin, [], {}, "bacnet");
  const simPort = parseInt((await waitFor(() => /listening on 127\.0\.0\.1:(\d+)/.exec(sim.out), "the BACnet simulator"))[1], 10);
  const port = await freePort();
  const dir = nodeConfig("main", port, [{ id: "BMS/AHU1", driver: "bacnet_ip", host: "127.0.0.1", port: simPort, params: { device_instance: 1234 },
    tags: [{ name: "ZoneTemp", address: "AI:1", dtype: "float32" }, { name: "FanRunning", address: "BI:1 COV", dtype: "bool" }] }]);
  startEngine("main", dir);
  await waitFor(async () => (await http(port, "GET", "/health")).status === 200, "the engine under test");
  const tags = async (id) => (await http(port, "GET", `/api/v1/devices/${id}/tags`, ADMIN)).json.tags || [];
  return { port, base: `http://127.0.0.1:${port}`, simPort, dir, tmp, tags };
}
// ---- the SNMP world: the testkit's SNMP agent (`snmp_sim`, community public) and the engine under test reading it
async function startSnmpWorld() {
  makeTmp();
  const sim = spawnLogged(simBin, [], {}, "snmp");
  const simPort = parseInt((await waitFor(() => /listening on 127\.0\.0\.1:(\d+)/.exec(sim.out), "the SNMP simulator"))[1], 10);
  const port = await freePort();
  const dir = nodeConfig("main", port, [{ id: "NET/SW1", driver: "snmp", host: "127.0.0.1", port: simPort, params: {},
    tags: [{ name: "Name", address: "sysName.0", dtype: "string" }, { name: "In1", address: "1.3.6.1.2.1.2.2.1.10.1", dtype: "uint32" }] }]);
  startEngine("main", dir);
  await waitFor(async () => (await http(port, "GET", "/health")).status === 200, "the engine under test");
  const tags = async (id) => (await http(port, "GET", `/api/v1/devices/${id}/tags`, ADMIN)).json.tags || [];
  return { port, base: `http://127.0.0.1:${port}`, simPort, dir, tmp, tags };
}
// ---- the ADS world: the testkit's TwinCAT device (`ads_sim`, NetId 127.0.0.1.1.1, port 851) and the engine under test reading it
async function startAdsWorld() {
  makeTmp();
  const sim = spawnLogged(simBin, [], {}, "ads");
  const simPort = parseInt((await waitFor(() => /listening on 127\.0\.0\.1:(\d+)/.exec(sim.out), "the ADS simulator"))[1], 10);
  const port = await freePort();
  const dir = nodeConfig("main", port, [{ id: "PLC/T1", driver: "ads", host: "127.0.0.1", port: simPort, params: {},
    tags: [{ name: "Temp", address: "MAIN.rTemperature", dtype: "float32" }, { name: "Speed", address: "MAIN.stPump.rSpeed", dtype: "float32" }] }]);
  startEngine("main", dir);
  await waitFor(async () => (await http(port, "GET", "/health")).status === 200, "the engine under test");
  const tags = async (id) => (await http(port, "GET", `/api/v1/devices/${id}/tags`, ADMIN)).json.tags || [];
  return { port, base: `http://127.0.0.1:${port}`, simPort, dir, tmp, tags };
}
// ---- the IEC 104 world: the testkit's station (`iec104_sim`, common addresses 47 and 48) and the engine under test reading it
async function startIec104World() {
  makeTmp();
  const sim = spawnLogged(simBin, [], {}, "iec104");
  const simPort = parseInt((await waitFor(() => /listening on 127\.0\.0\.1:(\d+)/.exec(sim.out), "the IEC 104 simulator"))[1], 10);
  const port = await freePort();
  const dir = nodeConfig("main", port, [{ id: "PLC/T1", driver: "iec104", host: "127.0.0.1", port: simPort,
    params: { common_addresses: [47, 48], t1_s: 5, t2_s: 1 },
    tags: [{ name: "Temp", address: "47.1001", dtype: "float32" }, { name: "Breaker", address: "47.1003.SP", dtype: "bool" }] }]);
  startEngine("main", dir);
  await waitFor(async () => (await http(port, "GET", "/health")).status === 200, "the engine under test");
  const tags = async (id) => (await http(port, "GET", `/api/v1/devices/${id}/tags`, ADMIN)).json.tags || [];
  return { port, base: `http://127.0.0.1:${port}`, simPort, dir, tmp, tags };
}
function stopWorld() {
  for (const c of children.splice(0)) { try { c.kill("SIGKILL"); } catch (e) { /* gone */ } }
  try { fs.rmSync(tmp, { recursive: true, force: true }); } catch (e) { /* busy */ }
}
// a browser context in English, or in the pseudo language (every string of en.json wrapped in markers)
const contexts = [];
async function newContext(browser, pseudo) {
  const en = JSON.parse(fs.readFileSync(path.join(__dirname, "../../engine/ui/i18n/en.json"), "utf8"));
  const ctx = await (pseudo ? pseudoContext(browser, en) : browser.newContext({ viewport: { width: 1360, height: 900 } }));
  // CI keeps what a failed run looked like: a Playwright trace (UI_TRACE_DIR) and a screenshot of every open page
  if (process.env.UI_TRACE_DIR) { try { await ctx.tracing.start({ screenshots: true, snapshots: true }); } catch (e) { /* tracing is optional */ } }
  contexts.push({ ctx, pseudo: !!pseudo });
  return ctx;
}
async function keepFailure() {
  const dir = process.env.UI_TRACE_DIR || shots;
  if (!dir) return;
  fs.mkdirSync(dir, { recursive: true });
  const name = path.basename(process.argv[1] || "ui", ".js");
  let n = 0;
  for (const { ctx, pseudo } of contexts) {
    n += 1;
    for (const [i, page] of ctx.pages().entries()) {
      try { await page.screenshot({ path: path.join(dir, `FAILED-${name}-${pseudo ? "pseudo" : "en"}-${n}-${i}.png`), timeout: 5000 }); } catch (e) { /* page gone */ }
    }
    if (process.env.UI_TRACE_DIR) { try { await ctx.tracing.stop({ path: path.join(dir, `FAILED-${name}-${pseudo ? "pseudo" : "en"}-${n}.trace.zip`) }); } catch (e) { /* not started */ } }
  }
}
async function launch() {
  const opts = { headless: true };
  if (process.env.PW_CHANNEL) opts.channel = process.env.PW_CHANNEL;
  return chromium.launch(opts);
}
async function login(page, base, person = ADMIN) {
  await page.goto(base + "/ui/");
  await page.waitForSelector("#view-login");
  await page.fill("#view-login input[name=token]", person);
  await page.click("#view-login button[type=submit]");
  await waitFor(async () => !page.url().includes("login"), "the login to finish", 15000);
  await page.waitForSelector("#view-dashboard, #view-tree", { state: "attached" });
}
// `translated(scope, what)` asserts that every visible string below `scope` comes from the table (pseudo language only)
function translator(page, data, pseudo) {
  return async (scope, what) => {
    if (!pseudo) return;
    const left = await untranslated(page, scope, data);
    if (left.length) console.log(left.map((t) => `  "${t}"`).join("\n"));
    check(left.length === 0, "every visible string comes from the table: " + what);
  };
}
function cleanup(code) {
  // a failed run first keeps screenshots and traces (what the open pages show now), within 20 s
  const done = code === 0 ? Promise.resolve() : Promise.race([keepFailure(), new Promise((r) => setTimeout(r, 20000))]);
  done.catch(() => {}).then(() => { stopWorld(); process.exit(code); });
}
function dump() { for (const c of children) console.error(`--- ${c.name}\n${c.out.slice(-1500)}`); }

module.exports = { fs, os, path, net, shots, simBin, ADMIN, VIEWER, problems, check, freePort, spawnLogged, waitFor, http, nodeConfig, startEngine, setShooting, shot, watch,
  pseudoContext, untranslated, keepFailure, collectData, makeTmp, startWorld, startBacnetWorld, startSnmpWorld, startAdsWorld, startIec104World, stopWorld, newContext, launch, login, translator, cleanup, dump };
