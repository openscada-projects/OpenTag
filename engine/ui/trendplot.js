// The drawing of the Trends page: one plot with its value axis, and the time axis below all of them, as SVG made by hand. It knows
// nothing of tags or of the engine: trends.js hands it a scene, whose lines and gaps come from trendmath.js. The colours are
// classes (app.css, tokens.css). Texts are set with textContent.
(function () {
  "use strict";
  var NS = "http://www.w3.org/2000/svg";
  var made = 0;                     // tells the ids of one plot from those of another

  function el(name, attributes, parent) {
    var node = document.createElementNS(NS, name);
    set(node, attributes);
    if (parent) parent.appendChild(node);
    return node;
  }
  function set(node, attributes) { for (var k in attributes) node.setAttribute(k, attributes[k]); }
  function r1(n) { return Math.round(n * 10) / 10; }
  // the width of a text of 11 px, about: capitals are wider than figures and small letters
  function textWidth(text) { return String(text).length * 6.3 + (String(text).match(/[A-Z_%]/g) || []).length * 1.6; }

  // `count` elements of one kind in `parent`, made or removed as needed
  function some(parent, name, count) {
    while (parent.childNodes.length > count) parent.removeChild(parent.lastChild);
    while (parent.childNodes.length < count) el(name, {}, parent);
    return parent.childNodes;
  }

  // A plot in `host`. scene:
  //   width, height, left, right   the size, and the room beside the plot
  //   from, to                     the time, in ms
  //   y                            { lo, hi, ticks: [{ v, text }] }, or null: nothing to draw a scale for
  //   times                        the ticks of the time
  //   series                       [{ slot, runs, held, dots, gaps, end: [t, v] | null, name }]
  //   gapText(gap)                 what is written into a gap when it is wide enough
  //   message                      a sentence in the middle, when there is nothing to see
  //   label                        what a screen reader says
  function plot(host) {
    var id = "trend-svg-" + (made += 1), scene = null;
    var feet = [];                  // the series of a plot with several whose gaps are bars at the foot: a hatch would hide the others
    var svg = el("svg", { "class": "tr-svg", role: "img", focusable: "false" });
    var defs = el("defs", {}, svg);
    var clip = el("rect", {}, el("clipPath", { id: id + "-clip" }, defs));
    el("path", { d: "M0 0V6", "class": "tr-hatch-line" }, el("pattern", { id: id + "-hatch", width: 6, height: 6, patternUnits: "userSpaceOnUse", patternTransform: "rotate(45)" }, defs));
    var gapNone = el("path", { "class": "tr-gap-none" }, svg);
    var gapWash = el("path", { "class": "tr-gap-bad" }, svg);
    var gapBad = el("path", { fill: "url(#" + id + "-hatch)" }, svg);
    var grid = el("path", { "class": "tr-grid" }, svg), base = el("path", { "class": "tr-base" }, svg);
    var gapTexts = el("g", { "class": "tr-gap-text" }, svg);
    var inside = el("g", { "clip-path": "url(#" + id + "-clip)" }, svg);
    var bands = el("g", {}, inside), lines = el("g", {}, inside), helds = el("g", {}, inside), dots = el("g", {}, inside), parts = el("g", {}, inside);
    var ends = el("g", {}, svg), names = el("g", { "class": "tr-name" }, svg), ticks = el("g", { "class": "tr-tick" }, svg);
    var message = el("text", { "class": "tr-message", "text-anchor": "middle" }, svg);
    var over = el("g", { "class": "tr-over" }, svg);
    var chosen = el("rect", { "class": "tr-chosen" }, over), cross = el("path", { "class": "tr-cross" }, over), marks = el("g", {}, over);
    host.replaceChildren(svg);

    function x(t) { return scene.left + (t - scene.from) / (scene.to - scene.from) * (scene.width - scene.left - scene.right); }
    function y(v) { return scene.height - 6 - 4 * feet.length - (v - scene.y.lo) / (scene.y.hi - scene.y.lo) * (scene.height - 12 - 4 * feet.length); }
    // within the plot: a gap may have begun long before
    function xIn(t) { return Math.max(scene.left, Math.min(scene.width - scene.right, x(t))); }
    function boxes(gaps, top, height) {
      return gaps.map(function (g) { var a = xIn(g.from), b = xIn(g.to); return "M" + r1(a) + " " + top + "H" + r1(Math.max(b, a + 1)) + "V" + (top + height) + "H" + r1(a) + "Z"; }).join("");
    }
    function path(points) {
      var d = "";
      for (var i = 0; i < points.length; i++) d += (i ? "L" : "M") + r1(x(points[i][0])) + " " + r1(y(points[i][1]));
      return d;
    }
    function band(points) {
      if (!points.length) return "";
      var top = points.map(function (p) { return r1(x(p[0])) + " " + r1(y(p[2])); }), low = points.map(function (p) { return r1(x(p[0])) + " " + r1(y(p[1])); }).reverse();
      return "M" + top.concat(low).join("L") + "Z";
    }
    // round marks as one path: a line of no length with round ends (its width is in app.css)
    function points(list) { return list.map(function (p) { return "M" + r1(x(p[0])) + " " + r1(y(p[1])) + "h0"; }).join(""); }
    function marked(g) { return g.why !== "none"; }
    function kind(gaps, why) { return gaps.filter(function (g) { return g.why === why; }); }

    function draw(next) {
      scene = next;
      var h = scene.height, right = scene.width - scene.right, single = scene.series.length === 1, scaled = !!scene.y;
      set(svg, { width: scene.width, height: h, "aria-label": scene.label });
      set(clip, { x: scene.left, y: 0, width: Math.max(0, right - scene.left), height: h });
      feet = single ? [] : scene.series.filter(function (s) { return s.gaps.some(marked); });
      var gaps = single ? scene.series[0].gaps : [], bad = kind(gaps, "bad"), none = kind(gaps, "none");
      set(gapNone, { d: boxes(none, 0, h) });
      set(gapWash, { d: boxes(bad, 0, h) });
      set(gapBad, { d: boxes(bad, 0, h) });
      var written = bad.concat(none).map(function (g) { return { a: xIn(g.from), b: xIn(g.to), text: scene.gapText(g) }; })
        .filter(function (g) { return g.b - g.a > textWidth(g.text) + 12; });
      Array.prototype.forEach.call(some(gapTexts, "text", written.length), function (node, i) {
        set(node, { x: r1((written[i].a + written[i].b) / 2), y: 14, "text-anchor": "middle" });
        node.textContent = written[i].text;
      });
      var yTicks = scaled ? scene.y.ticks : [];
      set(grid, { d: yTicks.map(function (t) { return "M" + scene.left + " " + (Math.round(y(t.v)) + 0.5) + "H" + right; }).join("") +
                     scene.times.map(function (t) { return "M" + (Math.round(x(t)) + 0.5) + " 0V" + h; }).join("") });
      set(base, { d: "M" + scene.left + " " + (h - 0.5) + "H" + right });
      Array.prototype.forEach.call(some(ticks, "text", yTicks.length), function (node, i) {
        set(node, { x: scene.left - 6, y: r1(y(yTicks[i].v)) + 4, "text-anchor": "end" });
        node.textContent = yTicks[i].text;
      });
      var series = scaled ? scene.series : [];
      Array.prototype.forEach.call(some(bands, "path", series.length), function (node, i) {
        set(node, { "class": "tr-band tr-s" + series[i].slot, d: series[i].runs.map(function (r) { return band(r.band); }).join("") });
      });
      Array.prototype.forEach.call(some(lines, "path", series.length), function (node, i) {
        set(node, { "class": "tr-line tr-s" + series[i].slot, d: series[i].runs.map(function (r) { return path(r.line); }).join("") });
      });
      // each one a path of its own begins with a dash, however short it is; one that began before the plot begins at its side
      Array.prototype.forEach.call(some(helds, "path", series.length), function (node, i) {
        set(node, { "class": "tr-held tr-s" + series[i].slot, d: series[i].held.map(function (s) { return "M" + r1(xIn(s.from)) + " " + r1(y(s.v)) + "H" + r1(xIn(s.to)); }).join("") });
      });
      Array.prototype.forEach.call(some(dots, "path", series.length), function (node, i) {
        set(node, { "class": "tr-dots tr-s" + series[i].slot, d: points(series[i].dots) });
      });
      // a bucket of which only a part was good has a bar at the foot as well
      var barred = single ? scene.series : feet;
      Array.prototype.forEach.call(some(parts, "path", barred.length), function (node, i) {
        var s = barred[i];
        set(node, { "class": "tr-part" + (single ? "" : " tr-s" + s.slot), d: boxes(single ? kind(s.gaps, "part") : s.gaps.filter(marked), h - 4 - 4 * i, 3) });
      });
      var ending = series.filter(function (s) { return s.end && s.end[0] >= scene.from && s.end[0] <= scene.to; });
      Array.prototype.forEach.call(some(ends, "circle", ending.length), function (node, i) {
        set(node, { "class": "tr-end tr-s" + ending[i].slot, cx: r1(x(ending[i].end[0])), cy: r1(y(ending[i].end[1])), r: 4 });
      });
      // names at the ends of the lines, when all of them have room
      var named = scene.named ? ending.map(function (s) { return { y: y(s.end[1]), text: s.name }; }).sort(function (a, b) { return a.y - b.y; }) : [];
      if (named.some(function (n, i) { return i > 0 && n.y - named[i - 1].y < 14; })) named = [];
      Array.prototype.forEach.call(some(names, "text", named.length), function (node, i) {
        set(node, { x: right + 10, y: r1(named[i].y) + 4 });
        node.textContent = named[i].text;
      });
      set(message, { x: r1((scene.left + right) / 2), y: r1(h / 2) + 4 });
      message.textContent = scene.message || "";
    }

    // The crosshair at `t` with a mark on each value: [{ slot, v }]; null takes it away.
    function point(t, values) {
      var shown = t !== null && scene && t >= scene.from && t <= scene.to;
      set(cross, { d: shown ? "M" + (Math.round(x(t)) + 0.5) + " 0V" + scene.height : "" });
      var list = shown && scene.y ? values.filter(function (v) { return v.v !== null && v.v >= scene.y.lo && v.v <= scene.y.hi; }) : [];
      Array.prototype.forEach.call(some(marks, "circle", list.length), function (node, i) {
        set(node, { "class": "tr-end tr-s" + list[i].slot, cx: r1(x(t)), cy: r1(y(list[i].v)), r: 4 });
      });
    }

    // The stretch that is being chosen with the pointer.
    function choose(a, b) {
      if (a === null || !scene) { set(chosen, { width: 0, height: 0 }); return; }
      set(chosen, { x: r1(xIn(Math.min(a, b))), y: 0, width: r1(Math.abs(xIn(b) - xIn(a))), height: scene.height });
    }

    return { draw: draw, point: point, choose: choose };
  }

  // The time axis. scene: { width, left, right, from, to, ticks: [{ t, text, strong }] }
  function axis(host) {
    var svg = el("svg", { "class": "tr-svg", "aria-hidden": "true", focusable: "false", height: 22 });
    var marks = el("path", { "class": "tr-base" }, svg), texts = el("g", { "class": "tr-tick" }, svg);
    host.replaceChildren(svg);
    return {
      draw: function (scene) {
        var x = function (t) { return scene.left + (t - scene.from) / (scene.to - scene.from) * (scene.width - scene.left - scene.right); };
        set(svg, { width: scene.width });
        set(marks, { d: scene.ticks.map(function (t) { return "M" + (Math.round(x(t.t)) + 0.5) + " 0V4"; }).join("") });
        Array.prototype.forEach.call(some(texts, "text", scene.ticks.length), function (node, i) {
          set(node, { x: r1(x(scene.ticks[i].t)), y: 16, "text-anchor": "middle", "class": scene.ticks[i].strong ? "strong" : "" });
          node.textContent = scene.ticks[i].text;
        });
      },
    };
  }

  window.opentagTrendPlot = { plot: plot, axis: axis, textWidth: textWidth };
})();
