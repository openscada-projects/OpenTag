// Browser test: a trend on the Trends page says what is in the database and no more (docs/spec/history-api.md section 8, D-748). Each
// case is one that is easily drawn wrong. What was logged is written before the engine starts, so what must be seen is known.
//   PW_CHANNEL=chrome NODE_PATH=<dir with playwright-core> node tests/ui/trends_truth.js <opentag-engine binary> [screenshot-dir]
"use strict";
// live_world.js reads <engine> <simulator> [shots]; this test needs no simulator
process.argv.splice(3, 0, "unused");
const w = require("./live_world.js");
const { P, startNode, trendPage, ranged } = require("./trend_page.js");
const { check, shot, watch, problems } = w;

const SEC = 1000, MIN = 60 * SEC, HOUR = 60 * MIN, DAY = 24 * HOUR;
const CHANGE = { kind: "on_change" };

// Each case brings its tag, how it is logged, and what was logged: [ms before now, value, text, quality].
const cases = {
  // 5 or 6, and from 20 days ago on not a number: the logger writes that as an empty value of good quality
  NAN: { trigger: CHANGE, rows: () => [...Array(3000).keys()].map((i) => [25 * DAY - i * 2 * MIN, 5 + i % 2]).concat([[20 * DAY, null]]) },
  // 0, and once in half an hour 100 for a second
  PULSE: { trigger: CHANGE, rows: () => [...Array(1440).keys()].flatMap((i) => [[30 * DAY - i * 30 * MIN, 100], [30 * DAY - i * 30 * MIN - SEC, 0]]) },
};

function world() {
  const tags = [], groups = [], tables = {};
  for (const [name, c] of Object.entries(cases)) {
    const table = c.table || name.toLowerCase();
    tags.push({ name, address: c.address || "CONST(0)", dtype: c.dtype || "float64" });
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
  } finally {
    await browser.close();
  }
  if (problems.length) { console.error(problems.join("\n")); throw new Error(problems.length + " problem(s)"); }
  console.log("all checks passed");
}

main().then(() => w.cleanup(0)).catch((e) => { console.error(e); w.dump(); w.cleanup(1); });
