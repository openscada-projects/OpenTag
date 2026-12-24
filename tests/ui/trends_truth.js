// Browser test: a trend on the Trends page says what is in the database and no more (docs/spec/history-api.md section 8, D-750). Each
// case is one that is easily drawn wrong. What was logged is written before the engine starts, so what must be seen is known.
//   PW_CHANNEL=chrome NODE_PATH=<dir with playwright-core> node tests/ui/trends_truth.js <opentag-engine binary> [screenshot-dir]
"use strict";
// live_world.js reads <engine> <simulator> [shots]; this test needs no simulator
process.argv.splice(3, 0, "unused");
const w = require("./live_world.js");
const { P, startNode, trendPage, ranged } = require("./trend_page.js");
const { check, shot, watch, waitFor, problems } = w;

const SEC = 1000, MIN = 60 * SEC, HOUR = 60 * MIN, DAY = 24 * HOUR;
const CHANGE = { kind: "on_change" };

// Each case brings its tag, how it is logged, and what was logged: [ms before now, value, text, quality].
const cases = {
  // 5 or 6, and from 20 days ago on not a number: the logger writes that as an empty value of good quality
  NAN: { trigger: CHANGE, rows: () => [...Array(3000).keys()].map((i) => [25 * DAY - i * 2 * MIN, 5 + i % 2]).concat([[20 * DAY, null]]) },
  // 0, and once in half an hour 100 for a second
  PULSE: { trigger: CHANGE, rows: () => [...Array(1440).keys()].flatMap((i) => [[30 * DAY - i * 30 * MIN, 100], [30 * DAY - i * 30 * MIN - SEC, 0]]) },
  // one group with a heartbeat of a minute, stopped from 3 to 2 hours ago: BUSY moved all the time, STEADY did not
  STEADY: { table: "beat", trigger: { kind: "on_change", heartbeat_ms: 60000 }, rows: () => [[6 * HOUR, 5], [2 * HOUR, 5]] },
  BUSY: { table: "beat", rows: () => [...Array(360).keys()].map((i) => [6 * HOUR - i * MIN, i % 7]).filter(([ago]) => ago >= 3 * HOUR || ago <= 2 * HOUR) },
  // rows that are not good are left out, and rows while a run window is closed
  FILTERED: { trigger: CHANGE, quality: "good", rows: () => [[5 * HOUR, 7], [2 * HOUR, 8]] },
  WINDOW: { trigger: CHANGE, run: { start: { tag: P + "WINDOW", op: "==", value: 1 } }, rows: () => [[5 * HOUR, 7], [2 * HOUR, 8]] },
  // one group with 200 100 rows of CROWD in the last ten hours and none of LONELY
  LONELY: { table: "crowd", trigger: CHANGE, rows: () => [[20 * HOUR, 3]] },
  CROWD: { table: "crowd", rows: () => [...Array(200100).keys()].map((i) => [10 * HOUR - i * 170, i % 5]) },
  // a tag that is switched off
  UNREAD: { trigger: CHANGE, enabled: false, rows: () => [[3 * HOUR, 6], [2 * HOUR, 7]] },
  // what the engine writes while the test runs
  RAMP: { address: "RAMP(10000, 0, 100)", trigger: { kind: "interval", every_ms: 1000 }, rows: () => [] },
  // a counter of energy, and a whole number that a float64 has no room for
  ENERGY: { trigger: CHANGE, rows: () => [[5 * HOUR, 1234567.11], [4 * HOUR, 1234569.42]] },
  SERIAL: { trigger: CHANGE, dtype: "uint64", rows: () => [[5 * HOUR, 18446744073709551000, "18446744073709551557"]] },
  // no log group writes it
  LOOSE: { address: "RAMP(200, 0, 100)", loose: true },
};

function world() {
  const tags = [], groups = [], tables = {};
  for (const [name, c] of Object.entries(cases)) {
    const table = c.table || name.toLowerCase();
    tags.push({ name, address: c.address || "CONST(0)", dtype: c.dtype || "float64", enabled: c.enabled });
    if (c.loose) continue;
    if (!tables[table]) {
      tables[table] = [];
      groups.push({ id: table, select: { include: [], quality: c.quality }, trigger: c.trigger, run: c.run, destination: "db", table });
    }
    groups.find((g) => g.table === table).select.include.push(P + name);
    for (const [ago, value, text = null, quality = "good"] of c.rows()) tables[table].push([ago, P + name, value, text, quality]);
  }
  return { tags, groups, tables };
}

const crossValues = (page) => page.locator("#trend-tip strong").allInnerTexts();
const gapTexts = (t, tag) => t.svg(tag).locator(".tr-gap-text text").allTextContents();

async function noNumber(page, t, node) {
  await t.open(t.query("NAN") + "&range=30d");
  check((await gapTexts(t, "NAN")).join() === "not a number", "a value that is not a number does not let the one before it hold, over 30 days: " + (await gapTexts(t, "NAN")));
  await t.point("NAN", 0.8);
  check((await t.tip()).includes("not a number"), "and the crosshair says so");
  await shot(page, "trends-not-a-number");
  await t.open(t.query("NAN") + "&" + ranged(node.now - 20 * DAY - 5 * MIN, node.now - 20 * DAY + 5 * MIN));
  check((await gapTexts(t, "NAN")).join() === "not a number", "nor in the rows themselves");
}

async function lastValue(page, t) {
  await t.open(t.query("PULSE") + "&range=30d");
  check((await t.card("PULSE").textContent()).includes("line: last value of 2 h"), "a long range of a group that writes on change shows the last values");
  await t.point("PULSE", 0.5);
  check((await crossValues(page)).join() === "0", "and not 50, the average of 0 for half an hour and 100 for a second: " + (await crossValues(page)));
  check((await t.tip()).includes("0 to 100"), "the lowest and the highest value are there");
}

async function heartbeat(page, t, node) {
  await t.open(t.query("STEADY", "BUSY") + "&" + ranged(node.now - 6 * HOUR, node.now - HOUR));
  check((await gapTexts(t, "STEADY")).join() === "no values", "a tag that did not change for hours has a gap only where the log group was stopped: " + (await gapTexts(t, "STEADY")));
  await t.point("STEADY", 0.3);
  check((await crossValues(page))[0] === "5", "and its value while another tag of the group moved: " + (await crossValues(page)));
  await t.point("STEADY", 0.7);
  check((await crossValues(page)).join() === "no values,no values", "but none in the hour without a row of any tag: " + (await crossValues(page)));
  await shot(page, "trends-heartbeat");
}

async function nobodyKnows(page, t, node) {
  await t.open(t.query("STEADY", "FILTERED", "WINDOW") + "&" + ranged(node.now - 6 * HOUR, node.now - HOUR));
  for (const [tag, dashed] of [["STEADY", false], ["FILTERED", true], ["WINDOW", true]]) {
    check(!!(await t.path(tag, "held")) === dashed, tag + ": the last value is " + (dashed ? "dashed where nobody knows whether it held" : "a line where it held"));
  }
  await t.point("FILTERED", 0.5);
  const spreads = await page.locator("#trend-tip .tr-tip-spread").allInnerTexts();
  check(spreads.join() === ",last value written,last value written", "the crosshair says that it is the last value written: " + spreads);
  check(await page.locator(".tr-swatch-held").isVisible(), "and the line below the charts what the dashes are");
  await shot(page, "trends-held");
}

async function notFound(page, t, node) {
  await t.open(t.query("LONELY") + "&" + ranged(node.now - 15 * MIN, node.now - 5 * MIN));
  check((await t.svg("LONELY").textContent()).includes("the last one before it was not found"), "a value that was not looked for any further is not said to be none");
  check((await t.notes()).includes("not looked for any further"), "and a note says why: " + (await t.notes()));
  await t.open(t.query("LONELY") + "&" + ranged(node.now - 19 * HOUR, node.now - 15 * HOUR));
  await t.point("LONELY", 0.5);
  check((await crossValues(page)).join() === "3" && !(await t.notes()), "where it was found it holds");
}

async function switchedOff(page, t) {
  await t.open(t.query("UNREAD") + "&range=8h");
  check((await t.notes()).includes("switched off"), "a tag that is switched off says so: " + (await t.notes()));
  await t.point("UNREAD", 0.7);
  const before = await crossValues(page);
  await t.point("UNREAD", 0.9);
  check([before, await crossValues(page)].join() === "6,no values", "and its last value does not go on up to now: " + before + ", " + (await crossValues(page)));
}

// a table so busy that the engine gives up when it is asked for more than three days of it at once
async function inPieces(page, t) {
  let running = 0, most = 0, refused = 0, answered = 0;
  const known = problems.length;
  const slow = async (route) => {
    const q = new URL(route.request().url()).searchParams;
    most = Math.max(most, running += 1);
    await new Promise((done) => setTimeout(done, 40));
    running -= 1;
    const refuse = Date.parse(q.get("to")) - Date.parse(q.get("from")) > 3 * DAY;
    if (refuse) refused += 1; else answered += 1;
    await (refuse ? route.fulfill({ status: 503, contentType: "application/json", body: '{"detail": "the read took too long"}' }) : route.continue());
  };
  await page.route("**/api/v1/history?*", slow);
  await t.open(t.query("PULSE", "NAN", "BUSY") + "&range=30d");
  check(refused > 0 && refused < 40 && !(await t.notes()), "a range that takes too long to read at once is read in pieces: " + refused + " refused, " + answered + " answered, " + (await t.notes()));
  check(most <= 2, "at most two reads at a time: " + most);
  await t.point("PULSE", 0.02);
  const first = await crossValues(page);
  await t.point("PULSE", 0.98);
  check([first[0], (await crossValues(page))[0]].join() === "0,0", "and all of it is there: " + first + ", " + (await crossValues(page)));
  await page.unroute("**/api/v1/history?*", slow);
  problems.push(...problems.splice(known).filter((p) => !/status of 503/.test(p)));
}

// the answers of the history wait for what the test does with them
async function whileLoading(page, t, node) {
  const said = async (tag) => (await t.svg(tag).textContent()) + " | " + (await t.label(tag));
  const save = page.locator("#trend-csv"), HISTORY = "**/api/v1/history?*";
  // no row in it, though there is one before it: the log group was stopped, or its last row is not from there
  for (const range of [[150, 130], [60 * 60, 50 * 60]]) {
    await t.open(t.query("BUSY") + "&" + ranged(node.now - range[0] * MIN, node.now - range[1] * MIN));
    const text = await said("BUSY");
    check(text.includes("No values in this range") && /: no values\.$/.test(text) && (await save.isEnabled()), "a range without a value says so, and tells no lowest and highest one: " + text);
  }
  const waiting = [];
  let hold = true;
  await page.route(HISTORY, (route) => { if (hold) waiting.push(route); else return route.continue(); });
  await page.evaluate((hash) => { location.hash = hash; }, "#/trends?" + t.query("BUSY") + "&" + ranged(node.now - 6 * HOUR, node.now - 5 * HOUR));
  await waitFor(() => waiting.length === 1, "the read");
  await t.painted();
  check(/loading…/.test(await said("BUSY")) && !/no values/i.test(await said("BUSY")), "while another range is read nothing says that there are no values: " + (await said("BUSY")));
  await waitFor(() => page.locator(".tr-wait").isVisible(), "the word that it is loading");
  check(await save.isDisabled(), "and what is not there cannot be saved");
  hold = false;
  await waiting[0].continue();
  await t.settled();
  await page.unroute(HISTORY);
  check(!!(await t.path("BUSY", "line")) && (await save.isEnabled()) && !(await page.locator(".tr-wait").isVisible()), "then the values are there");
}

async function whenItFails(page, t, node) {
  const HISTORY = "**/api/v1/history?*", fail = (route) => route.fulfill({ status: 502, contentType: "application/json", body: '{"detail": "the engine is away"}' });
  await t.open(t.query("BUSY") + "&range=8h");
  const line = await t.path("BUSY", "line");
  await page.route(HISTORY, fail);
  await waitFor(async () => (await t.notes()).includes("the engine is away"), "the error", 30000);
  check((await t.path("BUSY", "line")).length > 0.9 * line.length, "what was read stays on the screen when the next read fails");
  await page.evaluate((hash) => { location.hash = hash; }, "#/trends?" + t.query("BUSY") + "&" + ranged(node.now - 60 * HOUR, node.now - 50 * HOUR));
  await waitFor(async () => (await t.svg("BUSY").textContent()).includes("The history could not be read"), "the message that nothing was read");
  check(!/no values/i.test(await t.label("BUSY")), "and nothing says that there are no values: " + (await t.label("BUSY")));
  await page.unroute(HISTORY);
  await waitFor(async () => (await t.svg("BUSY").textContent()).includes("No values in this range"), "the next try", 30000);
  check(!(await t.notes()), "it is read as soon as it can be");
}

async function untilLater(page, t) {
  const now = Date.now(), end = async () => (await t.path("RAMP", "line")).match(/[\d.]+(?= [\d.]+$)/)[0];
  await t.open(t.query("RAMP") + "&" + ranged(now - 15 * SEC, now + 45 * SEC));
  const first = Number(await end());
  await waitFor(async () => Number(await end()) > first + 10, "the new rows", 30000);
  check(!(await page.locator(".tr-gap-text text").count()), "a range that ends after now goes on as the time does, with nothing said about what is to come");
}

async function cutOff(ctx, base) {
  const page = await ctx.newPage(), t = trendPage(page, base);
  watch(page, "cut off");
  const feeds = [], HISTORY = "**/api/v1/history*", fail = (route) => route.fulfill({ status: 502, contentType: "application/json", body: '{"detail": "the engine is away"}' });
  let away = false;
  await page.routeWebSocket(/\/api\/v1\/ws/, (ws) => { if (away) ws.close(); else { ws.connectToServer(); feeds.push(ws); } });
  await w.login(page, base);
  await page.route("**/api/v1/history/tags?limit=1", fail);
  await t.open(t.query("STEADY") + "&range=5m");
  await t.mode("live");
  await waitFor(async () => (await page.locator("#view-trends > .error").innerText()) === "the engine is away", "the error at the top", 15000);
  check(true, "an error is at the top");
  await page.unroute("**/api/v1/history/tags?limit=1");
  await waitFor(async () => !(await page.locator("#view-trends > .error").isVisible()), "the error to go", 30000);
  check(true, "and gone soon after the engine answers again");
  const ends = async () => { const p = await t.plot("STEADY"); return p.left - (await t.svg("STEADY").boundingBox()).x + p.width - Number((await t.path("STEADY", "line")).match(/([\d.]+) [\d.]+$/)[1]); };
  check(await ends() < 6, "the last value holds up to now: " + (await ends()));
  away = true;
  await page.route(HISTORY, fail);
  await feeds[feeds.length - 1].close();
  await t.mode("connecting…");
  await waitFor(async () => (await ends()) > 20, "the line that stays behind", 30000);
  check(true, "but not while nothing is heard from the engine, and the page does not say that it is live");
  away = false;
  await page.unroute(HISTORY);
  await t.mode("live");
  await waitFor(async () => (await ends()) < 6, "the line up to now", 30000);
  check(true, "and it goes on when the engine is back");
  await page.close();
}

// a source whose clock is an hour behind that of the engine
async function wrongClock(ctx, base) {
  const page = await ctx.newPage(), t = trendPage(page, base);
  watch(page, "wrong clock");
  await page.routeWebSocket(/\/api\/v1\/ws/, (ws) => {
    const engine = ws.connectToServer();
    engine.onMessage((text) => {
      const m = JSON.parse(text);
      for (const c of m.changes || []) c.source_ts = new Date(Date.parse(c.source_ts) - HOUR).toISOString();
      ws.send(JSON.stringify(m));
    });
  });
  await w.login(page, base);
  await t.open(t.query("LOOSE") + "&range=5m");
  // the places of the values: with the clock of the source all of them are at the left side
  const xs = async () => [...new Set((((await t.path("LOOSE", "line")) || "").match(/[ML][\d.]+/g) || []).map((x) => Math.round(Number(x.slice(1)))))];
  await waitFor(async () => (await xs()).length > 8, "the live values, one after the other", 30000);
  check(true, "live values are drawn when they came, one after the other, whatever the clock of the source says: " + (await xs()));
  await page.close();
}

// The session ends, and the dialog that asks for the password stands for a while. The clock of the page is moved for that; the
// engine's stays, so the page is then 111 seconds ahead of it. `feed`: with the live feed, or with the values asked for instead.
async function signedOut(ctx, base, feed) {
  const page = await ctx.newPage(), t = trendPage(page, base), sockets = [], reads = [], mode = feed ? "live" : "polling every 2 s";
  watch(page, "signed out");
  if (!feed) await page.addInitScript(() => { window.WebSocket = function () { throw new Error("no feed"); }; });
  page.on("websocket", (s) => sockets.push(s));
  page.on("request", (r) => { if (/\/history\?/.test(r.url())) reads.push(r); });
  await page.clock.install();
  await w.login(page, base);
  await t.open(t.query("RAMP") + "&range=5m");
  await t.mode(mode);
  await fetch(base + "/api/v1/logout", { method: "POST", headers: { "X-OpenTag-Session": await page.evaluate(() => sessionStorage.getItem("opentag.session")) } });
  await page.waitForSelector("#again", { state: "visible" });
  const opened = sockets.length;
  // the history and the log groups are asked for, and wait for the password
  await page.clock.runFor(61000);
  await page.clock.fastForward(50000);
  if (feed) check(sockets.length === opened, "the live feed is not tried while nobody is signed in: " + (sockets.length - opened));
  reads.length = 0;
  await page.fill("#again input[name=password]", w.PASSWORD);
  await page.keyboard.press("Enter");
  await waitFor(async () => (await page.innerText("#trend-mode")) === mode, "the values to come again", 10000);
  await waitFor(() => reads.length >= 1, "the read that waited", 15000);
  // the page knows the clock of the engine again when an answer is there; the log groups are asked for once a minute
  const late = async () => Math.round((Date.now() - Date.parse(/ to (\S+ [\d:]+)/.exec(await t.range())[1].replace(" ", "T"))) / 1000);
  let seconds = "";
  await waitFor(async () => Math.abs(seconds = await late()) <= 5, "the range to end now", 15000).catch((e) => { throw new Error(`${e.message}: it ends ${seconds} s ago`); });
  check(true, "the range ends now, and not some seconds away: " + seconds);
  await waitFor(() => reads.length >= 3, "what is new in the history", 60000);
  check(true, `the history is read as often as before, ${feed ? "with" : "without"} the live feed`);
  await page.close();
}

async function exactNumbers(page, t, node) {
  await t.open(t.query("ENERGY", "SERIAL") + "&" + ranged(node.now - 6 * HOUR, node.now - HOUR));
  await t.point("ENERGY", 0.3);
  check((await crossValues(page)).join() === "1234567.11,18446744073709551557", "the crosshair has the numbers of the rows: " + (await crossValues(page)));
  check((await t.label("ENERGY")).includes("lowest 1234567.11, highest 1234569.42"), "and so has the text of the chart: " + (await t.label("ENERGY")));
  await page.locator("#trend-table summary").click();
  const cells = async () => (await page.locator("#trend-table tbody td.num:visible").allInnerTexts()).map((x) => x.trim());
  await waitFor(async () => (await cells()).length > 1, "the table");
  check((await cells()).includes("1234567.11"), "and the table: " + (await cells()));
  await t.open(t.query("ENERGY") + "&" + ranged(node.now - 4.5 * HOUR, node.now - HOUR));
  await waitFor(async () => (await cells()).filter((x) => /^\d/.test(x)).join() === "1234569.42,1234567.11", "the value that held when the range began");
  check(true, "which has the value that held when the range began too");
  await page.locator("#trend-table summary").click();
}

async function manyBuckets(page, t, node) {
  await page.setViewportSize({ width: 2600, height: 900 });
  await t.open(t.query("NAN") + "&" + ranged(node.now - 25 * DAY, node.now - 25 * DAY + 99 * HOUR));
  await t.point("NAN", 0.99);
  check(!(await t.notes()) && /^[56]$/.test(await crossValues(page)), "a wide window has more than 1000 buckets: " + (await crossValues(page)) + " " + (await t.notes()));
  await page.setViewportSize({ width: 390, height: 800 });
  await t.open(t.query("PULSE") + "&" + ranged(node.now - 366 * DAY, node.now));
  check(!(await t.notes()) && !!(await t.path("PULSE", "line")), "a year on a phone, whose first bucket begins before it: " + (await t.notes()));
  await page.setViewportSize({ width: 1280, height: 900 });
}

async function main() {
  w.makeTmp();
  const node = await startNode("truth", world()), browser = await w.launch();
  try {
    w.setShooting(true);
    const ctx = await w.newContext(browser), page = await ctx.newPage(), t = trendPage(page, node.base);
    watch(page, "truth");
    await w.login(page, node.base);
    await page.setViewportSize({ width: 1280, height: 900 });
    await noNumber(page, t, node);
    await lastValue(page, t);
    await heartbeat(page, t, node);
    await nobodyKnows(page, t, node);
    await notFound(page, t, node);
    await switchedOff(page, t);
    await inPieces(page, t);
    await manyBuckets(page, t, node);
    await whileLoading(page, t, node);
    await whenItFails(page, t, node);
    await untilLater(page, t);
    await exactNumbers(page, t, node);
    await cutOff(ctx, node.base);
    await wrongClock(ctx, node.base);
    await signedOut(ctx, node.base, true);
    await signedOut(ctx, node.base, false);
  } finally {
    await browser.close();
  }
  if (problems.length) { console.error(problems.join("\n")); throw new Error(problems.length + " problem(s)"); }
  console.log("all checks passed");
}

main().then(() => w.cleanup(0)).catch((e) => { console.error(e); w.dump(); w.cleanup(1); });
