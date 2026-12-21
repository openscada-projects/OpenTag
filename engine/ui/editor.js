// The script editor document (D-200): Monaco with the script API's typing (schema/opentag-script.d.ts), in an iframe of the
// pages that edit scripts. It owns no strings and no data: the page around it opens a source, gets the changes, the saves
// and the problems back, over postMessage (same origin only). Step 1: highlighting, diagnostics, format on save.
(function () {
  "use strict";
  var m = window.monaco, ts = m.typescript;
  var ORIGIN = location.origin;
  var MODULE = "opentag-script";
  var FILE = "file:///stream.js";

  // same-origin file workers: no blob: worker is needed, so the CSP of this document has no blob: source
  window.MonacoEnvironment = {
    getWorker: function (_id, label) {
      var base = "vendor/monaco-0.58.0/";
      return new Worker(base + (label === "typescript" || label === "javascript" ? "ts.worker.js" : "editor.worker.js"));
    }
  };

  var dark = !!(window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches);
  var editor = null, model = null, timer = 0;

  function theme(d) {
    dark = d;
    document.body.className = d ? "dark" : "";
    m.editor.setTheme(d ? "vs-dark" : "vs");
  }
  function post(msg) { if (window.parent !== window) window.parent.postMessage(msg, ORIGIN); }

  function problems() {
    return m.editor.getModelMarkers({ resource: model.uri }).filter(function (k) { return k.severity >= 2 && k.owner !== "preview"; }).slice(0, 100).map(function (k) {
      return { line: k.startLineNumber, column: k.startColumn, severity: k.severity >= 8 ? "error" : k.severity >= 4 ? "warning" : "info", message: k.message };
    });
  }
  function reportSoon() { clearTimeout(timer); timer = setTimeout(function () { post({ type: "problems", list: problems() }); }, 250); }

  function format() {
    var a = editor.getAction("editor.action.formatDocument");
    return a ? a.run() : Promise.resolve();
  }

  // Derived tags (docs/spec/derived-tags.md): the page opens the same editor on an expression or a function body, and says
  // which inputs exist. The functions of the spec and the inputs are declared as globals; `return` at the top level of a
  // script body is not an error (TS1108), because the body is wrapped into a function by the engine.
  var FUNCTIONS = [
    "avg(...v: number[]): number", "min(...v: number[]): number", "max(...v: number[]): number", "sum(...v: number[]): number",
    "count(...v: unknown[]): number", "abs(x: number): number", "sign(x: number): number", "sqrt(x: number): number",
    "pow(x: number, y: number): number", "exp(x: number): number", "ln(x: number): number", "log10(x: number): number",
    "round(x: number, digits?: number): number", "floor(x: number): number", "ceil(x: number): number", "trunc(x: number): number",
    "clamp(x: number, lo: number, hi: number): number", "scale(x: number, inLo: number, inHi: number, outLo: number, outHi: number): number",
    "bit(x: number, n: number): boolean", "bits(x: number, lo: number, width: number): number",
    "between(x: number, lo: number, hi: number): boolean", "good(x: number): boolean"
  ];
  var derivedLib = null;
  function derivedMode(inputs, kind) {
    var text = FUNCTIONS.map(function (f) { return "declare function " + f + ";"; }).join("\n") + "\n" +
      inputs.filter(function (n) { return /^[A-Za-z_][A-Za-z0-9_]*$/.test(n); }).map(function (n) { return "declare const " + n + ": number;"; }).join("\n") +
      "\ndeclare const ctx: { readonly now: Date; state: Record<string, any>; log: { debug(m: string): void; info(m: string): void; warn(m: string): void; error(m: string): void } };\n";
    if (derivedLib) derivedLib.dispose();
    derivedLib = ts.javascriptDefaults.addExtraLib(text, "file:///derived-globals.d.ts");
    ts.javascriptDefaults.setDiagnosticsOptions({ noSemanticValidation: false, noSyntaxValidation: false, diagnosticCodesToIgnore: kind === "script" ? [1108, 1375] : [1108, 1375, 2695, 7027] });
  }

  function start(dts) {
    // the typing: the file the engine compiles in, as a module the script can name in JSDoc (it is also what the engine
    // serves to scripts: the host exposes exactly these symbols). No DOM and no other lib: a script has no I/O.
    ts.javascriptDefaults.setCompilerOptions({
      target: ts.ScriptTarget.ES2020, lib: ["es2020"], allowNonTsExtensions: true, checkJs: true, allowJs: true,
      module: ts.ModuleKind.ESNext, moduleResolution: ts.ModuleResolutionKind.NodeJs, noEmit: true
    });
    ts.javascriptDefaults.setDiagnosticsOptions({ noSemanticValidation: false, noSyntaxValidation: false });
    ts.javascriptDefaults.addExtraLib("declare module \"" + MODULE + "\" {\n" + dts + "\n}\n", "file:///" + MODULE + ".d.ts");
    model = m.editor.createModel("", "javascript", m.Uri.parse(FILE));
    editor = m.editor.create(document.getElementById("editor"), {
      model: model, automaticLayout: true, minimap: { enabled: false }, fontSize: 13, tabSize: 2, scrollBeyondLastLine: false,
      theme: dark ? "vs-dark" : "vs", ariaLabel: "script", fixedOverflowWidgets: true
    });
    theme(dark);
    model.onDidChangeContent(function () { post({ type: "change", source: model.getValue() }); });
    m.editor.onDidChangeMarkers(reportSoon);
    editor.addCommand(m.KeyMod.CtrlCmd | m.KeyCode.KeyS, function () {
      format().then(function () { post({ type: "save", source: model.getValue() }); });
    });
    post({ type: "ready" });
  }

  window.addEventListener("message", function (ev) {
    if (ev.origin !== ORIGIN || ev.source !== window.parent || !ev.data || typeof ev.data.type !== "string" || !model) return;
    var d = ev.data;
    if (d.type === "open" && typeof d.source === "string") { if (d.mode === "derived") derivedMode(Array.isArray(d.inputs) ? d.inputs.map(String) : [], d.kind); model.setValue(d.source); if (typeof d.dark === "boolean") theme(d.dark); editor.setScrollTop(0); reportSoon(); }
    else if (d.type === "theme") theme(!!d.dark);
    else if (d.type === "format") format().then(function () { post({ type: "change", source: model.getValue() }); });
    else if (d.type === "get") post({ type: "source", source: model.getValue() });
    // the engine's findings about the script (the page's preview call): shown as squiggles, not as editor problems
    else if (d.type === "markers" && Array.isArray(d.list)) {
      m.editor.setModelMarkers(model, "preview", d.list.slice(0, 50).map(function (x) {
        var line = Math.max(1, Math.min(model.getLineCount(), x.line | 0)), col = Math.max(1, x.column | 0);
        return { severity: m.MarkerSeverity.Error, message: String(x.message || ""), startLineNumber: line, startColumn: col, endLineNumber: line, endColumn: Math.max(col + 1, model.getLineMaxColumn(line)) };
      }));
    }
  });

  fetch("editor/opentag-script.d.ts").then(function (r) { return r.text(); }).then(start);
})();
