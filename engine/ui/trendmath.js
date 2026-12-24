// The arithmetic of the Trends page: ranges, ticks, how history is asked for, and what of it is a line and what a gap. Plain
// functions without a page, so tests/ui/trend_math.js runs them in Node. trendplot.js draws what they return, trends.js is the page.
//
// A point is what one row or one bucket says:
//   t, e     its time in ms, and for a bucket its end (a row has e === t)
//   v        the value that is drawn (the average of a bucket, or its last value), null when there was no good number
//   lo, hi   the least and the greatest value
//   end      the value of its last row, which holds until the next point; null when that row had no good number
//   n, bad   how many good values it stands for, how many rows of another quality
//   q        the quality of its last row; nan: that is good and the value was no finite number; text: the text of a tag that has none
//   live     it came by the live feed and is not from the database (yet); lost: the feed broke off here
(function () {
  "use strict";
  var S = 1000, MIN = 60 * S, H = 60 * MIN, D = 24 * H;

  var RANGES = [["5m", 5 * MIN], ["15m", 15 * MIN], ["1h", H], ["8h", 8 * H], ["24h", D], ["7d", 7 * D], ["30d", 30 * D]];
  var MAX_TAGS = 8;
  // the longest range the API reads at once
  var MAX_RANGE = 366 * D;
  var MIN_RANGE = 1 * S;
  // more rows than this for one tag are asked for in buckets
  var MAX_ROWS = 2000;
  // the most buckets in one answer of the API
  var MAX_BUCKETS = 5000;
  var PX_PER_BUCKET = 2;
  var BUCKETS = [1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200, 86400, 172800, 604800];
  // a group that writes by time may be late by this many periods before the stretch is a gap
  var LATE = 2.5;
  // and a live value follows the last stored one after at most this
  var LIVE_LATE = 6 * S;
  // what the tables of a group had no row in for less than this is not asked about: the newest rows are on their way
  var MIN_SILENCE = 15 * S;

  function rangeMs(name) {
    var found = RANGES.filter(function (r) { return r[0] === name; })[0];
    return found ? found[1] : 0;
  }

  // ---------------------------------------------------------------- the address: #/trends?tag=...&log=...&range=1h&view=one
  function decode(text) { try { return decodeURIComponent(text.replace(/\+/g, " ")); } catch (e) { return ""; } }

  // What the address asks for. `log` belongs to the tag before it. What does not make sense is left out.
  function parseQuery(query) {
    var state = { tags: [], range: "1h", from: 0, to: 0, one: false }, times = {};
    String(query || "").split("&").forEach(function (pair) {
      var at = pair.indexOf("="), key = at === -1 ? pair : pair.slice(0, at), value = at === -1 ? "" : decode(pair.slice(at + 1));
      var last = state.tags[state.tags.length - 1];
      if (key === "tag" && value && state.tags.length < MAX_TAGS && !state.tags.some(function (t) { return t.tag === value; })) state.tags.push({ tag: value, log: "" });
      else if (key === "log" && last) last.log = value;
      else if (key === "range" && rangeMs(value)) state.range = value;
      else if (key === "view") state.one = value === "one";
      else if (key === "from" || key === "to") times[key] = Date.parse(value);
    });
    if (times.from < times.to) { state.range = ""; state.from = Math.max(times.from, times.to - MAX_RANGE); state.to = times.to; }
    return state;
  }

  function formatQuery(state) {
    var parts = [];
    state.tags.forEach(function (t) {
      parts.push("tag=" + encodeURIComponent(t.tag));
      if (t.log) parts.push("log=" + encodeURIComponent(t.log));
    });
    if (state.range) parts.push("range=" + state.range);
    else parts.push("from=" + new Date(state.from).toISOString(), "to=" + new Date(state.to).toISOString());
    if (state.one) parts.push("view=one");
    return parts.join("&");
  }

  // ---------------------------------------------------------------- axes
  // The power of ten that `v` begins with.
  function power10(v) { return Math.floor(Math.log(Math.abs(v)) / Math.LN10 + 1e-9); }
  // The decimals that tell the multiples of `step` apart.
  function decimals(step) { return Math.max(0, -power10(step)); }

  // Round numbers from `lo` to `hi`, about `count` of them, and the ends of the axis, which are on them.
  function valueTicks(lo, hi, count) {
    // What differs in the last digits of a 64-bit float only is one value: a ratio is 1.1 or 1.0999999999999999, and no step fits between.
    if (!(hi - lo > 1e-14 * Math.max(Math.abs(lo), Math.abs(hi)))) {
      var pad = Math.abs(lo) > 1 ? Math.abs(lo) * 0.05 : 1;
      lo -= pad; hi += pad;
    }
    var raw = (hi - lo) / Math.max(1, count), power = Math.pow(10, Math.floor(Math.log(raw) / Math.LN10)), part = raw / power;
    var step = (part <= 1 ? 1 : part <= 2 ? 2 : part <= 5 ? 5 : 10) * power;
    var first = Math.floor(lo / step + 1e-9), last = Math.ceil(hi / step - 1e-9), ticks = [];
    // a tick is `i` times a round number: it has one digit more than `i` at most
    var digits = Math.min(17, String(Math.max(Math.abs(first), Math.abs(last))).length + 1);
    for (var i = first; i <= last; i++) ticks.push(Number((i * step).toPrecision(digits)));
    return { lo: ticks[0], hi: ticks[ticks.length - 1], step: step, ticks: ticks, decimals: decimals(step) };
  }

  // A number of an axis: all of one axis with the same decimals, large ones short.
  function axisNumber(v, axis) {
    var top = Math.max(Math.abs(axis.lo), Math.abs(axis.hi));
    var units = [[1e12, "T"], [1e9, "G"], [1e6, "M"], [1e4, "k"]];
    if (top >= 1e15 || (top > 0 && top < 1e-4)) return v === 0 ? "0" : v.toExponential(Math.max(1, power10(v) - power10(axis.step)));
    for (var i = 0; i < units.length; i++) {
      if (top < units[i][0]) continue;
      var by = units[i][0] === 1e4 ? 1e3 : units[i][0];
      return (v / by).toFixed(decimals(axis.step / by)) + units[i][1];
    }
    return v.toFixed(axis.decimals);
  }

  // A value as it is read off: nothing before the decimal point is rounded, and what follows is as fine as the axis can show, and at
  // least two decimals. `fine`: the decimals of the axis.
  function numberText(v, fine) {
    if (v === 0 || (Number.isInteger(v) && Math.abs(v) < 1e21)) return String(v);
    if (!isFinite(v)) return String(v);
    var whole = Math.max(1, power10(v) + 1);
    return String(Number(v.toPrecision(Math.min(17, Math.max(6, whole + Math.max(2, (fine || 0) + 1))))));
  }

  var TIME_STEPS = [S, 2 * S, 5 * S, 10 * S, 15 * S, 30 * S, MIN, 2 * MIN, 5 * MIN, 10 * MIN, 15 * MIN, 30 * MIN, H, 2 * H, 3 * H, 6 * H, 12 * H,
                    D, 2 * D, 3 * D, 7 * D, 14 * D, 28 * D, 56 * D, 112 * D, 224 * D];

  // Full minutes, hours and days in the time of this computer, at most `count` of them. A day is not always 24 hours long.
  function timeTicks(from, to, count) {
    var step = TIME_STEPS.filter(function (s) { return (to - from) / s <= count; })[0] || TIME_STEPS[TIME_STEPS.length - 1];
    var ticks = [], start = new Date(from), y = start.getFullYear(), m = start.getMonth(), d = start.getDate();
    var at;
    if (step < H) at = function (i) { return new Date(y, m, d, start.getHours()).getTime() + i * step; };
    else if (step < D) at = function (i) { return new Date(y, m, d, i * (step / H)).getTime(); };
    else {
      var days = step / D, over = Math.round(Date.UTC(y, m, d) / D) % days;
      at = function (i) { return new Date(y, m, d - over + i * days).getTime(); };
    }
    // within an hour the steps are of one length: from the first one in the range on
    for (var i = step < H ? Math.floor((from - at(0)) / step) : 0, end = i + 2000; i < end; i++) {
      var t = at(i);
      if (t > to) break;
      if (t >= from && t !== ticks[ticks.length - 1]) ticks.push(t);
    }
    return { step: step, ticks: ticks };
  }

  // ---------------------------------------------------------------- what is asked of the history
  // Which of the log groups that have a tag is shown when nobody chose one: one that writes now and keeps `ms` of the past, and of
  // these the finest: by time the shortest interval. One that writes on change counts as five seconds, for the average of a bucket
  // is truer from rows that come by time.
  function finest(groups, ms) {
    function rank(g) {
      return (g.enabled ? 0 : 1e13) + (g.retain_days && g.retain_days * D < ms ? 1e12 : 0) + (g.writes === "interval" ? g.every_ms : g.writes === "on_change" ? 5000 : 1e10);
    }
    return groups.slice().sort(function (a, b) { return rank(a) - rank(b); })[0] || null;
  }

  // The rows as they were written while they are few, else buckets of round seconds, one for two pixels of the chart. How many
  // rows a group writes that does not write by time is not known before: `rows` says so, and the page asks again when there are more.
  function plan(ms, width, group) {
    var s = ms / S / Math.max(50, width / PX_PER_BUCKET);
    var bucket = BUCKETS.filter(function (b) { return b >= s; })[0] || BUCKETS[BUCKETS.length - 1];
    if (!group) return { mode: "live", interval_s: 0 };
    var byTime = group.writes === "interval" && group.every_ms;
    if (!byTime) return { mode: "rows", interval_s: 0, limit: MAX_ROWS, else_s: bucket };
    var rows = ms / group.every_ms;
    if (rows <= MAX_ROWS) return { mode: "rows", interval_s: 0, limit: 2 * MAX_ROWS, else_s: bucket };
    return { mode: "buckets", interval_s: bucket };
  }

  // The history of a busy group over weeks takes longer to read than one request may take: it is read in pieces, and a piece is as
  // much time as was read in about this long before. `took` ms were needed for `ms` of it.
  var PIECE_MS = 1500;
  function pace(ms, took) { return ms * PIECE_MS / Math.max(5, took); }
  // The end of the piece from `from` on, of about `size` ms: the end of a bucket, and `end` when little would be left.
  function pieceEnd(from, size, end, interval_s) {
    var unit = Math.max(1, interval_s) * S, to = Math.max(1, Math.round((from + size) / unit)) * unit;
    if (to <= from) to += unit;
    return end - to < size / 4 ? end : to;
  }

  // The heartbeat of a group is a row after this long without one, of all its tags: that a tag has none for hours says nothing when
  // others have some. So the history is asked for the stretches of more than these seconds in which no tag had a row; 0: it is not.
  function beat(group, plan, ms) {
    if (!group || !group.heartbeat_ms) return 0;
    return Math.ceil(Math.max(LATE * group.heartbeat_ms, 1500 * plan.interval_s, ms / MAX_ROWS, MIN_SILENCE) / S);
  }
  function silences(list) { return (list || []).map(function (s) { return { from: Date.parse(s.from), to: s.to === null ? Infinity : Date.parse(s.to) }; }); }
  // `old` with those of an answer that began at `from`
  function renewSilences(old, fresh, from) { return old.filter(function (s) { return s.to < from; }).concat(fresh); }

  function good(q) { return q === "good"; }
  // Why there is no value after `p`: its quality (BAD when that is not known), NAN, or "" when it ended with a value or a text.
  var NAN = "nan", BAD = "bad";
  function fault(p) { return good(p.q) ? (p.nan ? NAN : "") : p.q || BAD; }

  // The logger writes a value that is no finite number as an empty one of good quality.
  function noNumber(q, v, text) { return good(q) && v === null && (text === null || text === undefined); }

  // The rows of an answer as points. A row that is not good has no value, whatever is in it.
  function fromRows(rows) {
    return rows.map(function (r) {
      var t = Date.parse(r.time), v = good(r.quality) && typeof r.value === "number" ? r.value : null;
      return { t: t, e: t, v: v, lo: v, hi: v, end: v, n: v === null ? 0 : 1, bad: good(r.quality) ? 0 : 1, q: r.quality || "", nan: noNumber(r.quality, v, r.text), text: r.text === null ? undefined : r.text };
    });
  }

  // `last`: the value that is drawn is the last one and not the average (manner().step). The average of a bool says nothing, and the
  // average of the rows of a group that writes on change is none: a row stands for as long as its value held.
  function fromBuckets(buckets, interval_s, last) {
    return buckets.map(function (b) {
      var t = Date.parse(b.start), some = typeof b.avg === "number", end = typeof b.end === "number" ? b.end : null, q = b.quality || (b.not_good ? "" : "good");
      return { t: t, e: t + interval_s * S, v: some ? (last ? b.last : b.avg) : null, lo: some ? b.min : null, hi: some ? b.max : null, end: end,
               n: b.count || 0, bad: b.not_good || 0, q: q, nan: noNumber(q, end) };
    });
  }

  // A value of the live feed as a point.
  function fromLive(t, value, quality) {
    var n = typeof value === "boolean" ? Number(value) : value, v = good(quality) && typeof n === "number" ? n : null;
    var p = { t: t, e: t, v: v, lo: v, hi: v, end: v, n: v === null ? 0 : 1, bad: good(quality) ? 0 : 1, q: quality, live: true };
    if (v === null && good(quality) && value !== null && value !== undefined) p.text = typeof value === "string" ? value : JSON.stringify(value);
    p.nan = noNumber(quality, v, p.text);
    return p;
  }

  // The live feed broke off: what happens from here to the next point is not known.
  function lostAt(t) { return { t: t, e: t, v: null, lo: null, hi: null, end: null, n: 0, bad: 0, q: "", live: true, lost: true }; }

  // ---------------------------------------------------------------- what is kept
  // The stored points, and after the last of them the live ones.
  function join(stored, live) {
    if (!stored.length) return live;
    var last = stored[stored.length - 1].t;
    return stored.concat(live.filter(function (p) { return p.t > last; }));
  }

  // New points in the place of what is there from the first of them on.
  function renew(points, fresh) {
    if (!fresh.length) return points;
    var from = fresh[0].t;
    return points.filter(function (p) { return p.t < from; }).concat(fresh);
  }

  // What held when a bucket began, of a group that writes on change, is in none of its rows, though it may have held for most of it.
  function widen(points, how) {
    points.forEach(function (p, i) {
      var held = i ? points[i - 1].end : null;
      if (held === null || p.e === p.t || p.v === null || silence(how, points[i - 1], p.t)) return;
      p.lo = Math.min(p.lo, held); p.hi = Math.max(p.hi, held);
    });
    return points;
  }

  // Without the points before `from`, but for the last of them: it holds when the range begins, or a line comes from it.
  function trim(points, from) {
    var i = 0;
    while (i + 1 < points.length && points[i + 1].t <= from) i += 1;
    return i ? points.slice(i) : points;
  }

  function merged(a, b) {
    var n = a.n + b.n;
    return { t: a.t, e: b.e, v: b.v, lo: Math.min(a.lo, b.lo), hi: Math.max(a.hi, b.hi), end: b.end, n: n, bad: a.bad + b.bad, q: b.q, live: true };
  }

  // At most `max` points: the older half is made half as fine. The least and the greatest value stay, and so do the gaps.
  function thin(points, max) {
    if (points.length <= max) return points;
    var half = Math.floor(points.length / 2), out = [];
    for (var i = 0; i < half; i++) {
      var a = points[i], b = points[i + 1];
      if (i + 1 < half && a.v !== null && b.v !== null && !fault(a)) { out.push(merged(a, b)); i += 1; }
      else out.push(a);
    }
    out = out.concat(points.slice(half));
    return out.length > max ? out.slice(out.length - max) : out;
  }

  // ---------------------------------------------------------------- lines and gaps
  // What it means that there is no row, by how the group writes (docs/spec/history-api.md section 8):
  //   every   a point follows within this time, else there is a gap; `quiet`: which is as it should be and is not said
  //   holds   the last value holds, up to one of the `silent` stretches, in which the group wrote nothing though it has a heartbeat
  //   unsure  but whether it held is not known: the group does not write while its run window is closed, or rows that are not good
  //   alone   nothing is known between two points
  //   step    a value goes from one to the other at once: that of a bool, and one that is written when it changes
  function manner(group, isBool, silent) {
    var how = { every: 0, quiet: !!(group && group.run_window), holds: false, silent: silent || [], unsure: false, alone: false, step: !!isBool };
    if (!group || group.writes === "on_change") {
      how.holds = how.step = true;
      // with a heartbeat a closed window is a silent stretch
      how.unsure = !!group && (group.quality !== "any" || (group.run_window && !group.heartbeat_ms));
    }
    else if (group.writes === "interval") how.every = group.every_ms;
    else if (group.every_ms) { how.every = group.every_ms; how.quiet = true; }
    else how.alone = true;
    return how;
  }

  // How long after `a` a point may come and still belong to it.
  function patience(how, a, b) {
    var late = LATE * how.every;
    if (a.live || (b && b.live)) late = Math.max(late, LIVE_LATE);
    return Math.max(late, 1.5 * (a.e - a.t));
  }

  // Whether the stretch from point `a` to the time `t`, where point `i` comes (or none yet), is longer than the group lets pass. A
  // group whose interval was changed wrote its older rows farther apart: a stretch as long as the two before it, or after it, lacks nothing.
  function silent(points, how, a, t, i) {
    if (t - a.t <= patience(how, a, points[i])) return false;
    function step(k) { return k > 0 && k < points.length ? points[k].t - points[k - 1].t : 0; }
    return how.quiet || t - a.t > LATE * Math.max(Math.min(step(i - 1), step(i - 2)), Math.min(step(i + 1), step(i + 2)));
  }

  // The first silent stretch after point `p` that began before `t`, or null.
  function silence(how, p, t) {
    var a = 0, b = how.silent.length;
    while (a < b) { var m = (a + b) >> 1; if (how.silent[m].from < p.t) a = m + 1; else b = m; }
    return a < how.silent.length && how.silent[a].from < t ? how.silent[a] : null;
  }

  function middle(p) { return (p.t + p.e) / 2; }

  // The points as lines, bands and gaps. `until`: up to when something is known (now, or the end of the range).
  // { runs: [{ line: [[t, v], ...], band: [[t, lo, hi], ...] }], held: [{ from, to, v }], dots: [[t, v]], gaps: [{ from, to, why: "bad" | "none" | "part", q }] }
  // "bad" is what fault() says, which is `q`. `held` are the stretches of a last value of which it is not known whether it held.
  function draw(points, how, from, until) {
    var runs = [], held = [], dots = [], gaps = [], run = null, prev = null;
    function gap(a, b, why, q) {
      a = Math.max(a, from); b = Math.min(b, until);
      if (b <= a || (why === "none" && how.quiet)) return;
      var last = gaps[gaps.length - 1];
      if (last && why !== "none" && last.why === why && last.q === q && a <= last.to) last.to = Math.max(last.to, b);
      else gaps.push({ from: a, to: b, why: why, q: q });
    }
    function begin() { run = { line: [], band: [] }; runs.push(run); }
    function close() { run = null; }
    // the bucket that is still being filled has its middle before now
    function centre(p) { return Math.min(middle(p), until); }
    function put(p) {
      if (!run) begin();
      run.line.push([how.step ? p.t : centre(p), p.v]);
      if (p.e > p.t) run.band.push([p.t, p.lo, p.hi], [p.e, p.lo, p.hi]);
      if (p.e > p.t && how.unsure) run.line.push([Math.min(p.e, until), p.v]);
      if (p.bad) gap(p.t, p.e, "part", "");
      if (how.alone) dots.push([centre(p), p.v]);
    }
    // the last value goes on from the end of `a` to `t`
    function hold(a, t) {
      if (a.end === null || t <= a.t) return;
      if (how.unsure) {
        if (t > a.e) held.push({ from: a.e, to: t, v: a.end });
        begin();
        run.line.push([t, a.end]);
        return;
      }
      if (!run) begin();
      run.line.push([t, a.end]);
      if (run.band.length && t > a.e) run.band.push([a.e, a.end, a.end], [t, a.end, a.end]);
    }
    // from `a` to the time `t`, at which point `i`, `b`, comes (or nothing yet)
    function between(a, t, i) {
      if (a.lost) { gap(a.t, t, "none", ""); close(); return; }
      // when a group that was silent goes on it writes every tag, so up to the next row of this one nothing is known
      var stopped = how.holds && silence(how, a, t), ends = stopped ? Math.max(a.e, stopped.from) : 0;
      if (fault(a)) {
        if (a.v !== null && t <= a.e) return;         // the next bucket goes on with good values
        var stop = how.every ? silent(points, how, a, t, i) && a.e + how.every : ends;
        gap(a.v === null ? a.t : a.e, stop || t, "bad", fault(a));
        if (stop) gap(stop, t, "none", "");
        close();
        return;
      }
      if (a.v === null) { close(); return; }           // a text among numbers
      if (how.alone) { close(); return; }
      if (how.holds) {
        hold(a, ends || t);
        if (ends) { gap(ends, t, "none", ""); close(); }
        return;
      }
      if (silent(points, how, a, t, i)) { if (how.step) hold(a, Math.min(t, a.e + how.every)); gap(how.step ? a.e + how.every : a.e, t, "none", ""); close(); return; }
      if (how.step) hold(a, t);
    }
    var n = 0;                                         // of the points, those up to `until`
    points.forEach(function (p, i) {
      if (p.t > until) return;
      if (prev) between(prev, p.t, i);
      else if (how.every && silent(points, how, { t: from, e: from }, p.t, 0)) gap(from, p.t, "none", "");
      if (p.v !== null) put(p); else close();
      prev = p; n = i + 1;
    });
    if (prev && until > prev.e) between(prev, until, n);
    // a run of one point has no length: it is a dot
    if (!how.alone) runs.forEach(function (r) { if (r.line.length === 1 && !held.some(function (h) { return h.from === r.line[0][0] || h.to === r.line[0][0]; })) dots.push(r.line[0]); });
    return { runs: runs, held: held, dots: dots, gaps: gaps };
  }

  // The least and the greatest value from `from` to `until`, null when there is none. What came before counts when draw() has a line from
  // there: it held when the range began, or the next point belongs to it.
  function extent(points, how, from, until) {
    var lo = Infinity, hi = -Infinity, i = indexAt(points, from), p = points[i];
    if (p && p.e < from && p.end !== null && from <= until && valueAt(points, how, from, until)) lo = hi = p.end;
    points.forEach(function (p) {
      if (p.e < from || p.t > until || p.v === null) return;
      lo = Math.min(lo, p.lo); hi = Math.max(hi, p.hi);
    });
    return lo <= hi ? [lo, hi] : null;
  }

  // ---------------------------------------------------------------- the crosshair
  // The index of the last point that begins at or before `t`, -1 when there is none.
  function indexAt(points, t) {
    var a = 0, b = points.length;
    while (a < b) { var m = (a + b) >> 1; if (points[m].t <= t) a = m + 1; else b = m; }
    return a - 1;
  }

  // The time of the point next to `t` within the range, or null.
  function snap(points, t, from, to) {
    var i = indexAt(points, t), best = null;
    [i, i + 1].forEach(function (k) {
      var p = points[k];
      if (!p) return;
      var m = Math.min(to, Math.max(from, middle(p)));
      if (p.e < from || p.t > to) return;
      if (best === null || Math.abs(m - t) < Math.abs(best - t)) best = m;
    });
    return best;
  }

  // What the points say about `t`: { p, v, held } with the point, or { q } with what fault() says, or null: nothing is known.
  function valueAt(points, how, t, until) {
    if (t > until) return null;
    var i = indexAt(points, t), p = points[i], next = points[i + 1];
    function nothing() { return !p || how.alone || silent(points, how, p, next && next.t <= until ? next.t : until, i + 1); }
    if (how.holds || how.step) {
      if (!p || p.lost || (how.holds && t > p.e && silence(how, p, t))) return null;
      if (fault(p) && (t > p.e || p.v === null)) return { q: fault(p) };
      if (p.v === null) return { p: p, v: null };
      if (!how.holds && t > p.e + how.every && nothing()) return null;
      return { p: p, v: t > p.e ? p.end : p.v, held: t > p.e };
    }
    var unknown = nothing();
    if (!p || (next && Math.abs(middle(next) - t) < Math.abs(middle(p) - t))) p = next || p;
    if (!p) return null;
    var far = how.alone ? 0 : patience(how, p, null) / 2;
    if ((t < p.t || t > p.e) && Math.abs(middle(p) - t) > far && unknown) return null;
    if (p.v === null) return fault(p) ? { q: fault(p) } : { p: p, v: null };
    return { p: p, v: p.v, held: false };
  }

  // ---------------------------------------------------------------- the values as a file
  function cell(v) {
    if (v === null || v === undefined) return "";
    var s = String(v);
    // a text that a spreadsheet would run as a formula gets an apostrophe; a large negative integer comes as a text and is none
    if (typeof v === "string" && /^[=+\-@\t\r]/.test(s) && !/^-\d+$/.test(s)) s = "'" + s;
    return /[",\r\n]/.test(s) ? '"' + s.replace(/"/g, '""') + '"' : s;
  }

  var CSV_COLUMNS = ["time", "tag", "value", "min", "max", "quality", "interval_s", "source", "count", "not_good"];

  // Every value of `from` to `to` in the order of time, and what held when the range began, with the time it was written.
  // `list`: [{ tag, points, how, until }], `until`: up to when something is known of the tag.
  function rowsOf(list, from, to) {
    var rows = [];
    list.forEach(function (s, order) {
      var held = s.how && s.how.holds && valueAt(s.points, s.how, from, s.until) ? indexAt(s.points, from) : -1;
      s.points.forEach(function (p, i) {
        if (p.lost || p.t > to || (i !== held && (p.e < from || (p.e === p.t && p.t < from)))) return;
        var bucket = p.e > p.t;
        rows.push({ t: p.t, order: order, tag: s.tag, value: p.text !== undefined ? p.text : p.v, lo: bucket ? p.lo : null, hi: bucket ? p.hi : null,
                    q: p.q, n: p.n, bad: p.bad, interval_s: bucket ? (p.e - p.t) / S : null, live: !!p.live });
      });
    });
    return rows.sort(function (a, b) { return a.t - b.t || a.order - b.order; });
  }

  // The names of the columns are for programs and the same in every language. `count` and `not_good` are of the rows of a bucket: with a
  // number, and with a quality that is not good; `quality` is that of its last row alone.
  function csv(list, from, to) {
    var rows = rowsOf(list, from, to).map(function (r) {
      return [new Date(r.t).toISOString(), r.tag, r.value, r.lo, r.hi, r.q || "not good", r.interval_s, r.live ? "live" : "history",
              r.interval_s ? r.n : null, r.interval_s ? r.bad : null];
    });
    return [CSV_COLUMNS].concat(rows).map(function (r) { return r.map(cell).join(","); }).join("\r\n") + "\r\n";
  }

  // ---- texts of times, in the time of this computer, and of names
  function pad(n, w) { n = String(n); while (n.length < (w || 2)) n = "0" + n; return n; }
  function dateOf(t) { var d = new Date(t); return d.getFullYear() + "-" + pad(d.getMonth() + 1) + "-" + pad(d.getDate()); }
  function timeOf(t) { var d = new Date(t); return pad(d.getHours()) + ":" + pad(d.getMinutes()) + ":" + pad(d.getSeconds()); }
  function stamp(t) { return dateOf(t) + " " + timeOf(t); }
  function fine(t) { var ms = new Date(t).getMilliseconds(); return stamp(t) + (ms ? "." + pad(ms, 3) : ""); }
  function forInput(t) { return dateOf(t) + "T" + timeOf(t); }
  function zone(t) { var m = -new Date(t).getTimezoneOffset(); return "UTC" + (m < 0 ? "-" : "+") + pad(Math.floor(Math.abs(m) / 60)) + ":" + pad(Math.abs(m) % 60); }
  // Around the change of the clocks an hour comes twice, or never: `text` of the time `t` gets its zone when that is not the one that is
  // said of the whole range `w`.
  function zoned(w, t, text) { return zone(t) === zone(w.to) && zone(w.from) === zone(w.to) ? text : text + " " + zone(t); }
  // "Channel/Device/Tag" -> ["Channel/Device", "Tag"]
  function splitTag(path) { var p = path.split("/"); return [p.slice(0, 2).join("/"), p.slice(2).join("/")]; }
  // "Channel/Device/Group.Tag" -> "Group.Tag"
  function shortName(path) { return splitTag(path)[1] || path; }

  var api = {
    RANGES: RANGES, NAN: NAN, BAD: BAD, MAX_TAGS: MAX_TAGS, MAX_RANGE: MAX_RANGE, MIN_RANGE: MIN_RANGE, MAX_ROWS: MAX_ROWS, MAX_BUCKETS: MAX_BUCKETS, DAY: D, CSV_COLUMNS: CSV_COLUMNS,
    rangeMs: rangeMs, parseQuery: parseQuery, formatQuery: formatQuery, valueTicks: valueTicks, axisNumber: axisNumber, numberText: numberText, timeTicks: timeTicks,
    finest: finest, plan: plan, fromRows: fromRows, fromBuckets: fromBuckets, fromLive: fromLive, lostAt: lostAt, join: join, renew: renew, widen: widen, beat: beat, pace: pace, pieceEnd: pieceEnd, silences: silences, renewSilences: renewSilences, trim: trim, thin: thin,
    manner: manner, draw: draw, extent: extent, snap: snap, valueAt: valueAt, middle: middle, rowsOf: rowsOf, csv: csv,
    dateOf: dateOf, timeOf: timeOf, stamp: stamp, fine: fine, forInput: forInput, zone: zone, zoned: zoned, splitTag: splitTag, shortName: shortName,
  };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  else window.opentagTrendMath = api;
})();
