// Spike page: one stream's JavaScript shape editor with two interchangeable editors (CodeMirror 6, Monaco).
// Plain DOM code on purpose: the spike measures the editors, not Alpine. Integration notes are in the design note.
"use strict";
var DEFAULT_SRC = "// Called on every trigger. Selected tags are in `tags`; emit() hands the payload to the sink.\nconst out = { ts: trigger.ts, level: tag(\"Water Plant/Tank1/Level_pct\").value };\nfor (const name in tags) {\n  if (tags[name].quality === \"good\") out[name] = tags[name].value;\n}\nemit(out, { key: \"plant\" });\n";
var $ = function (id) { return document.getElementById(id); };
var state = { engine: "cm", theme: "light", saved: DEFAULT_SRC, ed: null, tags: [], dts: "", snippets: [], timer: 0, token: 0 };
var loaded = {};
var marks = {};

function mark(name) { marks[name] = performance.now(); }
function getJSON(u) { return fetch(u).then(function (r) { return r.json(); }); }
function loadScript(src) {
  return new Promise(function (ok, bad) { var s = document.createElement("script"); s.src = src; s.onload = ok; s.onerror = function () { bad(new Error(src)); }; document.head.appendChild(s); });
}
function loadCss(href) { var l = document.createElement("link"); l.rel = "stylesheet"; l.href = href; document.head.appendChild(l); }
function say(t) { $("status").textContent = t; }

// ---- the engine's compile check and preview: POST /api/v1/streams/{id}/preview (mocked by serve.js in the spike)
function preview(src, run) {
  return fetch("/api/v1/streams/demo/preview", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ source: src, run: !!run }) }).then(function (r) { return r.json(); });
}
function schedulePreview() {
  clearTimeout(state.timer);
  state.timer = setTimeout(function () { runPreview(false); }, 300);
}
function runPreview(run) {
  var src = state.ed.get(), my = ++state.token;
  return preview(src, run).then(function (r) {
    if (my !== state.token) return;
    state.ed.setDiagnostics(r.errors || []);
    $("check").textContent = r.ok ? "ok" : (r.errors || []).map(function (e) { return e.line + ":" + e.column + " " + e.message; }).join("\n");
    $("check").className = "out " + (r.ok ? "ok" : "err");
    if (r.ok) $("payload").textContent = JSON.stringify(r.payload, null, 2);
    if (run) $("log").textContent = (r.log || []).join("\n") || "(no log lines)";
  });
}

// ---- Monaco adapter ----------------------------------------------------------------------------------------
function monacoAdapter(el, text) {
  var m = window.monaco, ts = m.typescript;
  // getWorker (not getWorkerUrl): a same-origin file worker, so no blob: worker-src is needed
  window.MonacoEnvironment = { getWorker: function (_id, label) { return new Worker((label === "typescript" || label === "javascript") ? "monaco/ts.worker.js" : "monaco/editor.worker.js"); } };
  ts.javascriptDefaults.setCompilerOptions({ target: ts.ScriptTarget.ES2020, allowNonTsExtensions: true, checkJs: true, noLib: false });
  ts.javascriptDefaults.setDiagnosticsOptions({ noSemanticValidation: false, noSyntaxValidation: false });
  ts.javascriptDefaults.addExtraLib(state.dts, "ts:opentag-script.d.ts");
  var model = m.editor.createModel(text, "javascript", m.Uri.parse("file:///stream.js"));
  var ed = m.editor.create(el, { model: model, automaticLayout: true, minimap: { enabled: false }, fontSize: 13, theme: state.theme === "dark" ? "vs-dark" : "vs", tabSize: 2, scrollBeyondLastLine: false });
  m.languages.registerCompletionItemProvider("javascript", {
    triggerCharacters: ["\"", "'", "/"],
    provideCompletionItems: function (mdl, pos) {
      var before = mdl.getLineContent(pos.lineNumber).slice(0, pos.column - 1);
      var hit = /(?:tag\(|tags\[)\s*["']([^"']*)$/.exec(before);
      if (!hit) return { suggestions: [] };
      var range = new m.Range(pos.lineNumber, pos.column - hit[1].length, pos.lineNumber, pos.column);
      return { suggestions: state.tags.map(function (t) { return { label: t, kind: m.languages.CompletionItemKind.Field, insertText: t, range: range, detail: "tag" }; }) };
    }
  });
  var disposeCb = model.onDidChangeContent(schedulePreview);
  ed.addCommand(m.KeyMod.CtrlCmd | m.KeyCode.KeyS, function () { save(); });
  ed.addCommand(m.KeyMod.CtrlCmd | m.KeyCode.Enter, function () { testRun(); });
  var diffEd = null;
  return {
    get: function () { return model.getValue(); },
    set: function (t) { model.setValue(t); },
    insert: function (t) { ed.executeEdits("snippet", [{ range: ed.getSelection(), text: t, forceMoveMarkers: true }]); ed.focus(); },
    setDiagnostics: function (list) {
      m.editor.setModelMarkers(model, "engine", list.map(function (e) { return { severity: m.MarkerSeverity.Error, message: e.message, startLineNumber: e.line, startColumn: e.column, endLineNumber: e.line, endColumn: e.column + (e.length || 1) }; }));
    },
    format: function () { var a = ed.getAction("editor.action.formatDocument"); return a.run(); },
    setTheme: function (dark) { m.editor.setTheme(dark ? "vs-dark" : "vs"); },
    showDiff: function (box, saved) {
      diffEd = m.editor.createDiffEditor(box, { automaticLayout: true, renderSideBySide: true, readOnly: true, minimap: { enabled: false }, theme: state.theme === "dark" ? "vs-dark" : "vs" });
      diffEd.setModel({ original: m.editor.createModel(saved, "javascript"), modified: model });
    },
    hideDiff: function () { if (diffEd) { diffEd.dispose(); diffEd = null; } },
    markers: function () { return m.editor.getModelMarkers({ resource: model.uri }); },
    dispose: function () { disposeCb.dispose(); if (diffEd) diffEd.dispose(); ed.dispose(); model.dispose(); }
  };
}

// ---- CodeMirror adapter ------------------------------------------------------------------------------------
var API_DOCS = {
  tag: ["function", "(name: string): Tag", "Read one selected tag; throws when the name is not selected."],
  tags: ["variable", "{ [name: string]: Tag }", "The tags the stream selected, by name."],
  trigger: ["variable", "Trigger", "What fired this run: kind, ts, changed."],
  emit: ["function", "(payload: unknown, options?: { key?: string; topic?: string }): void", "Hand a payload to the sink. Call once per run; a second call replaces the first."],
  skip: ["function", "(reason?: string): void", "Skip this run: nothing is sent."],
  log: ["function", "(message: string, ...args: unknown[]): void", "Write a line to the stream's log (shown in the test run)."]
};
var TAG_MEMBERS = { name: "string", device: "string", value: "number | string | boolean | null", quality: "\"good\" | \"uncertain\" | \"bad\"", ts: "string (ISO 8601)" };
function cmAdapter(el, text) {
  var C = window.CM, theme = new C.Compartment(), diag = [];
  function apiCompletions(ctx) {
    var tagHit = ctx.matchBefore(/(?:tag\(|tags\[)\s*["'][^"']*/);
    if (tagHit) {
      var q = tagHit.text.search(/["']/) + 1;
      return { from: tagHit.from + q, options: state.tags.map(function (t) { return { label: t, type: "property", detail: "tag" }; }), validFor: /^[^"']*$/ };
    }
    var dot = ctx.matchBefore(/[)\]]\.\w*/);
    if (dot) return { from: dot.from + 2, options: Object.keys(TAG_MEMBERS).map(function (k) { return { label: k, type: "property", detail: TAG_MEMBERS[k] }; }) };
    var w = ctx.matchBefore(/\w+/);
    if (!w || (w.from === w.to && !ctx.explicit)) return null;
    return { from: w.from, options: Object.keys(API_DOCS).map(function (k) { var d = API_DOCS[k]; return { label: k, type: d[0], detail: d[1], info: d[2] }; }), validFor: /^\w*$/ };
  }
  var hover = C.hoverTooltip(function (view, pos) {
    var line = view.state.doc.lineAt(pos), text = line.text, i = pos - line.from, a = i, b = i;
    while (a > 0 && /\w/.test(text[a - 1])) a--;
    while (b < text.length && /\w/.test(text[b])) b++;
    var word = text.slice(a, b), d = API_DOCS[word];
    if (!d) return null;
    return { pos: line.from + a, end: line.from + b, above: true, create: function () { var dom = document.createElement("div"); dom.className = "cm-tip"; dom.textContent = word + ": " + d[1] + " - " + d[2]; return { dom: dom }; } };
  });
  var lint = C.linter(function (view) {
    return diag.map(function (e) {
      var ln = Math.min(Math.max(e.line, 1), view.state.doc.lines), line = view.state.doc.line(ln), from = Math.min(line.from + Math.max(e.column - 1, 0), line.to);
      return { from: from, to: Math.min(from + (e.length || 1), Math.max(line.to, from + 1)), severity: "error", message: e.message };
    });
  }, { delay: 0 });
  var view = new C.EditorView({
    parent: el,
    doc: text,
    extensions: [
      C.basicSetup, C.javascript(), theme.of([]),
      // with a nonce in the CSP (style-src 'self' 'nonce-N') the page puts N in <meta name="csp-nonce">
      (function () { var m = document.querySelector("meta[name=csp-nonce]"); return m ? C.EditorView.cspNonce.of(m.content) : []; })(), C.lintGutter(), lint, hover,
      C.autocompletion({ override: [apiCompletions] }),
      C.keymap.of([C.indentWithTab, { key: "Mod-s", preventDefault: true, run: function () { save(); return true; } }, { key: "Mod-Enter", preventDefault: true, run: function () { testRun(); return true; } }]),
      C.EditorView.updateListener.of(function (u) { if (u.docChanged) schedulePreview(); }),
      C.EditorView.theme({ "&": { height: "100%" }, ".cm-scroller": { overflow: "auto" } })
    ]
  });
  var merge = null;
  return {
    get: function () { return view.state.doc.toString(); },
    set: function (t) { view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: t } }); },
    insert: function (t) { view.dispatch(view.state.replaceSelection(t)); view.focus(); },
    setDiagnostics: function (list) { diag = list; C.forceLinting(view); },
    format: function () { C.selectAll(view); C.indentSelection(view); view.dispatch({ selection: { anchor: 0 } }); return Promise.resolve(); },
    setTheme: function (dark) { view.dispatch({ effects: theme.reconfigure(dark ? C.oneDark : []) }); },
    showDiff: function (box, saved) {
      merge = new C.MergeView({ parent: box, a: { doc: saved, extensions: [C.basicSetup, C.javascript(), C.EditorView.editable.of(false)] }, b: { doc: view.state.doc.toString(), extensions: [C.basicSetup, C.javascript(), C.EditorView.editable.of(false)] } });
    },
    hideDiff: function () { if (merge) { merge.destroy(); merge = null; } },
    markers: function () { return diag; },
    dispose: function () { if (merge) merge.destroy(); view.destroy(); }
  };
}

// ---- page --------------------------------------------------------------------------------------------------
function save() {
  var p = state.ed.format();
  Promise.resolve(p).then(function () { state.saved = state.ed.get(); say("saved " + new Date().toLocaleTimeString()); });
}
function testRun() { say("running…"); runPreview(true).then(function () { say("test run done"); }); }

function mount(engine) {
  var text = state.ed ? state.ed.get() : DEFAULT_SRC;
  if (state.ed) { state.ed.dispose(); state.ed = null; }
  $("ed").textContent = "";
  $("load").textContent = "loading " + engine + "…";
  mark("load-start");
  var assets = engine === "monaco" ? ["monaco/monaco.js"] : ["cm/cm.js"];
  var ready = loaded[engine] ? Promise.resolve() : Promise.all(assets.map(loadScript)).then(function () { if (engine === "monaco") loadCss("monaco/monaco.css"); loaded[engine] = true; });
  return ready.then(function () {
    mark("script-ready");
    state.ed = (engine === "monaco" ? monacoAdapter : cmAdapter)($("ed"), text);
    state.ed.setTheme(state.theme === "dark");
    state.engine = engine;
    var t = performance.now();
    $("load").textContent = engine + ": script " + Math.round(marks["script-ready"] - marks["load-start"]) + " ms, editor " + Math.round(t - marks["script-ready"]) + " ms";
    window.__spike = { engine: engine, loadMs: Math.round(marks["script-ready"] - marks["load-start"]), ed: state.ed };
    runPreview(false);
  });
}
function setTheme(t) { state.theme = t; document.documentElement.dataset.theme = t; if (state.ed) state.ed.setTheme(t === "dark"); }

Promise.all([getJSON("tags.json"), getJSON("snippets.json"), fetch("opentag-script.d.ts").then(function (r) { return r.text(); })]).then(function (r) {
  state.tags = r[0]; state.snippets = r[1]; state.dts = r[2];
  state.snippets.forEach(function (s, i) { var o = document.createElement("option"); o.value = String(i); o.textContent = s.label; $("snip").appendChild(o); });
  $("engine").onchange = function () { mount(this.value); };
  $("theme").onchange = function () { setTheme(this.value); };
  $("save").onclick = save; $("run").onclick = testRun;
  $("snip").onchange = function () { if (this.value !== "") state.ed.insert(state.snippets[+this.value].code); this.value = ""; };
  var diffOn = false;
  $("diff").onclick = function () {
    diffOn = !diffOn; $("diff").textContent = diffOn ? "Back to editing" : "Diff with saved";
    $("ed").classList.toggle("hidden", diffOn); $("diffed").classList.toggle("hidden", !diffOn);
    if (diffOn) state.ed.showDiff($("diffed"), state.saved); else { state.ed.hideDiff(); $("diffed").textContent = ""; }
  };
  var q = new URLSearchParams(location.search);
  if (q.get("theme")) { $("theme").value = q.get("theme"); setTheme(q.get("theme")); }
  $("engine").value = q.get("engine") || "cm";
  mount($("engine").value);
});
