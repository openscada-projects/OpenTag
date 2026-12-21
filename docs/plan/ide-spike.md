# Script editor spike: Monaco or CodeMirror 6 for output-stream JavaScript

Status: **decided: Monaco in an isolated editor document** (D-200, accepted by the lead on the owner's delegation; CodeMirror 6 stays the fallback). Spike by the UI worker, 2026-12-01. Nothing here is wired into the UI.
Prototype: `engine/ui-spike/ide/` (`./build.sh`, then `node serve.js`; build-time npm only, nothing enters the engine build).
Written against Monaco 0.58.0 and CodeMirror 6 (all packages MIT), Chromium, localhost.

## What was built

One page, the stream editor's **Shape → JavaScript** tab, with the editor switchable at run time: select, trigger, shape
(template | jq | JavaScript), sink and delivery panes; save with format (Ctrl+S), test run (Ctrl+Enter), diff against the saved
version, snippets, tag-name completion from a tag list, a live preview pane, light/dark. The page is served with the **exact CSP
of the engine's UI** (`ui.rs`) so the CSP findings below are measured, not guessed. The engine's
`POST /api/v1/streams/{id}/preview` does not exist yet: the spike mocks it in `serve.js` with node's `vm` (syntax errors with
line and column, a run on sample values, the payload and the log). The script API (`opentag-script.d.ts`: `tags`, `tag()`,
`trigger`, `emit()`, `skip()`, `log()`) is a draft of mine for the spike; the real one is the core worker's (RFC 0003).

## Numbers

| | Monaco | CodeMirror 6 |
|---|---|---|
| Files to embed (minified) | `monaco.js` 4.16 MB, `ts.worker.js` 7.08 MB, `editor.worker.js` 0.35 MB, `monaco.css` 0.18 MB, `codicon.ttf` 0.15 MB | `cm.js` 0.54 MB (core, JS language, autocomplete, lint, merge view, themes) |
| Total raw | **11.9 MB** | **0.54 MB** (1.16 MB with Prettier for format) |
| Total gzip -9 | **2.85 MB** | **0.18 MB** (0.35 MB with Prettier) |
| Editor on screen after navigation (localhost, cold) | 0.42-0.47 s | 0.13 s |
| First TypeScript diagnostic | 1.1 s (the 7 MB worker has to start) | not applicable |
| JS heap after load | 21 MB (plus the worker) | 10 MB |

Monaco is built from the editor core and the JavaScript/TypeScript language service only (no other languages, no CSS, HTML or JSON
services): the full `editor.main` would be several MB larger. Binary size delta: `include_bytes!` stores files as they are, so
Monaco adds about **11.9 MB** to `opentag-engine`, CodeMirror about **0.5 MB**. Embedding Monaco's files already gzipped and
serving them with `Content-Encoding: gzip` (every browser accepts it) brings Monaco to about **2.9 MB**, and both are lazy:
no byte is sent until the editor opens.

## What each gives for JavaScript

| Need | Monaco | CodeMirror 6 |
|---|---|---|
| Syntax highlighting, brackets, folding, multi-cursor | yes | yes |
| IntelliSense from our `.d.ts` (members of `Tag`, `trigger.kind` values, `emit` options) | **yes, real type inference** (verified: `tag(5).valu` gives "Argument of type 'number' is not assignable…" and "Property 'valu' does not exist on type 'Tag'. Did you mean 'value'?") | no type inference: completions and hover docs are lists we write by hand, generated from the `.d.ts` at build time at best |
| Signature help | yes (verified: `emit(` shows the signature and the JSDoc) | would need our own tooltip |
| Hover | yes (built in; my automated hover probe missed the word, so **not verified here**) | yes (ours, verified) |
| Squiggles from the engine's compile check | yes (`setModelMarkers`, verified) | yes (`@codemirror/lint`, verified) |
| Squiggles from the type checker | yes | no |
| Tag-name completion inside `tag("…")` / `tags["…"]` | yes (completion provider, verified) | yes (verified) |
| Format on save | yes, built in (verified: `{a:1,\n b:   2}` becomes a clean block) | no formatter: re-indent only (verified, weak); Prettier standalone adds 0.63 MB raw / 0.17 MB gzip |
| Diff of saved vs edited | yes (diff editor, verified) | yes (`@codemirror/merge`, verified) |
| Snippets, test run, shortcuts, live preview | page code, same in both | same |
| Light and dark | yes (`vs`, `vs-dark`) | yes (`oneDark`; light is the default) |
| Accessibility | screen-reader mode built in | good, lighter markup |

## CSP, measured against `ui.rs`'s policy

The engine serves `default-src 'self'; script-src 'self'; style-src 'self'; …`.

* **CodeMirror:** one violation: its style module adds a `<style>` element. Fixed by a nonce:
  `style-src 'self' 'nonce-N'` and `EditorView.cspNonce.of(N)` (verified, zero violations). The engine would put a fresh nonce
  in the CSP header and in a `<meta name="csp-nonce">` of `index.html` on each response.
* **Monaco:** needs `style-src 'unsafe-inline'`: it creates `<style>` elements **and** sets `style` attributes, and a nonce does
  not cover attributes (violation classes seen: `style-src-elem`, `style-src-attr`). Workers: with `MonacoEnvironment.getWorkerUrl`
  Monaco starts a blob worker (`worker-src blob:` violation, and the language service degrades); with `getWorker` returning
  `new Worker("monaco/ts.worker.js")` the workers are same-origin files and **no `blob:` and no `worker-src` change is needed**
  (verified with only `style-src 'self' 'unsafe-inline'`). `script-src 'self'` stays as it is: no `unsafe-eval`, no inline script.
* Risk of `style-src 'unsafe-inline'` alone: CSS injection, no script execution; with `connect-src`, `img-src` and
  `default-src` still `'self'` there is nowhere to send data. Still a loosening of a policy the project chose deliberately.
  To keep the main UI's policy untouched, serve the editor as its own document (`/ui/editor.html`, its own CSP header; `serve()`
  already sends headers per file) and embed it in the stream page in a same-origin `<iframe>` (`frame-ancestors 'self'` and
  `X-Frame-Options: SAMEORIGIN` on that file only), talking to the page over `postMessage`.

## Recommendation

**Monaco, in an isolated editor document.** The owner asked for rich, and the difference is real: with the `.d.ts` Monaco
type-checks scripts and completes `tag("…").` members, shows signature help and formats, none of which CodeMirror can do without
a TypeScript service of our own. Costs, stated plainly: about 12 MB more in the binary (about 3 MB if embedded gzipped), a
1.1 s wait for the first type diagnostic, a vendored 12 MB bundle to keep current, and a CSP exception that the iframe contains.
If the owner prefers a small binary and strict CSP over type intelligence, CodeMirror 6 with the nonce, a generated completion
list and Prettier (about 1.2 MB raw) is a sound second choice; the page code (`ide.js`) already runs on both through one
adapter, so the choice can be reversed cheaply.

## Licences to record when vendoring (not covered by `cargo-deny`; add to `NOTICE`, which lists vendored files)

Monaco: MIT; its `ts.worker.js` contains the **TypeScript compiler (Apache-2.0)**; the codicon font is **CC-BY-4.0** (the icon
font's licence requires attribution); `ThirdPartyNotices.txt` of the monaco-editor package lists the rest. CodeMirror 6, Lezer,
Prettier: MIT. A `vendor/…-LICENSE` file per bundle, as for Alpine, and a line in `docs/licences`.

## Stream editor layout (decided in the prototype)

Left: **Select** (tags, with the tag tree to pick from), **Trigger**, then centre **Shape** with tabs *Template | jq |
JavaScript* (the editor above in the JavaScript tab, template and jq as plain text areas), then **Sink** and **Delivery**,
top to bottom in the order the data flows. Right: live preview of the payload from current values, the engine's compile
check, and the test-run log. The save and diff controls sit over the editor.

## Not done, open

* The real preview endpoint, the real script API `.d.ts` (to agree with the core worker once RFC 0003 exists), the real tag
  list (`/api/v1/browse`, `/devices/{id}/tags`); the spike mocks all three.
* Monaco hover not verified in automation; mobile and touch not tested; high-contrast theme not tested.
* Integration with the Alpine shell (the editor is imperative DOM, so it is a mount point, not an Alpine component).
* The production build of the bundles (`include_bytes!` of gzipped files, cache headers, version in the file name).

Screenshots at 2x: `ide-spike/monaco-complete.png`, `ide-spike/monaco-diff.png`, `ide-spike/codemirror-complete.png`,
`ide-spike/codemirror-diff.png`.
