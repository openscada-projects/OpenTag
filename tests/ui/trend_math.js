// The arithmetic of the Trends page (engine/ui/trendmath.js), without a browser and without an engine: the address, the ticks of the
// axes, how history is asked for, what is a line and what a gap, joining stored and live values, and the CSV file.
//
//   node trend_math.js
//
// The times are read in a place where a day in spring has 23 hours.
"use strict";
process.env.TZ = "Europe/Berlin";
const assert = require("assert");
const path = require("path");
const math = require(path.join(__dirname, "..", "..", "engine", "ui", "trendmath.js"));

const problems = [];
function test(name, body) {
  try { body(); console.log("ok   " + name); } catch (e) { problems.push(name); console.log("FAIL " + name + "\n     " + String(e.message).split("\n").join("\n     ")); }
}

const T0 = Date.parse("2026-03-01T10:00:00Z");
const at = (s) => T0 + s * 1000;
const iso = (s) => new Date(at(s)).toISOString();
const row = (s, value, quality = "good", text = null) => ({ time: iso(s), value, text, quality });
const rows = (...list) => math.fromRows(list);
const bucket = (s, avg, more = {}) => {
  const b = { start: iso(s), min: avg, max: avg, avg, last: avg, count: avg === null ? 0 : 10, not_good: 0, quality: "good", ...more };
  return { end: b.quality === "good" ? b.last : null, ...b };
};
const EVERY = { writes: "interval", every_ms: 1000 };
const CHANGE = { writes: "on_change", heartbeat_ms: null, quality: "any" };
const drawn = (points, group, from, until, bool) => math.draw(points, math.manner(group, bool), at(from), at(until));
// a line with its times in seconds after T0
const widen = (points) => math.widen(points, math.manner(CHANGE));
const line = (run) => run.line.map(([t, v]) => [(t - T0) / 1000, v]);
const gaps = (d) => d.gaps.map((g) => [(g.from - T0) / 1000, (g.to - T0) / 1000, g.why, g.q]);

// ------------------------------------------------------------------ the address
test("the address gives back what was put into it", () => {
  const state = { tags: [{ tag: "Plant A/PLC1/100% & more=1", log: "" }, { tag: "Werk ä/P/Temp#2", log: "fast" }], range: "8h", from: 0, to: 0, one: true };
  assert.deepStrictEqual(math.parseQuery(math.formatQuery(state)), state);
  const fixed = { tags: [], range: "", from: at(0), to: at(60), one: false };
  assert.strictEqual(math.formatQuery(fixed), "from=2026-03-01T10:00:00.000Z&to=2026-03-01T10:01:00.000Z");
  assert.deepStrictEqual(math.parseQuery(math.formatQuery(fixed)), fixed);
});

test("an address that makes no sense is an hour of what does", () => {
  const none = { tags: [], range: "1h", from: 0, to: 0, one: false };
  for (const query of ["", undefined, "range=2h&view=three&x=%", "from=2026-03-01T10:00:00Z", "from=x&to=y", "from=2026-03-02T00:00:00Z&to=2026-03-01T00:00:00Z", "log=a"]) {
    assert.deepStrictEqual(math.parseQuery(query), none, String(query));
  }
  const many = Array.from({ length: 12 }, (_, i) => "tag=" + (i % 10)).join("&");
  assert.deepStrictEqual(math.parseQuery(many).tags.map((t) => t.tag), ["0", "1", "2", "3", "4", "5", "6", "7"], "eight, each once");
  const long = math.parseQuery("from=2020-01-01T00:00:00Z&to=2026-01-01T00:00:00Z");
  assert.strictEqual(long.to - long.from, 366 * 864e5, "no longer than the API reads");
});

// ------------------------------------------------------------------ axes
test("a value that is read off is not rounded before its decimal point", () => {
  const text = (v, axis) => math.numberText(v, axis);
  assert.deepStrictEqual([1234567.11, 1234567, 61.23000030517578, 1 / 3, -1234.5678, 98765432109.375, 0, 1e-7, 2.5e-7, 2 ** 53].map((v) => text(v)),
    ["1234567.11", "1234567", "61.23", "0.333333", "-1234.57", "98765432109.38", "0", "1e-7", "2.5e-7", "9007199254740992"]);
  // a small change of a large number, whose axis has five decimals
  assert.deepStrictEqual([text(1234.567891, 5), text(1234.567891)], ["1234.567891", "1234.57"]);
  assert.deepStrictEqual([text(NaN), text(-Infinity)], ["NaN", "-Infinity"]);
});

test("the ticks of a value axis are round and hold every value", () => {
  assert.deepStrictEqual(math.valueTicks(0.3, 9.7, 5), { lo: 0, hi: 10, step: 2, ticks: [0, 2, 4, 6, 8, 10], decimals: 0 });
  assert.deepStrictEqual(math.valueTicks(-0.02, 0.05, 4).ticks, [-0.02, 0, 0.02, 0.04, 0.06]);
  // the last two rows of each: a large number that changes a little, and values that differ in the last digit of a float64 only
  const pairs = [[5, 5], [0, 0], [-1e-7, 1e-7], [1e9, 1e9 + 1], [-273.15, 1200], [0, 65535], [1e-5, 1.02e-5], [0, 2 ** 64], [-(2 ** 63), -(2 ** 63) + 2 ** 20],
                 [123456789012.01, 123456789012.07], [9007199254740000, 9007199254740100], [1e15 + 1, 1e15 + 3],
                 [1.0999999999999999, 1.1], [0.3, 0.30000000000000004], [70.1, 70.10000000000001], [100, 100.00000000000001]];
  for (const [lo, hi] of pairs) for (const count of [3, 4, 6]) {
    const axis = math.valueTicks(lo, hi, count);
    assert(axis.lo <= lo && axis.hi >= hi && axis.hi > axis.lo && axis.ticks.length >= 2 && axis.ticks.length <= 8, JSON.stringify([lo, hi, axis]));
    const labels = axis.ticks.map((v) => math.axisNumber(v, axis));
    assert.strictEqual(new Set(labels).size, labels.length, "each tick has its own label: " + labels);
  }
});

test("numbers of an axis are written in one way", () => {
  const labels = (lo, hi) => { const a = math.valueTicks(lo, hi, 4); return a.ticks.map((v) => math.axisNumber(v, a)); };
  assert.deepStrictEqual(labels(0, 1), ["0.0", "0.5", "1.0"]);
  assert.deepStrictEqual(labels(0, 8000), ["0", "2000", "4000", "6000", "8000"]);
  assert.deepStrictEqual(labels(0, 60000), ["0k", "20k", "40k", "60k"]);
  assert.deepStrictEqual(labels(1e6, 1.2e6), ["1.00M", "1.05M", "1.10M", "1.15M", "1.20M"]);
  assert.deepStrictEqual(labels(123456789012.01, 123456789012.07), ["123.45678901200G", "123.45678901202G", "123.45678901204G", "123.45678901206G", "123.45678901208G"]);
  assert.deepStrictEqual(labels(1e15, 1.2e15), ["1.00e+15", "1.05e+15", "1.10e+15", "1.15e+15", "1.20e+15"]);
});

test("the ticks of the time are full hours and midnights of this computer", () => {
  const local = (list) => list.map((t) => { const d = new Date(t); return [d.getDate(), d.getHours(), d.getMinutes(), d.getSeconds()].join(" "); });
  const five = math.timeTicks(at(3), at(303), 6);
  assert.deepStrictEqual([five.step, local(five.ticks)], [60000, ["1 11 1 0", "1 11 2 0", "1 11 3 0", "1 11 4 0", "1 11 5 0"]]);
  // the night in which the clocks go from 2 to 3: every six hours, and every day at midnight
  const spring = Date.parse("2026-03-28T12:00:00+01:00");
  assert.deepStrictEqual(local(math.timeTicks(spring, spring + 24 * 36e5, 4).ticks), ["28 12 0 0", "28 18 0 0", "29 0 0 0", "29 6 0 0", "29 12 0 0"]);
  const days = math.timeTicks(spring, spring + 5 * 864e5, 6);
  assert.deepStrictEqual(local(days.ticks), ["29 0 0 0", "30 0 0 0", "31 0 0 0", "1 0 0 0", "2 0 0 0"]);
  // a few seconds have their ticks at the end of an hour as at its beginning
  for (const minute of [0, 33, 34, 59]) assert.strictEqual(math.timeTicks(at(minute * 60), at(minute * 60 + 10), 12).ticks.length, 11, "minute " + minute);
  // never more than asked for, on any range
  for (const ms of [1e3, 7e3, 3e5, 36e5, 864e5, 7 * 864e5, 30 * 864e5, 366 * 864e5]) {
    for (const count of [2, 4, 9]) assert(math.timeTicks(at(0), at(0) + ms, count).ticks.length <= count + 1, ms + " in " + count);
  }
});

// ------------------------------------------------------------------ what is asked for
test("a short range is read as it was written and a long one in buckets", () => {
  const plan = (range, width, group) => math.plan(math.rangeMs(range), width, group);
  assert.deepStrictEqual(plan("15m", 1000, EVERY), { mode: "rows", interval_s: 0, limit: 4000, else_s: 2 });
  assert.deepStrictEqual(plan("8h", 1000, EVERY), { mode: "buckets", interval_s: 60 });
  assert.deepStrictEqual(plan("30d", 1000, EVERY), { mode: "buckets", interval_s: 7200 });
  assert.deepStrictEqual(plan("30d", 300, EVERY), { mode: "buckets", interval_s: 21600 }, "a narrow chart needs fewer");
  assert.deepStrictEqual(plan("30d", 1000, { writes: "interval", every_ms: 3600000 }).mode, "rows", "720 rows");
  // how often a value changes is not known before
  assert.deepStrictEqual(plan("30d", 1000, CHANGE), { mode: "rows", interval_s: 0, limit: 2000, else_s: 7200 });
  assert.deepStrictEqual(plan("1h", 1000, null).mode, "live");
  // within the limits of the API: 5000 buckets a page
  for (const width of [50, 390, 1280, 4000]) {
    for (const [name, ms] of math.RANGES.concat([["", math.MAX_RANGE]])) {
      const p = math.plan(ms, width, { writes: "interval", every_ms: 100 });
      if (p.mode === "buckets") assert(ms / 1000 / p.interval_s <= 5000, name + " at " + width);
    }
  }
});

test("of several log groups the finest is shown that writes now and keeps the range", () => {
  const group = (id, more) => ({ id, enabled: true, retain_days: null, writes: "interval", every_ms: 1000, ...more });
  const best = (range, ...groups) => (math.finest(groups, math.rangeMs(range)) || {}).id;
  const fast = group("fast", { retain_days: 2 }), slow = group("slow", { every_ms: 60000 }), change = group("change", { writes: "on_change", every_ms: null });
  assert.deepStrictEqual([best("1h", slow, change, fast), best("30d", slow, fast), best("30d", slow, change, fast)], ["fast", "slow", "change"]);
  assert.strictEqual(best("1h", group("off", { enabled: false }), slow), "slow", "one that is switched off comes last");
  assert.strictEqual(best("1h", group("rises", { writes: "condition", every_ms: null }), slow), "slow");
  assert.strictEqual(best("1h"), undefined);
});

test("times are written in the time of this computer, and say which that is", () => {
  const t = Date.parse("2026-07-01T22:03:04.050Z");
  assert.deepStrictEqual([math.stamp(t), math.fine(t), math.fine(t - 50), math.forInput(t), math.zone(t)],
    ["2026-07-02 00:03:04", "2026-07-02 00:03:04.050", "2026-07-02 00:03:04", "2026-07-02T00:03:04", "UTC+02:00"]);
  assert.strictEqual(math.zone(Date.parse("2026-01-01T00:00:00Z")), "UTC+01:00");
  // the night in which 02:30 comes twice, and a year with a summer
  const text = (from, to, time) => { const x = Date.parse(time); return math.zoned({ from: Date.parse(from), to: Date.parse(to) }, x, math.stamp(x)).slice(11); };
  assert.deepStrictEqual(["2026-10-25T00:30:00Z", "2026-10-25T01:30:00Z"].map((x) => text("2026-10-24T22:00:00Z", "2026-10-25T06:00:00Z", x)), ["02:30:00 UTC+02:00", "02:30:00 UTC+01:00"]);
  assert.deepStrictEqual(["2026-02-01T12:00:00Z", "2026-07-01T12:00:00Z"].map((x) => text("2026-01-01T00:00:00Z", "2026-12-01T00:00:00Z", x)), ["13:00:00", "14:00:00 UTC+02:00"]);
  assert.deepStrictEqual([math.splitTag("Plant A/PLC1/Pump.Speed"), math.shortName("Plant A/PLC1/Pump.Speed")], [["Plant A/PLC1", "Pump.Speed"], "Pump.Speed"]);
});

// ------------------------------------------------------------------ lines and gaps
test("a group that writes by time has a gap where rows are missing, not where one is late", () => {
  const points = rows(row(0, 1), row(1, 2), row(3, 3), row(4, 4), row(10, 5), row(11, 6));
  const d = drawn(points, EVERY, 0, 12);
  assert.deepStrictEqual(d.runs.map(line), [[[0, 1], [1, 2], [3, 3], [4, 4]], [[10, 5], [11, 6]]]);
  assert.deepStrictEqual(gaps(d), [[4, 10, "none", ""]]);
  // before the first row and after the last one as well
  assert.deepStrictEqual(gaps(drawn(rows(row(20, 1)), EVERY, 0, 60)), [[0, 20, "none", ""], [20, 60, "none", ""]]);
  assert.deepStrictEqual(drawn(rows(row(20, 1)), EVERY, 0, 60).dots.length, 1, "a lonely value is a dot");
  // a group with a run window is silent on purpose
  assert.deepStrictEqual(gaps(drawn(points, { ...EVERY, run_window: true }, 0, 12)), []);
});

test("rows from before the interval of the group was made shorter are no gaps", () => {
  // a row a minute with one missing, then a row a second
  const points = rows(...[0, 60, 120, 240, 300, 360].map((s) => row(s, 1)), ...[361, 362, 363].map((s) => row(s, 2)));
  const d = drawn(points, EVERY, 0, 363);
  assert.deepStrictEqual([d.runs.length, d.dots.length, gaps(d)], [1, 0, []], "nor is one that is missing among them");
  const late = drawn(rows(...[0, 60, 120, 420, 480, 540].map((s) => row(s, 1))), EVERY, 0, 540);
  assert.deepStrictEqual([late.runs.length, gaps(late)], [2, [[120, 420, "none", ""]]], "a long silence among them is");
  const said = (s, bool) => { const r = math.valueAt(points, math.manner(EVERY, bool), at(s), at(363)); return r && r.v; };
  assert.deepStrictEqual([said(30), said(45, true), said(362.4)], [1, 1, 2]);
  // among rows that come every second each hole is one, at the end as well
  assert.deepStrictEqual(gaps(drawn(rows(...[0, 1, 2, 9, 16, 17, 18].map((s) => row(s, 1))), EVERY, 0, 30)), [[2, 9, "none", ""], [9, 16, "none", ""], [18, 30, "none", ""]]);
});

test("the last value of a group that writes on change holds, up to now", () => {
  const points = rows(row(-3600, 7), row(10, 1), row(50, 2));
  const d = drawn(points, CHANGE, 0, 100);
  assert.deepStrictEqual(d.runs.map(line), [[[-3600, 7], [10, 7], [10, 1], [50, 1], [50, 2], [100, 2]]]);
  assert.deepStrictEqual(d.gaps, []);
});

test("with a heartbeat the last value holds until no tag of the group has a row", () => {
  // the heartbeat is a row of the group: a tag that stays as it is has none while another one moves
  const HEART = { ...CHANGE, heartbeat_ms: 10000 }, points = rows(row(0, 1), row(100, 2));
  const how = (group, ...list) => math.manner(group, false, math.silences(list.map(([from, to]) => ({ from: iso(from), to: to === null ? null : iso(to) }))));
  const draw = (h, from, until, of = points) => math.draw(of, h, at(from), at(until));
  assert.deepStrictEqual([draw(how(HEART), 0, 105).runs.map(line), draw(how(HEART), 0, 105).gaps], [[[[0, 1], [100, 1], [100, 2], [105, 2]]], []]);
  // the group stopped at 40 and went on at 90: when it does it writes every tag, so nothing is known up to 100
  const stopped = how(HEART, [40, 90]);
  assert.deepStrictEqual([draw(stopped, 0, 105).runs.map(line), gaps(draw(stopped, 0, 105))], [[[[0, 1], [40, 1]], [[100, 2], [105, 2]]], [[40, 100, "none", ""]]]);
  assert.deepStrictEqual([30, 70, 95, 102].map((s) => { const r = math.valueAt(points, stopped, at(s), at(105)); return r && r.v; }), [1, null, null, 2]);
  // still silent; bad before; and as it should be with a run window
  assert.deepStrictEqual(gaps(draw(how(HEART, [100, null]), 0, 300)), [[100, 300, "none", ""]]);
  assert.deepStrictEqual(gaps(draw(stopped, 0, 90, rows(row(0, null, "stale")))), [[0, 40, "bad", "stale"], [40, 90, "none", ""]]);
  assert.deepStrictEqual(draw(how({ ...HEART, run_window: true }, [40, 90]), 0, 105).gaps, []);
  // what held before a silence is not in the band after it
  const buckets = math.fromBuckets([bucket(0, 1), bucket(300, 5)], 60, true);
  assert.deepStrictEqual([math.widen(buckets, how(HEART, [59, 301]))[1].lo, math.widen(buckets, how(HEART))[1].lo], [5, 1]);
});

test("a last value of which nobody knows whether it held is told apart from one that did", () => {
  const held = (d) => d.held.map((h) => [(h.from - T0) / 1000, (h.to - T0) / 1000, h.v]);
  const points = rows(row(0, 1), row(40, 2), row(50, 2));
  assert.deepStrictEqual(held(drawn(points, { ...CHANGE, quality: "any", run_window: false }, 0, 60)), []);
  // rows that are not good are not written, or none is while the run window is closed
  for (const group of [{ ...CHANGE, quality: "good" }, { ...CHANGE, quality: "any", run_window: true }]) {
    const d = drawn(points, group, 0, 60);
    assert.deepStrictEqual([d.runs.map(line), held(d), d.dots.length, d.gaps], [[[[0, 1]], [[40, 1], [40, 2]], [[50, 2], [50, 2]], [[60, 2]]], [[0, 40, 1], [40, 50, 2], [50, 60, 2]], 0, []]);
  }
  // with a heartbeat a closed window has no rows of any tag, and between two rows it was open
  assert.deepStrictEqual(held(drawn(points, { ...CHANGE, quality: "any", run_window: true, heartbeat_ms: 1000 }, 0, 60)), []);
  // a bucket has rows, what is between two of them has none
  const d = drawn(math.fromBuckets([bucket(0, 1), bucket(60, 2), bucket(300, 3)], 60, true), { ...CHANGE, quality: "good" }, 0, 360);
  assert.deepStrictEqual([held(d), d.runs.map(line)], [[[120, 300, 2]], [[[0, 1], [60, 1]], [[60, 1], [60, 2], [120, 2]], [[300, 2], [300, 3], [360, 3]]]]);
});

test("a long range is read in pieces that take about a second and a half", () => {
  const H = 3600e3, end = 30 * 24 * H;
  assert.strictEqual(math.pace(10 * H, 3000), 5 * H);
  assert.strictEqual(math.pace(10 * H, 100), 150 * H);
  // up to the end of a bucket, and to the end of the range when little is left
  assert.deepStrictEqual([math.pieceEnd(0, 10.4 * H, end, 7200), math.pieceEnd(20 * H, 7 * H, end, 0), math.pieceEnd(0, 0.9 * end, end, 7200), math.pieceEnd(0, 99 * end, end, 0)], [10 * H, 27 * H, end, end]);
  assert.strictEqual(math.pieceEnd(4 * H, 1, end, 7200), 6 * H, "a bucket at least");
});

test("the silent stretches are asked for as long as they can be seen, and renewed at their end", () => {
  const seconds = (group, interval_s, ms) => math.beat(group, { interval_s }, ms);
  assert.deepStrictEqual([seconds(CHANGE, 0, 36e5), seconds({ heartbeat_ms: 1000 }, 0, 36e5), seconds({ heartbeat_ms: 60000 }, 0, 36e5), seconds({ heartbeat_ms: 60000 }, 7200, 30 * 864e5)], [0, 15, 150, 10800]);
  const s = (from, to) => ({ from, to });
  assert.deepStrictEqual(math.renewSilences([s(1, 3), s(5, 8), s(9, Infinity)], [s(7, 8), s(9, 12)], 8), [s(1, 3), s(7, 8), s(9, 12)]);
});

test("a stretch of bad quality is a gap that says so, whatever the group does", () => {
  const points = rows(row(0, 1), row(1, null, "bad_comm"), row(2, null, "bad_comm"), row(3, 5, "stale"), row(4, 2), row(5, 3));
  assert.deepStrictEqual(gaps(drawn(points, EVERY, 0, 6)), [[1, 3, "bad", "bad_comm"], [3, 4, "bad", "stale"]]);
  assert.deepStrictEqual(drawn(points, EVERY, 0, 6).runs.map(line), [[[0, 1]], [[4, 2], [5, 3]]]);
  const change = drawn(rows(row(0, 1), row(10, null, "bad_comm"), row(90, 2)), CHANGE, 0, 100);
  assert.deepStrictEqual(change.runs.map(line), [[[0, 1], [10, 1]], [[90, 2], [100, 2]]]);
  assert.deepStrictEqual(gaps(change), [[10, 90, "bad", "bad_comm"]]);
  // still bad now
  assert.deepStrictEqual(gaps(drawn(rows(row(0, 1), row(10, null, "bad_comm")), CHANGE, 0, 100)), [[10, 100, "bad", "bad_comm"]]);
  // bad, and then the node stopped: that is not known to be bad
  assert.deepStrictEqual(gaps(drawn(rows(row(0, 1), row(1, null, "bad_comm")), EVERY, 0, 100)), [[1, 2, "bad", "bad_comm"], [2, 100, "none", ""]]);
});

test("a value that is no number is a stretch that says so, in rows and in buckets", () => {
  // the logger writes it as an empty value of good quality; a text has a text
  const points = rows(row(0, 5), row(10, null), row(90, 6)), change = drawn(points, CHANGE, 0, 100);
  assert.deepStrictEqual([change.runs.map(line), gaps(change)], [[[[0, 5], [10, 5]], [[90, 6], [100, 6]]], [[10, 90, "bad", math.NAN]]]);
  assert.deepStrictEqual(math.valueAt(points, math.manner(CHANGE), at(50), at(100)), { q: math.NAN });
  assert.deepStrictEqual(gaps(drawn(rows(row(0, null, "good", "on")), CHANGE, 0, 100)), []);
  // the last number of the bucket is 5, but it did not end with it
  const long = math.fromBuckets([bucket(0, 5, { end: null }), bucket(300, 6)], 60), d = drawn(long, CHANGE, 0, 360);
  assert.deepStrictEqual([gaps(d), math.valueAt(long, math.manner(CHANGE), at(200), at(360))], [[[60, 300, "bad", math.NAN]], { q: math.NAN }]);
  assert.strictEqual(math.extent([long[0]], math.manner(CHANGE), at(200), at(300)), null);
  assert.deepStrictEqual([null, 1].map((v) => math.fromLive(at(0), v, "good").nan), [true, false]);
});

test("a value written only when a condition turns true stands alone", () => {
  const rising = drawn(rows(row(0, 1), row(100, 2)), { writes: "condition", every_ms: null }, 0, 200);
  assert.deepStrictEqual([rising.dots.map((d) => d[1]), rising.gaps, rising.runs.every((r) => r.line.length === 1)], [[1, 2], [], true]);
  const held = drawn(rows(row(0, 1), row(1, 2), row(100, 3), row(101, 4)), { writes: "condition", every_ms: 1000 }, 0, 200);
  assert.deepStrictEqual([held.runs.length, held.gaps], [2, []], "between two times the condition held nothing is missing");
});

test("the row before a range is a value of the range only when its line goes on in it", () => {
  const range = (group, silent, until, ...list) => math.extent(rows(...list), math.manner(group, false, silent), at(0), at(until));
  assert.deepStrictEqual(range(CHANGE, null, 60, row(-60, 7)), [7, 7], "it held");
  assert.deepStrictEqual(range(CHANGE, null, 60, row(-60, 7), row(0, 5)), [5, 5], "until another came");
  assert.deepStrictEqual([range(EVERY, null, 60, row(-60, 7)), range(CHANGE, [{ from: at(-50), to: at(-40) }], 60, row(-60, 7)),
                          range({ writes: "condition", every_ms: null }, null, 60, row(-60, 7)), range(CHANGE, null, -10, row(-60, 7))], [null, null, null, null]);
  assert.deepStrictEqual(range(EVERY, null, 60, row(-0.5, 7), row(0.5, 5)), [5, 7], "the line between the two is in the range");
});

test("a bool goes up and down at once", () => {
  const d = drawn(rows(row(0, 0), row(1, 1), row(2, 1), row(3, 0)), EVERY, 0, 3, true);
  assert.deepStrictEqual(line(d.runs[0]), [[0, 0], [1, 0], [1, 1], [2, 1], [2, 1], [3, 1], [3, 0]]);
});

test("a peak shorter than a bucket is in the band and on the axis", () => {
  const points = math.fromBuckets([bucket(0, 10), bucket(60, 12, { min: 9, max: 95 }), bucket(120, 11)], 60);
  const d = drawn(points, EVERY, 0, 180);
  assert.deepStrictEqual(line(d.runs[0]), [[30, 10], [90, 12], [150, 11]], "the averages, in the middle of the buckets");
  assert.deepStrictEqual(d.runs[0].band.slice(2, 4).map((b) => b.slice(1)), [[9, 95], [9, 95]]);
  assert.deepStrictEqual(math.extent(points, math.manner(EVERY), at(0), at(180)), [9, 95]);
});

test("buckets without rows are a gap for a group that writes by time and the last value for one that writes on change", () => {
  const points = math.fromBuckets([bucket(0, 10, { last: 14 }), bucket(300, 20, { last: 25 })], 60);
  const time = drawn(points, EVERY, 0, 360);
  assert.deepStrictEqual([time.runs.map(line), gaps(time)], [[[[30, 10]], [[330, 20]]], [[60, 300, "none", ""]]]);
  const change = drawn(math.fromBuckets([bucket(0, 10, { last: 14 }), bucket(300, 20, { last: 25 })], 60, true), CHANGE, 0, 400);
  assert.deepStrictEqual([change.runs.map(line), change.gaps], [[[[0, 14], [300, 14], [300, 25], [400, 25]]], []]);
});

test("a bucket of a group that writes on change is its last value, and has in its band what held when it began", () => {
  // 0, and once in half an hour 100 for a second: the average of the rows is 50
  const pulse = widen(rows(row(-60, 0)).concat(math.fromBuckets([bucket(0, 50, { min: 0, max: 100, last: 0 }), bucket(7200, 50, { min: 0, max: 100, last: 0 })], 7200, true)));
  assert.deepStrictEqual(pulse.slice(1).map((p) => [p.v, p.lo, p.hi]), [[0, 0, 100], [0, 0, 100]]);
  // 100 for days, and 10 since the middle of the second bucket: its only row says 10
  const fell = widen(rows(row(-60, 100)).concat(math.fromBuckets([bucket(7200, 10), bucket(14400, 12)], 7200, true)));
  assert.deepStrictEqual(fell.map((p) => [p.v, p.lo, p.hi]), [[100, 100, 100], [10, 10, 100], [12, 10, 12]]);
  assert.deepStrictEqual(widen(fell).map((p) => p.hi), [100, 100, 12], "what is widened again stays as it is");
  assert.deepStrictEqual(math.rowsOf([{ tag: "a", points: fell }], at(0), at(20000)).map((r) => [r.value, r.lo, r.hi]), [[10, 10, 100], [12, 10, 12]]);
  // nothing held when it began: bad before, or not a number
  assert.strictEqual(widen(rows(row(0, null, "stale")).concat(math.fromBuckets([bucket(60, 5)], 60, true)))[1].hi, 5);
});

test("a bucket that ended bad does not hold, and one that was bad in part says so", () => {
  const points = math.fromBuckets([bucket(0, 10, { not_good: 1, quality: "bad_comm" }), bucket(300, 20), bucket(360, null, { not_good: 5, quality: "stale" }),
                                   bucket(420, 5, { not_good: 2 }), bucket(480, 6)], 60);
  assert.deepStrictEqual(gaps(drawn(points, CHANGE, 0, 540)),
                         [[0, 60, "part", ""], [60, 300, "bad", "bad_comm"], [360, 420, "bad", "stale"], [420, 480, "part", ""]]);
  // the next bucket goes on with good values: the line is not cut
  const next = math.fromBuckets([bucket(0, 1, { not_good: 1, quality: "bad_comm" }), bucket(60, 2)], 60);
  assert.strictEqual(drawn(next, CHANGE, 0, 120).runs.length, 1);
});

test("nothing is drawn after the time up to which something is known", () => {
  const d = drawn(rows(row(0, 1), row(50, 2)), CHANGE, 0, 20);
  assert.deepStrictEqual(d.runs.map(line), [[[0, 1], [20, 1]]]);
  assert.deepStrictEqual(math.valueAt(rows(row(0, 1)), math.manner(CHANGE), at(30), at(20)), null);
});

// ------------------------------------------------------------------ stored and live
test("live values follow the stored ones and give way to them", () => {
  const live = [1, 2, 3].map((s) => math.fromLive(at(s), s * 10, "good"));
  assert.deepStrictEqual(math.join([], live).length, 3);
  const joined = math.join(rows(row(0, 5), row(2, 21)), live);
  assert.deepStrictEqual(joined.map((p) => p.v), [5, 21, 30]);
  // the stored rows come some seconds late: that is no gap
  assert.deepStrictEqual(drawn(math.join(rows(row(0, 1)), [math.fromLive(at(5), 2, "good")]), EVERY, 0, 6).gaps, []);
  // what is asked again takes the place of what was there
  const again = math.renew(math.fromBuckets([bucket(0, 1), bucket(60, 2)], 60), math.fromBuckets([bucket(60, 3), bucket(120, 4)], 60));
  assert.deepStrictEqual(again.map((p) => p.v), [1, 3, 4]);
});

test("a live value is a number, a bool, a text or nothing", () => {
  const live = (v, q = "good") => { const p = math.fromLive(at(0), v, q); return [p.v, p.text, p.bad]; };
  assert.deepStrictEqual([live(1.5), live(true), live("on"), live([1, 2]), live(3, "stale"), live(null, "bad_comm")],
                         [[1.5, undefined, 0], [1, undefined, 0], [null, "on", 0], [null, "[1,2]", 0], [null, undefined, 1], [null, undefined, 1]]);
});

test("what happened while the live feed was away is a gap", () => {
  const points = [math.fromLive(at(0), 1, "good"), math.lostAt(at(10)), math.fromLive(at(30), 1, "good")];
  const d = drawn(points, null, 0, 40);
  assert.deepStrictEqual([d.runs.map(line), gaps(d)], [[[[0, 1], [10, 1]], [[30, 1], [40, 1]]], [[10, 30, "none", ""]]]);
  assert.deepStrictEqual([5, 20, 35].map((s) => { const r = math.valueAt(points, math.manner(null), at(s), at(40)); return r && r.v; }), [1, null, 1]);
  assert.strictEqual(math.rowsOf([{ tag: "a", points }], at(0), at(40)).length, 2);
});

test("a page that stays open keeps a bounded number of points, with every peak and every gap", () => {
  let points = [];
  for (let s = 0; s < 50000; s++) {
    points.push(s === 100 ? math.fromLive(at(s), null, "bad_comm") : math.fromLive(at(s), s === 777 ? 1000 : s % 10, "good"));
    points = math.thin(points, 500);
    assert(points.length <= 500);
  }
  assert.strictEqual(points[0].t, at(0), "from the time the page was opened");
  assert.strictEqual(Math.max(...points.map((p) => p.hi === null ? 0 : p.hi)), 1000);
  assert.deepStrictEqual(points.filter((p) => p.v === null).map((p) => p.q), ["bad_comm"]);
  assert(points.every((p, i) => i === 0 || p.t > points[i - 1].e), "in order and apart");
  // also when nothing can be put together
  let broken = [];
  for (let s = 0; s < 3000; s++) broken = math.thin(broken.concat([math.fromLive(at(s), s % 2 ? 1 : null, s % 2 ? "good" : "stale")]), 100);
  assert(broken.length <= 100);
});

test("of what left the range the last point is kept", () => {
  assert.deepStrictEqual(math.trim(rows(row(0, 1), row(1, 2), row(5, 3)), at(3)).map((p) => p.v), [2, 3]);
  assert.deepStrictEqual(math.trim([], at(3)), []);
});

// ------------------------------------------------------------------ the crosshair
test("the crosshair stands on a value and tells what is known there", () => {
  const points = rows(row(0, 1), row(10, 2), row(20, null, "bad_comm"), row(30, 4));
  assert.strictEqual(math.snap(points, at(14), at(0), at(40)), at(10));
  assert.strictEqual(math.snap([], at(14), at(0), at(40)), null);
  const change = (s) => { const r = math.valueAt(points, math.manner(CHANGE), at(s), at(40)); return r && (r.p ? [r.v, r.held] : r.q); };
  assert.deepStrictEqual([-1, 5, 10, 25, 35, 41].map(change), [null, [1, true], [2, false], "bad_comm", [4, true], null]);
  const every = (s) => { const r = math.valueAt(rows(row(0, 1), row(1, 2), row(50, 3)), math.manner(EVERY), at(s), at(60)); return r && r.v; };
  assert.deepStrictEqual([0.4, 0.7, 25, 50].map(every), [1, 2, null, 3]);
});

// ------------------------------------------------------------------ the file
test("the file has the names of the columns, ISO times and what a bucket says", () => {
  const list = [
    { tag: "Plant A/PLC1/LEVEL", points: math.fromBuckets([bucket(0, 1.5, { min: 1, max: 2, count: 2, not_good: 58 }), bucket(60, null, { quality: "stale", not_good: 3 })], 60), bool: false },
    { tag: 'Plant A/PLC1/"Batch", old', points: rows(row(-5, null, "good", "before"), row(30, null, "good", "=1+1")), bool: false },
    { tag: "Plant A/PLC1/RUN", points: [math.fromLive(at(0), true, "good")], bool: true },
  ];
  assert.strictEqual(math.csv(list, at(0), at(120)), [
    "time,tag,value,min,max,quality,interval_s,source,count,not_good",
    "2026-03-01T10:00:00.000Z,Plant A/PLC1/LEVEL,1.5,1,2,good,60,history,2,58",
    "2026-03-01T10:00:00.000Z,Plant A/PLC1/RUN,1,,,good,,live,,",
    "2026-03-01T10:00:30.000Z,\"Plant A/PLC1/\"\"Batch\"\", old\",'=1+1,,,good,,history,,",
    "2026-03-01T10:01:00.000Z,Plant A/PLC1/LEVEL,,,,stale,60,history,0,3",
    ""].join("\r\n"));
});

test("what held when the range began is in the file, with the time it was written", () => {
  const points = rows(row(-90, 7), row(-60, 1), row(30, 2)), how = math.manner(CHANGE), silent = [{ from: at(-50), to: at(-40) }];
  const values = (list) => math.rowsOf([{ tag: "a", points, until: at(60), ...list }], at(0), at(60)).map((r) => [r.t - at(0), r.value]);
  assert.deepStrictEqual(values({ how }), [[-60000, 1], [30000, 2]]);
  assert.deepStrictEqual(values({ how, points: rows(row(-60, null, "bad_comm")) }), [[-60000, null]], "bad is what held");
  assert.deepStrictEqual(values({ how, points: rows(row(-60, 1), row(0, 3)) }), [[0, 3]], "a row at the beginning ends it");
  // nothing holds in a group that writes by time, in a silent stretch, and of a tag that is switched off
  assert.deepStrictEqual([values({ how: math.manner(EVERY) }), values({ how: math.manner(CHANGE, false, silent) }), values({ how, until: at(-60) })],
                         [[[30000, 2]], [[30000, 2]], [[30000, 2]]]);
});

test("a large integer is a number in the file, whatever its sign", () => {
  const points = rows(row(0, -(2 ** 63), "good", "-9223372036854775808"), row(1, 2 ** 63, "good", "9223372036854775807"), row(2, null, "good", "-2+3"));
  const values = math.csv([{ tag: "a", points, bool: false }], at(0), at(9)).trimEnd().split("\r\n").slice(1).map((l) => l.split(",")[2]);
  assert.deepStrictEqual(values, ["-9223372036854775808", "9223372036854775807", "'-2+3"]);
});

console.log(problems.length ? "\n" + problems.length + " problem(s)" : "\nall checks passed");
process.exit(problems.length ? 1 : 0);
