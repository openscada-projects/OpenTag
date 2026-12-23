"use strict";
// What the browser tests of the Trends page share: a node with a simulator device and a SQLite history
// that is written before the engine starts (python3 has the SQLite that Node may not have), and the page as its user finds it.
const { execFileSync } = require("child_process");
const w = require("./live_world.js");
const { fs, path, waitFor, http } = w;

const P = "Plant A/PLC1/";
// rows as the logger writes them, in a table for each group
const WRITE = `
import json, sqlite3, sys
from datetime import datetime, timedelta, timezone
db, now = sqlite3.connect(sys.argv[1]), datetime.fromtimestamp(int(sys.argv[2]) / 1000, timezone.utc)
for table, rows in json.load(sys.stdin).items():
    db.execute(f'CREATE TABLE "{table}" ("time" TEXT, "tag" TEXT, "value" REAL, "text" TEXT, "quality" TEXT)')
    stamp = lambda ago: (now - timedelta(milliseconds=ago)).strftime("%Y-%m-%dT%H:%M:%S.%fZ")
    db.executemany(f'INSERT INTO "{table}" VALUES (?,?,?,?,?)', [[stamp(r[0]), r[1], None if r[2] is None else float(r[2])] + r[3:] for r in rows])
    db.execute(f'CREATE INDEX "ix_{table}_time" ON "{table}" ("time")')
db.commit()
`;

// `node`: { tags, groups, tables }; a row of a table is [ms before now, tag, value, text, quality]. `more` changes the project.
async function startNode(name, node, more) {
  const port = await w.freePort();
  const dir = w.nodeConfig(name, port, [{ id: "Plant A/PLC1", driver: "simulator", host: "sim", port: 0, params: { memory: { K1: "Red 102" } }, tags: node.tags }], "");
  fs.appendFileSync(path.join(dir, "node.yaml"), `logger:\n  outbox_dir: '${dir}/outbox'\n  destinations:\n    db: {type: sqlite, path: '${dir}/log.sqlite'}\n`);
  const file = path.join(dir, "project.json"), project = JSON.parse(fs.readFileSync(file, "utf8"));
  project.channels[0].devices[0].scan_ms = 250;
  if (node.groups) project.log_groups = node.groups;
  if (more) more(project);
  fs.writeFileSync(file, JSON.stringify(project));
  const now = Date.now();
  if (node.tables) execFileSync("python3", ["-c", WRITE, path.join(dir, "log.sqlite"), String(now)], { input: JSON.stringify(node.tables) });
  const engine = w.startEngine(name, dir);
  await waitFor(async () => (await http(port, "GET", "/health/ready")).status === 200, "the engine");
  return { port, base: `http://127.0.0.1:${port}`, now, dir, engine };
}

// ---- the page, as its user finds it
function trendPage(page, base) {
  const card = (tag) => page.locator(".tr-card", { has: page.locator(`.tr-member[data-tag="${P + tag}"]`) });
  const box = async (locator) => { const b = await locator.boundingBox(); return { left: b.x, right: b.x + b.width, top: b.y, width: b.width, height: b.height }; };
  const self = {
    card,
    svg: (tag) => card(tag).locator("svg"),
    member: (tag) => page.locator(`.tr-member[data-tag="${P + tag}"]`),
    query: (...names) => names.map((n) => "tag=" + encodeURIComponent(P + n)).join("&"),
    // the page at an address; what is drawn is up to date when no strip is loading
    open: async (query) => { await page.goto(base + "/ui/#/trends" + (query ? "?" + query : "")); await page.waitForSelector("#view-trends"); await self.settled(); },
    settled: async () => {
      await self.painted();
      await waitFor(async () => (await page.locator(".tr-member").count()) === (page.url().match(/tag=/g) || []).length && (await page.locator(".tr-loading").count()) === 0, "the charts");
      await self.painted();
    },
    // what was clicked is on the screen after two frames
    painted: () => page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)))),
    mode: (text) => waitFor(async () => (await page.innerText("#trend-mode")) === text, "the state " + text),
    path: (tag, kind) => card(tag).locator(".tr-" + kind).first().getAttribute("d"),
    label: (tag) => self.svg(tag).getAttribute("aria-label"),
    range: () => page.innerText("#trend-span"),
    notes: async () => (await page.locator(".tr-note:visible").allInnerTexts()).join(" "),
    // the plot between its margins: the first tick of the value axis ends at its left side
    plot: async (tag) => {
      const b = await box(self.svg(tag)), clip = await self.svg(tag).locator("clipPath rect").evaluate((r) => ["x", "width"].map((k) => Number(r.getAttribute(k))));
      return { left: b.left + clip[0], width: clip[1], top: b.top, height: b.height };
    },
    // the pointer over the plot of a tag, at a part of its width
    point: async (tag, part) => { const b = await self.plot(tag); await page.mouse.move(b.left + 1, b.top + b.height / 2); await page.mouse.move(b.left + b.width * part, b.top + b.height / 2); },
    tip: () => page.innerText("#trend-tip"),
    drag: async (tag, a, b) => {
      const p = await self.plot(tag), y = p.top + p.height / 2;
      await page.mouse.move(p.left + p.width * a, y); await page.mouse.down();
      await page.mouse.move(p.left + p.width * (a + b) / 2, y); await page.mouse.move(p.left + p.width * b, y);
    },
    // the colour of a tag: the number of its slot
    slot: async (tag) => /tr-s(\d)/.exec(await self.member(tag).locator(".tr-key").getAttribute("class"))[1],
    add: async (text) => { await page.fill("#trend-add", text); await page.waitForSelector("#trend-options li"); },
  };
  return self;
}
const ranged = (from, to) => `from=${new Date(from).toISOString()}&to=${new Date(to).toISOString()}`;

module.exports = { P, startNode, trendPage, ranged };
