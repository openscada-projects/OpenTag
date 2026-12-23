// Runs the user interface checklist (checklist.yaml, D-736) in a real browser against a real engine and a simulated PLC:
//   NODE_PATH=<dir with playwright and yaml> node tests/ui/checklist.js <opentag-engine> <modbus_slave> [out-dir]
// checklist.yaml says what is checked and explains its steps; this file only knows how to do a step. Every check has a page of
// its own, and a check that fails does not stop the ones after it. CHECK="words" runs just the checks with these words in
// their area or name. <out-dir> gets report.md (what passed, what failed and why) and a picture of each page at the end of its check.
"use strict";
const w = require("./live_world.js");
const { fs, path, waitFor, http, person, PASSWORD, spawnLogged, watch, problems } = w;
let yaml;
try { yaml = require("yaml"); } catch (e) { console.error("checklist.js needs the npm package yaml: npm install yaml"); process.exit(2); }

const WAIT = 10000;        // how long a step waits for what it expects, ms
const out = w.shots;
const list = yaml.parse(fs.readFileSync(path.join(__dirname, "checklist.yaml"), "utf8"), { merge: true });
const world = { ports: {}, dirs: {}, engines: {}, seen: { password: PASSWORD } };

// ---------------------------------------------------------------------------------------------- the plant of the checklist

// ${name} in checklist.yaml: a port or folder of this run, or a value that a step has kept
function fillIn(value) {
  if (typeof value === "string") {
    return value.replace(/\$\{(\w+)\}/g, (_, k) => {
      const v = world.seen[k] !== undefined ? world.seen[k] : world.ports[k];
      if (v === undefined) throw new Error("nothing is called ${" + k + "}");
      return v;
    });
  }
  if (Array.isArray(value)) return value.map(fillIn);
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, fillIn(v)]));
  return value;
}

function deviceOf(channel, name, conf) {
  const { tags, ...rest } = fillIn(conf);
  if (rest.port !== undefined) rest.port = Number(rest.port);
  const rows = Object.entries(tags || {}).map(([tag, t]) => Object.assign({ name: tag }, t));
  return Object.assign({ id: `${channel}/${name}`, channel, name, tags: rows }, rest);
}

async function startNode(name) {
  const conf = list.nodes[name], dir = path.join(world.tmp, name);
  if (!world.dirs[name]) {
    fs.mkdirSync(dir, { recursive: true });
    world.ports[name] = await w.freePort();
    const channels = Object.entries(conf.channels || {}).map(([ch, devices]) => ({
      name: ch, devices: Object.entries(devices).map(([d, c]) => deviceOf(ch, d, c)),
    }));
    fs.writeFileSync(path.join(dir, "project.json"), JSON.stringify({ version: 2, revision: 1, channels }, null, 1));
    if (conf.people) w.writeAccounts(dir, conf.people);
    const api = { bind: "127.0.0.1", port: world.ports[name], audit_log: path.join(dir, "audit.jsonl") };
    const node = Object.assign({ instance: name, log_level: "WARNING", mqtt: { host: "127.0.0.1", port: 1, client_id: name }, saf: { path: path.join(dir, "saf.sqlite") }, api }, fillIn(conf.settings || {}));
    fs.writeFileSync(path.join(dir, "node.yaml"), yaml.stringify(node));
    world.dirs[name] = dir;
  }
  world.engines[name] = spawnLogged(path.resolve(process.argv[2]), ["run", "--config", dir], { cwd: dir }, name);
  const child = world.engines[name];
  const up = await waitFor(async () => child.exitCode !== null || (await http(world.ports[name], "GET", "/health")).status === 200, "the engine " + name);
  if (!up || child.exitCode !== null) throw new Error(`the engine ${name} ended: ${child.out}`);
}

async function stopNode(name) {
  const child = world.engines[name];
  const gone = new Promise((r) => child.on("exit", r));
  child.kill("SIGTERM");
  await gone;
}

async function startPlant() {
  world.tmp = w.makeTmp();
  const plc = spawnLogged(w.simBin, [], {}, "plc");
  world.ports.plc = (await waitFor(() => /listening on 127\.0\.0\.1:(\d+)/.exec(plc.out), "the simulated PLC"))[1];
  world.ports.closed = await w.freePort();          // nothing listens here
  world.ports.opcua = await w.freePort();
  world.ports.folder = world.tmp;                    // a place for what the engines write
  for (const name of Object.keys(list.nodes)) await startNode(name);
}

// ---------------------------------------------------------------------------------------------- finding things on the page

const isCss = (t) => /^[#.[]/.test(t) || /^(input|select|textarea|button|table|tr|td|a|h1|h2)[[.#:]/.test(t);
const exact = (text) => new RegExp("^\\s*" + text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&").replace(/\s+/g, "\\s+") + "\\s*$");

// what a step names: a CSS selector, the words on a button, link or tab, or {in: selector, text: words}. Words are looked for in the
// open dialog first, since that is what a person can reach.
async function target(page, t) {
  if (typeof t === "object") return page.locator(t.in).filter({ visible: true }).filter({ hasText: t.text }).first();
  if (isCss(t)) return page.locator(t).filter({ visible: true }).first();
  const things = "button, a, summary, label, [role=tab], [role=menuitem]";
  const all = (root) => root.locator(things).filter({ visible: true }).filter({ hasText: exact(t) });
  const dialog = page.locator("[role=dialog]").filter({ visible: true }).last();
  return (await dialog.count()) && (await all(dialog).count()) ? all(dialog).first() : all(page).first();
}

const words = async (page, scope) => (await page.locator(scope || "body").first().innerText({ timeout: 1000 })).replace(/\s+/g, " ");
async function until(what, test) {
  let last = "";
  const t0 = Date.now();
  for (;;) {
    try { const r = await test(); if (r === true) return; last = r; } catch (e) { last = String(e.message).split("\n")[0]; }
    if (Date.now() - t0 > WAIT) throw new Error(what + (last ? `; found: ${String(last).slice(0, 300)}` : ""));
    await new Promise((r) => setTimeout(r, 100));
  }
}
const many = (v) => (Array.isArray(v) ? v : [v]);
const at = (value, dotted) => String(dotted).split("/").reduce((v, k) => (v === undefined || v === null ? undefined : v[k]), value);

// ---------------------------------------------------------------------------------------------- the steps

const STEPS = {
  open: async (page, hash, run) => {
    await page.goto(`http://127.0.0.1:${world.ports[run.node]}/ui/${encodeURI(hash)}`);
  },
  click: async (page, t) => (await target(page, t)).click({ timeout: WAIT }),
  ctrl_click: async (page, t) => (await target(page, t)).click({ modifiers: ["Control"], timeout: WAIT }),
  double_click: async (page, t) => (await target(page, t)).dblclick({ timeout: WAIT }),
  menu: async (page, [top, item]) => {
    await page.locator(".ws-menubar button[role=menuitem]", { hasText: exact(top) }).first().click({ timeout: WAIT });
    await page.locator(".ws-dropdown button[role=menuitem]").filter({ visible: true, hasText: item }).first().click({ timeout: WAIT });
  },
  right_click: async (page, { on, then }) => {
    await (await target(page, on)).click({ button: "right", timeout: WAIT });
    if (then) await page.locator("#ws-ctx button").filter({ visible: true, hasText: then }).first().click({ timeout: WAIT });
  },
  fill: async (page, fields) => {
    for (const [sel, value] of Object.entries(fields)) await (await target(page, sel)).fill(String(value), { timeout: WAIT });
  },
  select: async (page, fields) => {
    for (const [sel, value] of Object.entries(fields)) await (await target(page, sel)).selectOption(String(value), { timeout: WAIT });
  },
  tick: async (page, t) => (await target(page, t)).check({ timeout: WAIT }),
  untick: async (page, t) => (await target(page, t)).uncheck({ timeout: WAIT }),
  press: async (page, key) => page.keyboard.press(key),
  upload: async (page, { to, name, text }) => {
    const body = typeof text === "string" ? text : JSON.stringify(text);
    await page.locator(to).first().setInputFiles({ name, mimeType: "application/octet-stream", buffer: Buffer.from(body) });
  },
  download: async (page, { click, name, has }) => {
    const [file] = await Promise.all([page.waitForEvent("download", { timeout: WAIT }), target(page, click).then((t) => t.click({ timeout: WAIT }))]);
    if (!new RegExp(name).test(file.suggestedFilename())) throw new Error(`the file is called ${file.suggestedFilename()}, not ${name}`);
    const text = fs.readFileSync(await file.path(), "utf8");
    for (const h of many(has || [])) if (!text.includes(h)) throw new Error(`the file does not have "${h}"`);
  },
  // by keyboard, wherever the page has put it
  type: async (page, text) => {
    await page.waitForFunction(() => document.activeElement.matches("input, textarea"), null, { timeout: WAIT }).catch(() => { throw new Error("no field has the keyboard"); });
    await page.keyboard.type(String(text));
  },
  // the browser's own question box: the answer to the next one
  answer: async (page, yes) => { page.once("dialog", (d) => (yes ? d.accept() : d.dismiss()).catch(() => {})); },
  reload_page: async (page) => page.reload(),
  size: async (page, [width, height]) => page.setViewportSize({ width, height }),
  see: async (page, what) => {
    for (const s of many(what)) {
      if (typeof s === "object") await until(`"${s.text}" is not in ${s.in}`, async () => (await words(page, s.in)).includes(s.text) || words(page, s.in));
      else if (isCss(s)) await until(`${s} is not shown`, async () => (await page.locator(s).filter({ visible: true }).count()) > 0);
      else await until(`"${s}" is not on the page`, async () => (await words(page)).includes(s));
    }
  },
  not_see: async (page, what) => {
    for (const s of many(what)) {
      if (typeof s === "object") await until(`"${s.text}" is still in ${s.in}`, async () => !(await words(page, s.in)).includes(s.text));
      else if (isCss(s)) await until(`${s} is still shown`, async () => (await page.locator(s).filter({ visible: true }).count()) === 0);
      else await until(`"${s}" is still on the page`, async () => !(await words(page)).includes(s));
    }
  },
  count: async (page, fields) => {
    for (const [sel, n] of Object.entries(fields)) {
      await until(`not ${n} × ${sel}`, async () => { const c = await page.locator(sel).filter({ visible: true }).count(); return c === n || `${c}`; });
    }
  },
  value: async (page, fields) => {
    for (const [sel, v] of Object.entries(fields)) {
      await until(`${sel} is not "${v}"`, async () => { const now = await (await target(page, sel)).inputValue({ timeout: 1000 }); return now === String(v) || now; });
    }
  },
  enabled: async (page, what) => { for (const t of many(what)) await until(`${JSON.stringify(t)} cannot be used`, async () => (await target(page, t)).isEnabled({ timeout: 500 })); },
  disabled: async (page, what) => { for (const t of many(what)) await until(`${JSON.stringify(t)} can be used`, async () => (await target(page, t)).isDisabled({ timeout: 500 })); },
  // the text of something changes by itself: live values, a counter
  changes: async (page, sel) => {
    const before = await words(page, sel);
    await until(`${sel} stays "${before.slice(0, 80)}"`, async () => (await words(page, sel)) !== before);
  },
  // the page is not wider than its window, and nothing of the first is painted over the second
  fits: async (page) => {
    const over = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    if (over > 1) throw new Error(`the page is ${over} px wider than the window`);
  },
  one_line: async (page, selector) => {
    const broken = await page.evaluate((sel) => [...document.querySelectorAll(sel)].filter((e) => {
      const words = document.createRange();
      words.selectNodeContents(e);
      return new Set([...words.getClientRects()].map((r) => Math.round(r.top))).size > 1;
    }).map((e) => e.textContent), selector);
    if (broken.length) throw new Error(`broken over more than one line: ${broken.join(", ")}`);
  },
  apart: async (page, [a, b]) => {
    const hit = await page.evaluate(([x, y]) => {
      const lower = document.querySelector(y).getBoundingClientRect();
      const clipped = (e) => { for (let p = e.parentElement; p; p = p.parentElement) { if (getComputedStyle(p).overflowY !== "visible" && p.getBoundingClientRect().bottom <= lower.top + 1) return true; } return false; };
      const e = [...document.querySelector(x).querySelectorAll("*")].find((k) => {
        const r = k.getBoundingClientRect();
        return k.checkVisibility() && r.height > 0 && r.bottom > lower.top + 1 && r.top < lower.bottom && !clipped(k);
      });
      return e ? e.outerHTML.slice(0, 120) : "";
    }, [a, b]);
    if (hit) throw new Error(`${a} is painted over ${b}: ${hit}`);
  },
  // ask the engine itself, past the page: {get: path, find: "a/b/0", is: value} (or `has:` for a part of a text)
  engine_says: async (page, { get, find, is, has }, run) => {
    await until(`the engine does not say ${JSON.stringify(is === undefined ? has : is)} at ${get} ${find || ""}`, async () => {
      const r = await http(world.ports[run.node], "GET", encodeURI(get), person(Object.keys(list.nodes[run.node].people || { nobody: "" })[0]));
      const v = find === undefined ? r.json : at(r.json, find);
      const text = JSON.stringify(v);
      return (has !== undefined ? String(text).includes(has) : text === JSON.stringify(is)) || `${r.status} ${text}`;
    });
  },
  stop_engine: async (page, name) => stopNode(name),
  start_engine: async (page, name) => startNode(name),
  keep: async (page, { as, from }) => { world.seen[as] = await (await target(page, from)).inputValue(); },
  // somebody else, in a browser of their own: the steps below are theirs
  meanwhile: async (page, { who, steps }, run) => as(run.browser, who, run, steps),
};

// ---------------------------------------------------------------------------------------------- running it

function stepOf(step) {
  const [verb, arg] = typeof step === "string" ? [step, undefined] : Object.entries(step)[0];
  if (!STEPS[verb] || (typeof step === "object" && Object.keys(step).length !== 1)) throw new Error("checklist.yaml: no such step: " + JSON.stringify(step));
  return [verb, arg];
}

async function as(browser, who, run, steps) {
  const ctx = await browser.newContext({ viewport: { width: 1360, height: 860 } });
  if (who !== "nobody") {
    if (!(list.nodes[run.node].people || {})[who]) throw new Error("checklist.yaml: nobody is called " + who);
    const { json } = await http(world.ports[run.node], "POST", "/api/v1/login", "", { name: who, password: PASSWORD });
    // as the desktop app does it: once in the life of a tab, so that signing out stays signed out
    await ctx.addInitScript((session) => {
      if (sessionStorage.getItem("test.given")) return;
      sessionStorage.setItem("test.given", "yes");
      sessionStorage.setItem("opentag.session", session);
    }, json.session);
  }
  const page = await ctx.newPage();
  watch(page, run.name);
  let doing = "";
  try {
    for (const step of steps) {
      const [verb, arg] = stepOf(step);
      doing = `${verb} ${arg === undefined ? "" : JSON.stringify(arg)}`.trim().slice(0, 160);
      await STEPS[verb](page, fillIn(arg), run);
    }
  } catch (e) {
    throw doing && !e.step ? Object.assign(new Error(`${who}: ${doing}: ${String(e.message).split("\n")[0]}`), { step: doing }) : e;
  } finally {
    if (out) await page.screenshot({ path: path.join(out, `${run.picture}-${who}.png`) }).catch(() => {});
    await ctx.close();
  }
}

function report(results) {
  const failed = results.filter((r) => r.error);
  const lines = ["# User interface checklist", "", `${results.length - failed.length} of ${results.length} checks passed.`];
  let area = "";
  for (const r of results) {
    if (r.area !== area) { area = r.area; lines.push("", `## ${area}`, ""); }
    lines.push(`- [${r.error ? " " : "x"}] ${r.name}${r.error ? `\n  - **failed**: ${r.error}` : ""}`);
  }
  return lines.join("\n") + "\n";
}

async function main() {
  const only = (process.env.CHECK || "").toLowerCase();
  const checks = Object.entries(list.checks).flatMap(([area, items]) => items.map((c) => Object.assign({ area }, c)));
  // a mistake in the file is found before anything runs
  for (const c of checks) { if (!c.check || !c.steps) throw new Error("checklist.yaml: a check needs `check` and `steps`: " + JSON.stringify(c).slice(0, 120)); c.steps.forEach(stepOf); }
  const chosen = checks.filter((c) => !only || `${c.area} ${c.check}`.toLowerCase().includes(only));
  if (!chosen.length) throw new Error("no check is called " + only);
  await startPlant();
  const browser = await w.launch(), results = [];
  for (const c of chosen) {
    const picture = `${String(results.length + 1).padStart(2, "0")}-${c.check.replace(/[^A-Za-z0-9]+/g, "-").slice(0, 60)}`;
    const run = { browser, node: c.node || Object.keys(list.nodes)[0], name: c.check, picture };
    const before = problems.length;
    let error = "";
    try { await as(browser, c.as || "nobody", run, c.steps); } catch (e) { error = e.message; }
    const said = problems.slice(before);
    if (!error && said.length && !c.errors_expected) error = "the browser reported: " + said[0];
    results.push({ area: c.area, name: c.check, error });
    console.log(`${error ? "FAIL" : "ok  "} ${c.area}: ${c.check}${error ? "\n     " + error : ""}`);
  }
  await browser.close();
  if (out) fs.writeFileSync(path.join(out, "report.md"), report(results));
  const failed = results.filter((r) => r.error).length;
  console.log(`${results.length - failed} of ${results.length} checks passed` + (out ? `; ${path.join(out, "report.md")}` : ""));
  return failed ? 1 : 0;
}

main().then((code) => w.cleanup(code), (e) => { console.error(e.stack || e); w.dump(); w.cleanup(1); });
