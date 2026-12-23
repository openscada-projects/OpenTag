// Browser test of the Trends page (docs/ui/screens.md), against a real engine with a simulator device only:
//   PW_CHANNEL=chrome NODE_PATH=<dir with playwright-core> node tests/ui/trends.js <opentag-engine binary> [screenshot-dir]
// The history of 30 days is written into the SQLite file before the engine starts (python3 has the SQLite that Node may not have):
// invented values with a peak shorter than a bucket, a stretch of bad quality and a gap. What is new comes from the simulator.
"use strict";
// live_world.js reads <engine> <simulator> [shots]; this test needs no Logix simulator
process.argv.splice(3, 0, "unused");
const { execFileSync } = require("child_process");
const w = require("./live_world.js");
const { fs, path, check, shot, watch, waitFor, http, ADMIN, VIEWER, problems } = w;

const MIN = 60e3, HOUR = 60 * MIN, DAY = 24 * HOUR;
const P = "Plant A/PLC1/";
const tags = [
  { name: "LEVEL", address: "SINE(20000, 20, 80)", dtype: "float32", description: "Tank level", scale: { type: "linear", raw_lo: 0, raw_hi: 100, eng_lo: 0, eng_hi: 100, units: "%" } },
  { name: "TEMP", address: "SINE(60000, 58, 64)", dtype: "float32", description: "Tank temperature", scale: { type: "linear", raw_lo: 0, raw_hi: 100, eng_lo: 0, eng_hi: 100, units: "°C" } },
  { name: "TEMP_OUT", address: "SINE(60000, 46, 50)", dtype: "float32", description: "Outlet temperature", scale: { type: "linear", raw_lo: 0, raw_hi: 100, eng_lo: 0, eng_hi: 100, units: "°C" } },
  { name: "RUN", address: "SQUARE(6000, 0, 1)", dtype: "bool", description: "Pump runs" },
  { name: "VALVE", address: "CONST(1)", dtype: "bool", description: "Inlet valve open" },
  { name: "BATCH", address: "K1", dtype: "string", description: "Batch in work" },
  { name: "SPARE", address: "RAMP(10000, 0, 100)", dtype: "float32", description: "Nobody records this" },
  { name: "SPARE_TEXT", address: "K1", dtype: "string" },
];
const groups = [
  { id: "tanks", name: "Tank values", select: { include: [P + "TEMP", P + "TEMP_OUT"] }, trigger: { kind: "interval", every_ms: 60000 }, destination: "db", table: "tanks" },
  { id: "fast", name: "Fast values", select: { include: [P + "LEVEL", P + "RUN", P + "TEMP"] }, trigger: { kind: "interval", every_ms: 1000 }, destination: "db", table: "fast", retain_days: 2 },
  { id: "changes", name: "Changes", select: { include: [P + "VALVE", P + "BATCH"] }, trigger: { kind: "on_change" }, destination: "db", table: "changes" },
];

// ---- the past: rows as the logger writes them, [ms before now, tag, value, text, quality]
const PAST = {
  peak: 12 * DAY,                          // one row of 180 °C
  bad: [20 * DAY, 18 * DAY],               // the device did not answer
  gap: [8 * DAY, 6 * DAY],                 // the engine did not run
  badShort: [30 * MIN, 25 * MIN],
  gapShort: [15 * MIN, 10 * MIN],
};
function past() {
  const tables = { tanks: [], fast: [], changes: [] };
  const within = (ago, [a, b]) => ago <= a && ago > b;
  for (let ago = 31 * DAY; ago > 0; ago -= MIN) {
    if (within(ago, PAST.gap)) continue;
    const bad = within(ago, PAST.bad), day = 2 * Math.PI * ago / DAY;
    const row = (tag, value) => tables.tanks.push([ago, P + tag, bad ? null : value, null, bad ? "bad_comm" : "good"]);
    row("TEMP", Math.abs(ago - PAST.peak) < MIN / 2 ? 180 : 61 + 6 * Math.sin(day) + 2 * Math.sin(day * 7));
    row("TEMP_OUT", 48 + 4 * Math.sin(day - 0.6) + Math.sin(day * 5));
  }
  for (let ago = 2 * HOUR; ago > 0; ago -= 1000) {
    if (within(ago, PAST.gapShort)) continue;
    const bad = within(ago, PAST.badShort), turn = 2 * Math.PI * ago / (20 * MIN);
    const row = (tag, value) => tables.fast.push([ago, P + tag, bad ? null : value, null, bad ? "bad_comm" : "good"]);
    row("LEVEL", 50 + 30 * Math.sin(turn));
    row("TEMP", 61 + 3 * Math.sin(turn / 3));
    row("RUN", Math.floor(ago / (7 * MIN)) % 2);
  }
  [[29 * DAY, 1], [16 * DAY, 0], [15 * DAY, 1], [3 * DAY, 0], [2.5 * DAY, 1], [40 * MIN, 0], [35 * MIN, 1]].forEach(([ago, v]) => tables.changes.push([ago, P + "VALVE", v, null, "good"]));
  [[10 * DAY, "Red 100"], [4 * DAY, "Blue 7"], [50 * MIN, "=Green 12"], [20 * MIN, "Red 101"]].forEach(([ago, text]) => tables.changes.push([ago, P + "BATCH", null, text, "good"]));
  return tables;
}
const WRITE = `
import json, sqlite3, sys
from datetime import datetime, timedelta, timezone
db, now = sqlite3.connect(sys.argv[1]), datetime.fromtimestamp(int(sys.argv[2]) / 1000, timezone.utc)
for table, rows in json.load(sys.stdin).items():
    db.execute(f'CREATE TABLE "{table}" ("time" TEXT, "tag" TEXT, "value" REAL, "text" TEXT, "quality" TEXT)')
    stamp = lambda ago: (now - timedelta(milliseconds=ago)).strftime("%Y-%m-%dT%H:%M:%S.%fZ")
    db.executemany(f'INSERT INTO "{table}" VALUES (?,?,?,?,?)', [[stamp(r[0])] + r[1:] for r in rows])
db.commit()
`;

async function startNode(name, withGroups, seeded) {
  const port = await w.freePort();
  const dir = w.nodeConfig(name, port, [{ id: "Plant A/PLC1", driver: "simulator", host: "sim", port: 0, params: { memory: { K1: "Red 102" } }, tags }], "");
  fs.appendFileSync(path.join(dir, "node.yaml"), `logger:\n  outbox_dir: '${dir}/outbox'\n  destinations:\n    db: {type: sqlite, path: '${dir}/log.sqlite'}\n`);
  const file = path.join(dir, "project.json"), project = JSON.parse(fs.readFileSync(file, "utf8"));
  project.channels[0].devices[0].scan_ms = 250;
  if (withGroups) project.log_groups = groups;
  fs.writeFileSync(file, JSON.stringify(project));
  const now = Date.now();
  if (seeded) execFileSync("python3", ["-c", WRITE, path.join(dir, "log.sqlite"), String(now)], { input: JSON.stringify(past()) });
  w.startEngine(name, dir);
  await waitFor(async () => (await http(port, "GET", "/health/ready")).status === 200, "the engine");
  return { port, base: `http://127.0.0.1:${port}`, now };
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

async function choosing(page, t, translated) {
  // ---- no tag chosen, and the search
  await page.click('.nav a[href="#/trends"]');
  await page.waitForSelector("#trend-no-tag", { state: "visible" });
  check((await page.locator(".nav a").evaluateAll((a) => a.map((x) => x.getAttribute("href")))).join(" ").includes("#/logger #/trends"), "Trends is in the navigation, after the data logger");
  check(!(await page.locator("#trend-no-groups").isVisible()) && !(await page.locator(".tr-panel").isVisible()), "without a tag the page says what to do and shows no empty chart");
  await translated("#view-trends", "no tag chosen");
  await shot(page, "trends-empty");
  await t.add("temp");
  const found = await page.locator("#trend-options .tr-option-tag").allInnerTexts();
  check(JSON.stringify(found) === JSON.stringify([P + "TEMP", P + "TEMP_OUT"]), "typing finds the tags that have it in their name: " + found);
  await translated("#view-trends", "the search");
  await page.keyboard.press("ArrowDown"); await page.keyboard.press("ArrowDown");
  check((await page.getAttribute("#trend-add", "aria-activedescendant")) === "trend-option-1", "the arrow keys go through the list");
  await shot(page, "trends-search");
  await page.keyboard.press("Enter");
  await page.waitForSelector(`.tr-member[data-tag="${P}TEMP_OUT"]`);
  check(page.url().includes("tag=" + encodeURIComponent(P + "TEMP_OUT")) && page.url().includes("range=1h"), "Enter adds the tag, and the address says it: " + page.url().split("#")[1]);
  await t.add("spare");
  check((await page.locator("#trend-options li").first().locator(".badge").isVisible()), "a tag that no log group writes is found as well and marked");
  await page.locator("#trend-options li", { hasText: "SPARE_TEXT" }).click();
  await page.waitForSelector(`.tr-member[data-tag="${P}SPARE_TEXT"]`);
  await page.locator(`.tr-member[data-tag="${P}SPARE_TEXT"] .tr-remove`).click();
  await waitFor(async () => (await page.locator(".tr-member").count()) === 1, "the tag to go");
  check(!page.url().includes("SPARE_TEXT") && (await page.evaluate(() => document.activeElement.id)) === "trend-add", "a tag is taken away with its ×, and the keyboard is at the search again");
}

async function longRanges(page, t, translated, asked, pseudo) {
  // ---- 30 days in strips: buckets with a band, a stretch of bad quality, a gap
  asked.length = 0;
  await t.open(t.query("TEMP", "TEMP_OUT", "VALVE") + "&range=30d");
  await translated("#view-trends", "30 days in strips");
  await shot(page, "trends-30d");
  const buckets = asked.filter((u) => u.includes("interval="));
  check(buckets.length >= 2 && buckets.every((u) => u.includes("interval=7200s")), "30 days are asked for in buckets that suit the width");
  const how = (await t.member("TEMP").innerText()).replace(/\s+/g, " ");
  check(how.includes("2 h"), "and the strip says how long a bucket is: " + how);
  if (pseudo) return;
  check((await t.label("TEMP")).includes("highest 180 °C") && (await t.label("TEMP_OUT")).includes("highest 5"), "a peak shorter than a bucket is in the chart: " + (await t.label("TEMP")));
  const band = await t.path("TEMP", "band"), line = await t.path("TEMP", "line");
  const top = (d) => Math.min(...[...d.matchAll(/[ML ]?[\d.]+ ([\d.]+)/g)].map((m) => Number(m[1])));
  check(top(band) < 30 && top(line) > 80, `the band reaches the peak, the line of the averages does not (${top(band)} and ${top(line)})`);
  const texts = await t.svg("TEMP").locator(".tr-gap-text text").allTextContents();
  check(texts.includes("bad_comm") && texts.includes("no values"), "the stretch of bad quality and the one without values are marked: " + texts);
  check((line.match(/M/g) || []).length === 3, "and the line is broken there");
  check(await page.locator(".tr-swatch-bad").isVisible() && await page.locator(".tr-swatch-none").isVisible() && await page.locator(".tr-swatch-band").isVisible(), "a legend says what the marks mean");
  check((await t.svg("VALVE").locator(".tr-gap-none").getAttribute("d")) === "", "a tag that is written on change has no gap there: its last value holds");
  const heights = await page.locator(".tr-plot svg").evaluateAll((s) => s.map((x) => x.getAttribute("height")));
  const lefts = await page.locator(".tr-plot svg clipPath rect").evaluateAll((s) => s.map((x) => x.getAttribute("x")));
  check(heights.length === 3 && new Set(lefts).size === 1, "one strip for each tag, on one time axis");
  check((await page.locator("#trend-axis text").count()) >= 5, "which is below them once");

  // ---- the crosshair
  await t.point("TEMP", 0.5);
  check((await page.locator(".tr-cross").evaluateAll((c) => c.filter((x) => x.getAttribute("d")).length)) === 3, "the crosshair stands in every strip");
  const tip = await t.tip();
  check(tip.includes("TEMP_OUT") && tip.includes("°C") && tip.includes("VALVE") && tip.includes("On") && / to /.test(tip), "one tooltip has the value of every tag, and the lowest and highest of the bucket: " + tip.replace(/\s+/g, " "));
  await shot(page, "trends-tooltip");
  await t.point("TEMP", 11 / 30);
  check((await t.tip()).includes("bad_comm") && (await t.tip()).includes("On"), "in a stretch of bad quality it says so");
  await t.point("TEMP", 23 / 30);
  check((await t.tip()).includes("no values"), "and in a gap that there is no value");
  await page.mouse.move(5, 5);
  check(!(await page.locator("#trend-tip").isVisible()), "it goes when the pointer leaves");

  // ---- one chart
  const slots = [await t.slot("TEMP"), await t.slot("TEMP_OUT"), await t.slot("VALVE")];
  check(new Set(slots).size === 3, "each tag has its own colour: " + slots);
  await page.locator("#trend-view button").nth(1).click();
  await waitFor(async () => (await page.locator(".tr-plot svg").count()) === 2, "one chart");
  check(page.url().includes("view=one"), "the address says that it is one chart");
  check((await t.card("TEMP").locator(".tr-line").count()) === 2 && (await t.card("TEMP").locator(".tr-tick text").count()) <= 8, "two temperatures share one chart with one value axis");
  check((await t.card("VALVE").locator(".tr-line").count()) === 1, "a bool keeps its own strip");
  check((await t.card("TEMP").locator(".tr-name text").allTextContents()).join() === "TEMP,TEMP_OUT", "the lines are named at their ends");
  check((await t.card("TEMP").locator(".tr-part").first().getAttribute("d")).startsWith("M"), "a stretch of bad quality is a bar at the foot");
  await shot(page, "trends-one-chart");
  await page.locator(`.tr-member[data-tag="${P}TEMP"] .tr-remove`).click();
  await waitFor(async () => (await page.locator(".tr-member").count()) === 2, "the tag to go");
  check((await t.slot("TEMP_OUT")) === slots[1] && (await t.slot("VALVE")) === slots[2], "the others keep their colours when a tag goes");
  await t.add("level"); await page.keyboard.press("Enter");
  await page.waitForSelector(`.tr-member[data-tag="${P}LEVEL"]`); await t.settled();
  check((await t.slot("LEVEL")) === slots[0] && (await t.card("LEVEL").locator(".tr-member").count()) === 1, "per cent and degrees are never on one scale: a chart for each unit");
}

async function ranges(page, t, ctx, base) {
  // ---- zoom, the way back, steps, from-to
  await t.open(t.query("TEMP") + "&range=30d");
  await t.drag("TEMP", 0.55, 0.65);
  await shot(page, "trends-zoom");
  await page.mouse.up();
  await waitFor(() => page.url().includes("from="), "the zoom");
  await t.settled();
  const span = () => { const q = new URLSearchParams(page.url().split("?")[1]); return [Date.parse(q.get("from")), Date.parse(q.get("to"))]; };
  const [from, to] = span();
  check(Math.abs((to - from) / DAY - 3) < 0.3, `dragging over a tenth of the chart shows three days (${((to - from) / DAY).toFixed(2)})`);
  await t.mode("fixed range");
  check(!(await page.locator("#trend-pause").isVisible()), "a stretch of the past is not live");
  await page.click("#trend-on");
  await waitFor(() => span()[0] === to, "a step on");
  check(span()[1] === to + (to - from), "a step goes on by the length of the range");
  await page.click("#trend-back");
  await waitFor(() => span()[0] === from, "a step back");
  await page.click("#trend-out");
  await waitFor(() => page.url().includes("range=30d"), "the way back");
  check(true, "Zoom out goes back to the range before the zoom");
  await page.click('#trend-ranges button[data-range="5m"]');
  await waitFor(() => page.url().includes("range=5m"), "the range");
  await page.click("#trend-back");
  await waitFor(() => page.url().includes("from="), "a step back");
  await page.click("#trend-on");
  await waitFor(() => page.url().includes("range=5m"), "the live range");
  await t.mode("live");
  check(true, "a step on that reaches now is live again");
  await page.click("#trend-custom");
  await page.fill("input[name=trend-from]", "2026-03-02T00:00"); await page.fill("input[name=trend-to]", "2026-03-01T00:00");
  await page.click("#trend-times button[type=submit]");
  check((await page.innerText("#trend-times .field-error")).includes("before"), "a range that ends before it begins is refused");
  await page.fill("input[name=trend-from]", "2025-03-01T00:00");
  await page.fill("input[name=trend-to]", "2026-03-05T00:00");
  await page.click("#trend-times button[type=submit]");
  check((await page.innerText("#trend-times .field-error")).includes("366"), "and one that is too long");
  await page.fill("input[name=trend-from]", "2026-03-01T08:00"); await page.fill("input[name=trend-to]", "2026-03-01T09:30");
  await page.click("#trend-times button[type=submit]");
  await waitFor(() => page.url().includes("from="), "the range from-to");
  await t.mode("fixed range"); await t.settled(); await t.painted();
  check((await t.range()).startsWith("2026-03-01 08:00:00 to 2026-03-01 09:30:00 (UTC"), "from and to are in the time of this computer: " + (await t.range()));
  check((await t.svg("TEMP").locator(".tr-message").textContent()) === "No values in this range", "a range without values says so");
  await shot(page, "trends-no-values");

  // ---- the address in another window
  const address = page.url();
  const other = await ctx.newPage();
  watch(other, "other window");
  await w.login(other, base);
  await other.goto(address);
  await other.waitForSelector(`.tr-member[data-tag="${P}TEMP"]`);
  check((await other.innerText("#trend-span")) === (await t.range()), "the address opens the same tags and range in another window");
  await other.close();

  // ---- a log group that keeps less than the range
  await t.open(t.query("TEMP") + "&log=fast&range=7d");
  check((await t.notes()).includes("keeps 2 days"), "a range that begins before what the log group keeps says so: " + (await t.notes()));
  check((await page.locator(".tr-how select").inputValue()) === "fast", "of two log groups that have a tag one is chosen");
  await page.selectOption(".tr-how select", "tanks");
  await waitFor(() => page.url().includes("log=tanks"), "the other group");
  await waitFor(async () => (await t.notes()) === "", "its history");
  check(true, "and the other one can be");
}

async function shortRanges(page, t, translated, asked, node, pseudo) {
  // ---- rows as they were written; a text, a tag that nobody records, live values
  asked.length = 0;
  await t.open(t.query("LEVEL", "RUN", "VALVE", "BATCH", "SPARE") + "&range=15m");
  await waitFor(async () => (await page.locator(".tr-plot svg").count()) === 4, "the strips");
  await translated("#view-trends", "live strips");
  const own = asked.filter((u) => u.includes("LEVEL"));
  check(own.length > 0 && own.every((u) => !u.includes("interval=")), "a short range is asked for as the rows were written");
  if (pseudo) { await page.click("#trend-table summary"); await page.waitForSelector(".tr-table tbody tr"); await translated("#view-trends", "the table"); return; }
  check((await t.member("BATCH").innerText()).includes("cannot be drawn") && (await t.card("BATCH").locator("svg").count()) === 0, "a text is not drawn, and the page says so");
  check((await t.member("BATCH").locator(".tr-now").innerText()).trim() === "Red 102", "but what it is now is there");
  const note = t.member("SPARE").locator(".tr-note");
  check((await note.innerText()).includes("not recorded") && (await note.locator("a").getAttribute("href")) === "#/logger", "a tag that nobody records says so and leads to the data logger");
  check((await t.path("VALVE", "line")).split("M").length === 2, "the value of a tag that is written on change goes on until now");
  const runs = (await t.path("RUN", "line")).split("M").slice(1).map((r) => r.split("L").map((p) => p.split(" ").map(Number)));
  check(runs.length > 1 && runs.every((r) => r.every((p, i) => i === 0 || p[0] === r[i - 1][0] || p[1] === r[i - 1][1])), "a bool goes up and down in steps");
  const gapTexts = await t.svg("LEVEL").locator(".tr-gap-text text").allTextContents();
  check(gapTexts.includes("no values"), "a stretch without rows of a group that writes by time is a gap");
  await shot(page, "trends-live");

  // ---- live: the values and the axis go on, pause holds them
  const level = () => t.member("LEVEL").locator(".tr-now strong").innerText();
  const first = await level(), begin = await t.range(), drawn = await t.path("LEVEL", "line");
  await waitFor(async () => (await level()) !== first && (await t.range()) !== begin && (await t.path("LEVEL", "line")) !== drawn, "live values", 20000);
  check(true, "new values come in and the axis moves along");
  await waitFor(async () => ((await t.path("SPARE", "line")) || "").length > 0, "the line of the tag that is not recorded", 20000);
  check(true, "a tag that is not recorded has a line from the moment it was added");
  await page.click("#trend-pause");
  await t.mode("paused"); await t.painted();
  const held = [await t.range(), await t.path("LEVEL", "line")], shown = await level();
  await waitFor(async () => (await level()) !== shown, "another live value", 20000);
  check((await t.range()) === held[0] && (await t.path("LEVEL", "line")) === held[1], "paused, the chart stands still while the values beside it go on");
  await page.click("#trend-pause");
  await waitFor(async () => (await t.range()) !== held[0], "the axis to go on", 20000);
  await t.mode("live");
  check(true, "and goes on");

  // ---- a hidden page draws nothing
  const hide = (on) => page.evaluate((v) => { Object.defineProperty(document, "hidden", { configurable: true, get: () => v }); document.dispatchEvent(new Event("visibilitychange")); }, on);
  await hide(true); await t.painted();
  const still = [await t.range(), await t.path("LEVEL", "line")], frames = asked.frames;
  await waitFor(() => asked.frames > frames + 10, "live values while the page is hidden", 20000);
  check((await t.range()) === still[0] && (await t.path("LEVEL", "line")) === still[1], "a hidden page draws nothing");
  await hide(false);
  await waitFor(async () => (await t.range()) !== still[0], "the axis of a page that is seen again", 20000);
  check(true, "and is up to date when the page is seen again");

  // ---- the past hour of a log group: bad quality is a gap as well
  await t.open(t.query("LEVEL", "VALVE") + "&" + ranged(node.now - 45 * MIN, node.now - 20 * MIN));
  check((await t.svg("LEVEL").locator(".tr-gap-text text").allTextContents()).join() === "bad_comm", "in rows a stretch of bad quality is a gap with its quality");
  await shot(page, "trends-gap");
  await t.point("LEVEL", 7 / 25);
  check((await t.tip()).includes("Off"), "between two changes the crosshair reads the value that held");

  // ---- the keyboard
  await page.mouse.move(5, 5);
  await page.focus("#trend-charts");
  for (let i = 0; i < 3; i++) await page.keyboard.press("ArrowLeft");
  const said = await page.locator(".tr-say").textContent();
  check(/^2\d{3}-\d\d-\d\d .*LEVEL: [\d.]+ %/.test(said) && (await page.locator("#trend-tip").isVisible()), "the arrow keys read the values, and a screen reader says them: " + said);
  await page.keyboard.press("Escape");
  check(!(await page.locator("#trend-tip").isVisible()), "Escape takes the crosshair away");
  const all = page.url();
  await page.keyboard.press("+");
  await waitFor(() => page.url() !== all, "the zoom");
  await page.keyboard.press("-");
  await waitFor(() => page.url() === all, "the way back");
  check(true, "+ and - zoom");
}

async function valuesOf(page, t, node) {
  // ---- the values as a table and as a file
  await t.open(t.query("TEMP", "BATCH", "VALVE") + "&range=30d");
  await page.click("#trend-table summary");
  await page.waitForSelector(".tr-table tbody tr");
  check((await page.locator(".tr-table tbody tr").count()) === 100 && (await page.innerText("#trend-rows-note")).startsWith("1 to 100 of "), "the table shows a hundred values: " + (await page.innerText("#trend-rows-note")));
  await page.locator("#trend-table button", { hasText: "Older" }).click();
  check((await page.innerText("#trend-rows-note")).startsWith("101 to 200 of "), "and the older ones on the next page");
  await page.selectOption("select[name=trend-rows-tag]", P + "BATCH");
  const texts = await page.locator(".tr-table tbody tr td:nth-child(3)").allInnerTexts();
  check(texts.map((x) => x.trim()).join("|").endsWith("Red 101|=Green 12|Blue 7|Red 100"), "the values of one tag, the newest first: " + texts.map((x) => x.trim()).join("|"));
  await shot(page, "trends-table");
  const [download] = await Promise.all([page.waitForEvent("download"), page.click("#trend-csv")]);
  const lines = fs.readFileSync(await download.path(), "utf8").trimEnd().split("\r\n");
  check(/^trend-\d{8}T\d{6}-\d{8}T\d{6}\.csv$/.test(download.suggestedFilename()), "the file has the range in its name: " + download.suggestedFilename());
  check(lines[0] === "time,tag,value,min,max,quality,interval_s,source", "its first line names the columns");
  const peak = lines.map((l) => l.split(",")).filter((c) => c[4] === "180");
  check(peak.length === 1 && peak[0][1] === P + "TEMP" && peak[0][6] === "7200" && /^\d{4}-\d\d-\d\dT\d\d:00:00\.000Z$/.test(peak[0][0]), "the bucket of the peak, with an ISO time: " + peak[0]);
  check(lines.some((l) => l.includes(P + "BATCH,'=Green 12,")), "a text that a spreadsheet would run is made harmless");
  check(lines.some((l) => l.includes(P + "VALVE,0,,,good,,history")), "and the rows of a tag that is written on change");
  check(Math.abs(Date.parse(lines[1].split(",")[0]) - (node.now - 30 * DAY)) < 3 * HOUR, "from the beginning of the range");
}

async function entries(page, t, base) {
  // ---- the way here from the tables of tags
  await page.goto(base + "/ui/#/device/" + encodeURIComponent("Plant A") + "/PLC1");
  await page.locator("#view-device table.values tbody tr", { hasText: "LEVEL" }).locator("a").click();
  await page.waitForSelector(`.tr-member[data-tag="${P}LEVEL"]`);
  check((await page.locator(".tr-member").count()) === 1, "Trend in the table of a device opens the page with that tag");
  await page.goto(base + "/ui/#/tree/dev/" + encodeURIComponent("Plant A") + "/PLC1");
  await page.locator("#ws-tags tbody tr", { hasText: "SPARE_TEXT" }).waitFor();
  check(!(await page.locator("#ws-tag-trend").isVisible()), "the project tree offers it for a tag only");
  await page.locator("#ws-tags tbody tr", { hasText: "RUN" }).click();
  await page.waitForSelector("#ws-tag-trend", { state: "visible" });
  await page.locator("#ws-tags tbody tr", { hasText: "RUN" }).click({ button: "right" });
  await page.locator("#ws-ctx button", { hasText: "Trend" }).click();
  await page.waitForSelector(`.tr-member[data-tag="${P}RUN"]`);
  check(true, "and in the menu of a tag of the project tree");

  // ---- someone who is quick: a live connection that is still being opened is closed without an error of the browser
  const known = problems.length;
  for (const name of ["quick", "trends"]) await page.evaluate(async (view) => {
    const shown = async (id) => { while (!document.getElementById("view-" + id)) await new Promise((done) => setTimeout(done, 0)); };
    for (let i = 0; i < 20; i++) {
      location.hash = "#/" + view; await shown(view);
      location.hash = "#/dashboard"; await shown("dashboard");
    }
  }, name);
  check(problems.length === known, "leaving the page at once is no error, nor is it with the Quick Client");

  // ---- eight tags are the most, and a tag the project does not have
  await t.open(t.query(...tags.map((x) => x.name)) + "&range=5m");
  check((await page.locator(".tr-member").count()) === 8 && (await page.locator("#trend-add").isDisabled()) && (await page.getAttribute("#trend-add", "placeholder")).includes("8 tags"), "eight tags are the most, and the field says so");
  check(new Set(await page.locator(".tr-member .tr-key").evaluateAll((k) => k.map((x) => getComputedStyle(x).borderTopColor))).size === 8, "in eight colours");
  await t.open(t.query("GONE") + "&range=1h");
  check((await t.member("GONE").innerText()).includes("no tag with this name"), "a tag that the project does not have is said to be missing");
}

async function looks(page, t) {
  // ---- a phone, and the dark theme
  await t.open(t.query("LEVEL", "TEMP", "RUN", "VALVE", "SPARE") + "&range=1h");
  for (const [width, name] of [[390, "phone"], [1280, "desktop"]]) {
    await page.setViewportSize({ width, height: 900 });
    await waitFor(async () => Math.abs((await page.locator(".tr-plot svg").first().boundingBox()).width - (await page.locator("#trend-charts").boundingBox()).width) < 2, "the charts to fit");
    check(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "nothing is wider than the window at " + width + " px");
    const ticks = await page.locator("#trend-axis text").evaluateAll((all) => all.map((x) => x.getBoundingClientRect()).map((b) => [b.left, b.right]));
    check(ticks.length >= 3 && ticks.every((b, i) => b[1] <= width && (i === 0 || b[0] > ticks[i - 1][1])), "the times of the axis do not touch at " + width + " px");
    await shot(page, "trends-" + name);
  }
  const colour = () => t.svg("LEVEL").locator(".tr-line").evaluate((l) => getComputedStyle(l).stroke);
  const light = await colour();
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "dark"));
  check((await colour()) !== light, "the dark theme has its own colours");
  await t.point("LEVEL", 0.4);
  await shot(page, "trends-dark");
  await page.evaluate(() => document.documentElement.removeAttribute("data-theme"));
}

// a node without a log group: the page says what it needs, and shows live values all the same
async function withoutHistory(browser, bare, pseudo) {
  for (const [person, name] of [[ADMIN, "an admin"], [VIEWER, "a viewer"]]) {
    const ctx = await w.newContext(browser, pseudo), page = await ctx.newPage();
    watch(page, name);
    const data = pseudo ? await w.collectData(page) : new Set(), translated = w.translator(page, data, pseudo), t = trendPage(page, bare.base);
    await w.login(page, bare.base, person);
    await page.goto(bare.base + "/ui/#/trends");
    await page.waitForSelector("#trend-no-groups", { state: "visible" });
    await translated("#view-trends", "no log group, " + name);
    if (!pseudo) {
      check((await page.innerText("#trend-no-groups")).includes("SQLite"), name + " reads what trends of the past need");
      check((await page.locator('#trend-no-groups a[href="#/logger"]').isVisible()) === (person === ADMIN), person === ADMIN ? "with the way to the data logger" : "and whom to ask");
      if (person === ADMIN) await shot(page, "trends-no-groups");
      await t.open(t.query("LEVEL") + "&range=5m");
      await waitFor(async () => (await page.locator(".tr-plot svg").count()) === 1 && ((await t.path("LEVEL", "line")) || "").length > 30, "a live line", 20000);
      check(true, name + " sees live values without any log group");
    }
    await ctx.close();
  }
}

async function main() {
  w.makeTmp();
  const node = await startNode("trends", true, true), bare = await startNode("bare", false, false);
  await waitFor(async () => ((await http(node.port, "GET", "/api/v1/history/tags", VIEWER)).json || {}).total === 6, "the tags with a history");
  const browser = await w.launch();
  try {
    for (const pseudo of [false, true]) {
      w.setShooting(!pseudo);
      const ctx = await w.newContext(browser, pseudo), page = await ctx.newPage(), asked = [];
      watch(page, pseudo ? "pseudo" : "en");
      asked.frames = 0;                   // of the live feed
      page.on("websocket", (s) => s.on("framereceived", () => { asked.frames += 1; }));
      page.on("request", (r) => { if (r.url().includes("/api/v1/history?")) asked.push(decodeURIComponent(r.url())); });
      const data = pseudo ? await w.collectData(page) : new Set();
      // the times of the axis and the zone are no words of the table
      if (pseudo) { data.add("UTC"); for (let m = 0; m < 12; m++) data.add(new Date(2026, m, 1).toLocaleDateString("de", { month: "short" })); }
      const translated = w.translator(page, data, pseudo), t = trendPage(page, node.base);
      await w.login(page, node.base);
      await page.setViewportSize({ width: 1280, height: 900 });
      await choosing(page, t, translated);
      await longRanges(page, t, translated, asked, pseudo);
      await shortRanges(page, t, translated, asked, node, pseudo);
      if (!pseudo) {
        await ranges(page, t, ctx, node.base);
        await valuesOf(page, t, node);
        await entries(page, t, node.base);
        await looks(page, t);
      }
      await ctx.close();
      await withoutHistory(browser, bare, pseudo);
    }
  } finally {
    await browser.close();
  }
  if (problems.length) { console.error(problems.join("\n")); throw new Error(problems.length + " problem(s)"); }
  console.log("all checks passed");
}

main().then(() => w.cleanup(0)).catch((e) => { console.error(e); w.dump(); w.cleanup(1); });
