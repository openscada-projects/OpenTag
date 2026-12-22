// Spike server: serves the page and the built bundles with the engine's exact CSP (engine/crates/opentag-api/src/ui.rs),
// and mocks POST /api/v1/streams/{id}/preview with node's vm (the real endpoint is the engine's, RFC 0003).
// CSP_EXTRA lets a run relax one directive, e.g. CSP_EXTRA="style-src 'self' 'unsafe-inline'" replaces style-src.
const http = require("http"), fs = require("fs"), path = require("path"), vm = require("vm");
const root = __dirname, out = process.env.OUT || path.join(root, "out");
const types = { ".html": "text/html; charset=utf-8", ".js": "text/javascript; charset=utf-8", ".css": "text/css", ".json": "application/json", ".ts": "text/plain; charset=utf-8", ".ttf": "font/ttf" };
let csp = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'; object-src 'none'";
for (const extra of (process.env.CSP_EXTRA || "").split("; ").filter(Boolean)) { const name = extra.split(" ")[0]; csp = csp.split("; ").filter(d => !d.startsWith(name + " ")).concat(extra).join("; "); }
const sample = { "Water Plant/Tank1/Level_pct": 61.9, "Water Plant/Tank1/Temp_C": 25.9, "Water Plant/Tank1/Inflow_lps": 11, "Water Plant/Tank1/HighLevel": true, "Water Plant/Pump1/Running": false };
function run(source, doRun) {
  const lines = [], errors = [];
  let script;
  try { script = new vm.Script("(function(){\n" + source + "\n})()", { filename: "stream.js" }); }
  catch (e) {
    const m = /stream\.js:(\d+)/.exec(e.stack || ""), line = m ? Math.max(+m[1] - 1, 1) : 1;
    return { ok: false, errors: [{ line, column: 1, message: String(e.message) }] };
  }
  let payload = null, skipped = null;
  const tags = {}; for (const k in sample) tags[k] = { name: k, device: k.split("/").slice(0, 2).join("/"), value: sample[k], quality: "good", ts: "2026-12-01T12:00:00Z" };
  const ctx = vm.createContext({ tags, trigger: { kind: "interval", ts: "2026-12-01T12:00:00Z", changed: [] }, tag: n => { if (!tags[n]) throw new Error("tag not selected: " + n); return tags[n]; }, emit: (p) => { payload = p; }, skip: (r) => { skipped = r || "skipped"; }, log: (...a) => lines.push(a.join(" ")) });
  try { script.runInContext(ctx, { timeout: 200 }); } catch (e) { return { ok: false, errors: [{ line: 1, column: 1, message: "run: " + e.message }], log: lines }; }
  return { ok: true, errors, payload: skipped ? { skipped } : payload, log: doRun ? lines : undefined };
}
http.createServer((req, res) => {
  const send = (code, body, type) => { res.writeHead(code, { "content-type": type || "application/json", "content-security-policy": csp, "x-content-type-options": "nosniff" }); res.end(body); };
  if (req.method === "POST" && req.url === "/api/v1/streams/demo/preview") {
    let b = ""; req.on("data", c => b += c); req.on("end", () => { const j = JSON.parse(b || "{}"); send(200, JSON.stringify(run(j.source || "", j.run))); }); return;
  }
  let p = decodeURIComponent(req.url.split("?")[0]); if (p === "/") p = "/index.html";
  const file = [path.join(root, p), path.join(out, p)].find(f => (f.startsWith(root) || f.startsWith(out)) && !f.includes("..") && fs.existsSync(f) && fs.statSync(f).isFile());
  if (!file) return send(404, "{}");
  send(200, fs.readFileSync(file), types[path.extname(file)] || "application/octet-stream");
}).listen(+process.env.PORT || 8090, "127.0.0.1", () => console.log("spike on", process.env.PORT || 8090, "CSP:", csp));
