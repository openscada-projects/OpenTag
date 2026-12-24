// The charts of the Trends page: what is drawn when, the crosshair with its values, the zoom by dragging, and the same values as a
// table and as a file. This file is a mixin of trends.js, which has the tags, the range and the values: `series()` is its list, and
// `cards`, `one`, `live`, window(), points(), known() and until() are of the page. trendplot.js draws one plot, the arithmetic is in
// trendmath.js.
//
// What a plot shows is written into elements of its own and not through Alpine: a chart is drawn again several times a second.
(function () {
  "use strict";
  var math = window.opentagTrendMath, plots = window.opentagTrendPlot;
  var PAGE = 100;                   // rows of the table at once
  var SNAP_PX = 12;                 // the crosshair goes to a value that is this near
  var STRIP = 120, BOOL_STRIP = 56, ONE = 320;

  function last(list) { return list[list.length - 1]; }

  window.opentagMixins = window.opentagMixins || {};

  window.opentagMixins.trendCharts = function (ui, series) {
    var tr = ui.tr;
    var hosts = new WeakMap(), axisDrawn = null, scenes = [], cursor = null, drag = null, dirty = true, shownFrom = 0, frame = 0, closed = false;

    return {
      keys: { band: false, held: false, bad: false, none: false, part: false, foot: false }, say: "",
      tableOpen: false, rows: [], rowsNote: "", rowsTag: "", rowsFrom: 0, rowsTotal: 0, wide: false,

      // ------------------------------------------------------------ the drawing
      touch: function () {
        var self = this;
        dirty = true;
        if (frame) return;
        // a hidden page has no frames: it is drawn when it is seen again
        frame = requestAnimationFrame(function () { frame = 0; if (dirty) { dirty = false; self.paint(); } });
      },
      // the beginning of the range that is on the screen
      drawnFrom: function () { return shownFrom; },
      closeCharts: function () {
        closed = true;
        cancelAnimationFrame(frame);
        if (drag) drag();
      },
      width: function () {
        var box = document.getElementById("trend-charts"), w = box ? box.clientWidth : 0, left = 44;
        scenes.forEach(function (c) { left = Math.max(left, c.left); });
        return { width: w, left: left, right: this.rightRoom(w) };
      },
      // room for the names at the ends of the lines, when there are few enough for them
      rightRoom: function (w) {
        var longest = 0;
        if (this.one && w >= 640) this.cards.forEach(function (c) {
          if (c.kind === "one" && c.members.length > 1 && c.members.length <= 4) c.members.forEach(function (m) { longest = Math.max(longest, plots.textWidth(math.shortName(m.tag))); });
        });
        return longest ? Math.min(150, longest + 20) : 24;
      },
      paint: function () {
        if (closed) return;
        var self = this, w = this.window(), keys = { band: false, held: false, bad: false, none: false, part: false, foot: false };
        var made = this.cards.filter(function (c) { return c.drawn; }).map(function (c) { return self.scene(c, w); });
        scenes = [];
        var size = this.width();
        made.forEach(function (c) { size.left = Math.max(size.left, c.left); });
        if (!size.width) return;
        var room = size.width - size.left - size.right, ticks = math.timeTicks(w.from, w.to, Math.max(2, Math.floor(room / 64)));
        // seconds need more room than minutes and days
        if (ticks.step < 60000) ticks = math.timeTicks(w.from, w.to, Math.max(2, Math.floor(room / 84)));
        made.forEach(function (c, i) {
          var host = document.querySelectorAll("#trend-charts .tr-plot")[i];
          if (!host) return;
          if (!hosts.has(host)) hosts.set(host, plots.plot(host));
          Object.assign(c.scene, { width: size.width, left: size.left, right: size.right, times: ticks.ticks });
          hosts.get(host).draw(c.scene);
          scenes.push({ plot: hosts.get(host), host: host, left: c.left, tags: c.tags });
          c.scene.series.forEach(function (s) {
            s.gaps.forEach(function (g) { if (c.tags.length === 1) keys[g.why] = true; else if (g.why !== "none") keys.foot = true; });
            if (s.runs.some(function (r) { return r.band.length; })) keys.band = true;
            if (s.held.length) keys.held = true;
          });
        });
        var axis = document.getElementById("trend-axis");
        if (!axisDrawn || axisDrawn.host !== axis) axisDrawn = { host: axis, axis: plots.axis(axis) };
        axisDrawn.axis.draw({ width: size.width, left: size.left, right: size.right, from: w.from, to: w.to, ticks: ticks.ticks.map(function (t) { return self.tickText(t, ticks.step); }) });
        shownFrom = w.from;
        if (Object.keys(keys).some(function (k) { return keys[k] !== self.keys[k]; })) this.keys = keys;
        if (cursor !== null) this.placeCross(cursor);
      },
      tickText: function (t, step) {
        var d = new Date(t), midnight = !d.getHours() && !d.getMinutes() && !d.getSeconds(), text = math.timeOf(t);
        if (midnight || step >= math.DAY) return { t: t, text: this.dayText(d), strong: step < math.DAY };
        return { t: t, text: step < 60000 ? text : text.slice(0, 5), strong: false };
      },
      dayText: function (d) {
        try { return d.toLocaleDateString(ui.language(), { day: "numeric", month: "short" }); } catch (e) { return math.dateOf(d.getTime()).slice(5); }
      },
      // a card as trendplot.js draws it
      scene: function (card, w) {
        var self = this, lo = Infinity, hi = -Infinity, isBool = card.kind === "bool", any = false;
        var tags = card.members.map(function (m) { return series().filter(function (s) { return s.tag === m.tag; })[0]; });
        var lines = tags.map(function (s) {
          var how = self.how(s), points = self.points(s), known = self.known(s, points, w), out = math.draw(points, how, known.from, known.until);
          var range = math.extent(points, how, known.from, known.until), end = null;
          if (range) { lo = Math.min(lo, range[0]); hi = Math.max(hi, range[1]); any = true; }
          var run = last(out.runs), at = run && run.line.length ? last(run.line) : null;
          if (self.live && at && w.to - at[0] < Math.max(math.DAY / 1440, (w.to - w.from) / 50)) end = at;
          s.drawnLast = { how: how, from: known.from, until: known.until, range: range, gaps: out.gaps, points: points };
          return { slot: s.slot, runs: out.runs, held: out.held, dots: out.dots, gaps: out.gaps, end: end, name: math.shortName(s.tag) };
        });
        var axis = null, y = isBool ? { lo: -0.15, hi: 1.15, ticks: [{ v: 0, text: tr("trends.off") }, { v: 1, text: tr("trends.on") }] } : null;
        if (!isBool && any) {
          axis = math.valueTicks(lo, hi, card.kind === "one" ? 6 : 3);
          y = { lo: axis.lo, hi: axis.hi, ticks: axis.ticks.map(function (v) { return { v: v, text: math.axisNumber(v, axis) }; }) };
        }
        if (!any) y = null;
        var left = 0;
        (y ? y.ticks : []).forEach(function (t) { left = Math.max(left, plots.textWidth(t.text) + 14); });
        tags.forEach(function (s) { s.fine = axis ? axis.decimals : 0; });
        return { left: left, tags: tags, scene: {
          height: card.kind === "one" ? ONE : isBool ? BOOL_STRIP : STRIP, from: w.from, to: w.to, y: y, series: lines, named: card.kind === "one" && card.members.length > 1 && card.members.length <= 4 && this.width().right > 24,
          gapText: function (g) { return g.why === "bad" ? self.faultText(g.q) : tr("trends.gap_none"); },
          message: any || lines.some(function (l) { return l.gaps.some(function (g) { return g.why === "bad"; }); }) ? "" : this.emptyText(tags, w), label: this.summary(tags),
        } };
      },
      // why there is nothing to see
      emptyText: function (tags, w) {
        var self = this, some = function (f) { return tags.some(f); };
        return some(function (s) { return s.loading; }) ? tr("trends.loading") : some(function (s) { return s.error; }) ? tr("trends.not_read") :
          some(function (s) { return self.notFound(s, w); }) ? tr("trends.no_rows") : tr("trends.no_values");
      },
      // what a screen reader says instead of the picture
      summary: function (tags) {
        var self = this;
        return tags.map(function (s) {
          var d = s.drawnLast, unit = s.info && s.info.unit ? " " + s.info.unit : "", count = function (why) { return d.gaps.filter(function (g) { return g.why === why; }); };
          // a bucket that is good in part, beside a stretch that is not good, belongs to it
          var bad = count("bad"), parts = count("part").filter(function (g) { return !bad.some(function (b) { return g.to >= b.from && g.from <= b.to; }); });
          if (s.loading || (s.error && !d.range)) return tr(s.loading ? "trends.say_loading" : "trends.say_not_read", { tag: s.tag, span: self.span });
          if (!d.range) return tr("trends.say_none", { tag: s.tag, span: self.span });
          return tr("trends.say_chart", { tag: s.tag, span: self.span, lo: self.valueShown(s, d.range[0]) + unit, hi: self.valueShown(s, d.range[1]) + unit, bad: bad.length + parts.length, none: count("none").length });
        }).join(" ");
      },

      // ------------------------------------------------------------ the crosshair and the zoom
      timeAt: function (ev) {
        var size = this.width(), w = this.window(), box = document.getElementById("trend-charts").getBoundingClientRect();
        var part = (ev.clientX - box.left - size.left) / Math.max(1, size.width - size.left - size.right);
        return w.from + Math.max(0, Math.min(1, part)) * (w.to - w.from);
      },
      snapped: function (t) {
        var w = this.window(), near = null, px = (w.to - w.from) / this.plotWidth();
        series().forEach(function (s) {
          if (!s.drawnLast) return;
          var p = math.snap(s.drawnLast.points, t, w.from, w.to);
          if (p !== null && (near === null || Math.abs(p - t) < Math.abs(near - t))) near = p;
        });
        return near !== null && Math.abs(near - t) <= SNAP_PX * px ? near : t;
      },
      onMove: function (ev) { if (!drag && this.hasDrawn()) this.setCross(this.snapped(this.timeAt(ev))); },
      onDown: function (ev) {
        // with a second finger no range is chosen
        if (drag) { drag(); return; }
        if (!ev.isPrimary || ev.button || !this.hasDrawn() || ev.target.closest("a, button, select")) return;
        if (!ev.target.closest(".tr-plot, .tr-axis")) return;
        var self = this, start = ev.clientX, from = this.timeAt(ev), chosen = false;
        this.setCross(this.snapped(from));
        // until the button is let go the whole window counts, not only the charts
        function move(e) {
          if (e.pointerId !== ev.pointerId) return;
          chosen = chosen || Math.abs(e.clientX - start) > 4;
          if (!chosen) return;
          self.hideCross();
          scenes.forEach(function (c) { c.plot.choose(from, self.timeAt(e)); });
        }
        function end(e) {
          if (e.pointerId !== ev.pointerId) return;
          drag();
          if (chosen && e.type === "pointerup") { var to = self.timeAt(e); self.zoom(Math.min(from, to), Math.max(from, to)); }
          // the finger moves the page
          else if (e.type === "pointercancel") self.hideCross();
        }
        drag = function () {
          drag = null;
          window.removeEventListener("pointermove", move);
          ["pointerup", "pointercancel"].forEach(function (n) { window.removeEventListener(n, end); });
          scenes.forEach(function (c) { c.plot.choose(null); });
        };
        window.addEventListener("pointermove", move);
        ["pointerup", "pointercancel"].forEach(function (n) { window.addEventListener(n, end); });
      },
      // a tap beside the charts puts away what a tap on them has brought
      onTap: function (ev) { if (ev.pointerType === "touch" && cursor !== null && !ev.target.closest(".tr-plot, .tr-axis")) this.hideCross(); },
      // a finger that was lifted has not left
      onLeave: function (ev) { if (!drag && ev.pointerType !== "touch") this.hideCross(); },
      // the crosshair with the keyboard: from value to value, with Shift ten times as far; + and - zoom
      onChartKey: function (ev) {
        if (ev.target !== ev.currentTarget || ev.ctrlKey || ev.metaKey || ev.altKey) return;
        var w = this.window(), ms = w.to - w.from, px = ms / this.plotWidth(), at = cursor === null ? w.to : cursor, to = null, step = (ev.shiftKey ? 50 : 5) * px;
        if (ev.key === "ArrowLeft") to = Math.max(w.from, at - step);
        else if (ev.key === "ArrowRight") to = Math.min(w.to, at + step);
        else if (ev.key === "Home") to = w.from;
        else if (ev.key === "End") to = this.until(w);
        else if (ev.key === "Escape") { this.hideCross(); return; }
        else if (ev.key === "+") { ev.preventDefault(); this.zoom(Math.max(w.from, at - ms / 4), Math.min(w.to, at + ms / 4)); return; }
        else if (ev.key === "-") { ev.preventDefault(); this.zoomOut(); return; }
        else return;
        ev.preventDefault();
        var near = this.snapped(to);
        if ((ev.key === "ArrowLeft" && near >= at) || (ev.key === "ArrowRight" && near <= at)) near = to;
        this.setCross(near);
        this.say = this.sayCross();
      },
      setCross: function (t) { cursor = t; this.placeCross(t); },
      hideCross: function () {
        cursor = null;
        scenes.forEach(function (c) { c.plot.point(null, []); });
        document.getElementById("trend-tip").hidden = true;
      },
      // what each tag had at `t`
      valuesAt: function (t) {
        return series().filter(function (s) { return s.drawnLast && scenes.some(function (c) { return c.tags.indexOf(s) !== -1; }); }).map(function (s) {
          var d = s.drawnLast, at = t < d.from ? null : math.valueAt(d.points, d.how, t, d.until);
          return { s: s, at: at, v: at && at.p && at.v !== undefined ? at.v : null };
        });
      },
      faultText: function (q) { return q === math.NAN ? tr("trends.gap_nan") : q === math.BAD ? tr("trends.gap_bad") : q; },
      valueText: function (r) {
        var s = r.s, unit = s.info.unit ? " " + s.info.unit : "";
        if (!r.at) return tr(s.loading ? "trends.loading" : "trends.gap_none");
        if (!r.at.p) return this.faultText(r.at.q);
        if (r.v === null) return "—";
        return this.valueShown(s, s.kind === "number" && r.at.p.text !== undefined ? r.at.p.text : r.v) + unit;
      },
      spreadText: function (r) {
        var p = r.at && r.at.p;
        if (p && r.at.held && r.s.drawnLast.how.unsure && r.v !== null) return tr("trends.last_written");
        return p && p.e > p.t && !r.at.held && r.s.kind === "number" ? tr("trends.spread", { lo: this.valueShown(r.s, p.lo), hi: this.valueShown(r.s, p.hi) }) : "";
      },
      sayCross: function () {
        var self = this;
        return math.zoned(this.window(), cursor, math.stamp(cursor)) + ". " + this.valuesAt(cursor).map(function (r) { return math.shortName(r.s.tag) + ": " + self.valueText(r) + (self.spreadText(r) ? ", " + self.spreadText(r) : ""); }).join(". ");
      },
      placeCross: function (t) {
        var self = this, tip = document.getElementById("trend-tip"), box = document.getElementById("trend-charts"), w = this.window(), size = this.width();
        if (t < w.from) { this.hideCross(); return; }
        var values = this.valuesAt(t);
        scenes.forEach(function (c) {
          c.plot.point(t, values.filter(function (r) { return c.tags.indexOf(r.s) !== -1; }).map(function (r) { return { slot: r.s.slot, v: r.v }; }));
        });
        if (!values.length) { tip.hidden = true; return; }
        function node(tag, cls, text, parent) { var e = document.createElement(tag); e.className = cls; e.textContent = text; parent.appendChild(e); return e; }
        var head = document.createElement("div");
        head.className = "tr-tip-time"; head.textContent = math.zoned(w, t, w.to - w.from <= 60000 ? math.fine(t) : math.stamp(t));
        var rows = values.map(function (r) {
          var row = document.createElement("div");
          row.className = "tr-tip-row";
          node("span", "tr-key tr-s" + r.s.slot, "", row);
          node("strong", r.at && r.at.p ? "" : "tr-tip-gap", self.valueText(r), row);
          node("span", "tr-tip-name", math.shortName(r.s.tag), row);
          node("span", "tr-tip-spread", self.spreadText(r), row);
          return row;
        });
        tip.replaceChildren.apply(tip, [head].concat(rows));
        tip.hidden = false;
        // on the side with more room, and never over the line
        var x = size.left + (t - w.from) / (w.to - w.from) * (size.width - size.left - size.right), wide = tip.offsetWidth;
        var left = x + 14 + wide <= size.width ? x + 14 : x - 14 - wide;
        tip.style.left = Math.max(0, Math.min(size.width - wide, left)) + "px";
        // at the first chart, or where the page is scrolled to: `main` is what scrolls, on a phone the window
        var top = box.getBoundingClientRect().top, first = scenes.length ? scenes[0].host.getBoundingClientRect().top - top : 0;
        tip.style.top = Math.max(0, first, Math.max(0, box.closest("main").getBoundingClientRect().top) - top + 8) + "px";
      },

      // ------------------------------------------------------------ the values as a table and as a file
      // a value of tag `s`: a whole number beyond 2^53 is a text
      valueShown: function (s, v) {
        if (s.kind === "bool" && (typeof v === "boolean" || typeof v === "number")) return tr(v >= 0.5 ? "trends.on" : "trends.off");
        return typeof v === "number" ? math.numberText(v, s.fine) : this.fmt(v);
      },
      cell: function (s, v) { return v === null || v === undefined || v === "" ? "—" : this.valueShown(s, v); },
      valueLists: function (tag) {
        var self = this, w = this.window();
        return series().filter(function (s) { return !tag || s.tag === tag; }).map(function (s) {
          var points = self.points(s);
          return { tag: s.tag, points: points, how: self.how(s), until: self.known(s, points, w).until, s: s, bool: s.kind === "bool", unit: (s.info && s.info.unit) || "" };
        });
      },
      onTable: function (ev) { this.tableOpen = ev.target.open; if (this.tableOpen) this.fillRows(); },
      fillRows: function () {
        var self = this, w = this.window(), lists = this.valueLists(this.rowsTag), all = math.rowsOf(lists, w.from, this.until(w)), n = all.length;
        this.rowsFrom = Math.min(this.rowsFrom, Math.max(0, Math.floor((n - 1) / PAGE) * PAGE));
        var from = this.rowsFrom, units = {}, bools = {}, of = {};
        lists.forEach(function (l) { units[l.tag] = l.unit; bools[l.tag] = l.bool; of[l.tag] = l.s; });
        this.rowsTotal = n;
        this.wide = all.some(function (r) { return r.interval_s; });
        // the newest first
        this.rows = all.slice(Math.max(0, n - from - PAGE), n - from).reverse().map(function (r, i) {
          return { key: from + i, time: math.zoned(w, r.t, math.fine(r.t)), tag: r.tag, value: self.cell(of[r.tag], r.value), unit: r.value === null ? "" : units[r.tag], words: bools[r.tag] || typeof r.value === "string", lo: self.cell(of[r.tag], r.lo), hi: self.cell(of[r.tag], r.hi),
                   quality: r.q || tr("trends.gap_bad"), part: r.bad && r.q === "good" ? tr("trends.bad_n", { n: r.bad }) : "" };
        });
        this.rowsNote = this.waits() ? tr("trends.loading") : n ? tr("trends.rows_of", { from: from + 1, to: Math.min(n, from + PAGE), n: n }) : tr("trends.no_values");
      },
      pickRowsTag: function () { this.rowsFrom = 0; this.fillRows(); },
      newerRows: function () { this.rowsFrom = Math.max(0, this.rowsFrom - PAGE); this.fillRows(); },
      olderRows: function () { this.rowsFrom += PAGE; this.fillRows(); },
      hasNewer: function () { return this.rowsFrom > 0; },
      hasOlder: function () { return this.rowsFrom + PAGE < this.rowsTotal; },
      saveCsv: function () {
        var w = this.window(), file = function (t) { return new Date(t).toISOString().slice(0, 19).replace(/[-:]/g, ""); };
        var a = document.createElement("a");
        a.href = URL.createObjectURL(new Blob([math.csv(this.valueLists(""), w.from, this.until(w))], { type: "text/csv" }));
        a.download = "trend-" + file(w.from) + "-" + file(w.to) + ".csv";
        document.body.appendChild(a); a.click(); a.remove();
        setTimeout(function () { URL.revokeObjectURL(a.href); }, 1000);
      },
    };
  };
})();
