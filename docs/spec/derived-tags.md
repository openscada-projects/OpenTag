# Derived tags (the KEPServerEX Advanced Tags equivalent)

Status: draft v1 (D-260). Engine: `opencap-streams::derived` (RFC 0006 §9.4). Vectors: `tests/conformance/derived/`.

A **derived tag** is a tag whose value is computed from other tags of the same node. It exists in the tag store only: it is
never written to a PLC (ADR-0008, RFC 0002 §14: link tags that copy a value to a device stay forbidden, so KEPServerEX's
Link Tag has no equivalent here). To every reader it looks like any other tag: MQTT payloads, the OPC UA server, the REST
values routes, the Quick Client, streams and other derived tags all see it.

## 1. Names

- `id`: a slug of 1 to 40 characters `[a-z0-9-]`, unique among derived tags. It names the tag in the API and in events.
- `path`: `Channel/Device/Tag`, the same shape as a PLC tag path, so every consumer addresses it the same way. The tag part
  may contain groups with dots (`Totals.Flow`). Rules:
  - `Channel/Device` is the **virtual device** that holds the tag. It must not be a device of the project (one writer per
    device, ADR-0005). Several derived tags may share a virtual device; that is how they are grouped. The channel may be a
    channel of the project (the virtual device then shows under it in the OPC UA address space) or a new name.
  - the names follow the naming rules of channels, devices and tags (no `/` in a part, not empty, 1 to 128 characters),
    and the reserved words of the system-tag folders (`_System`, `_Statistics`).
  - the UI proposes `Derived/Calc/<name>`.
  - two derived tags cannot have the same `path`, and a path cannot equal a tag path of the project.
- `inputs`: `{name: path}`. A name is an identifier `[A-Za-z_][A-Za-z0-9_]{0,31}` (so the expression can use it), not a
  reserved word of the language, at most 64 inputs per tag. A path is a tag path of the project or another derived tag
  (the tag of a disabled device or a disabled tag cannot be an input). **System tags as inputs are deferred**: their
  store folders are not addressed by `Channel/Device/Tag`.
- `dtype`: `bool`, `int16`, `uint16`, `int32`, `uint32`, `int64`, `uint64`, `float32`, `float64`, `string`. A numeric result is **rounded half away from zero** for an integer `dtype` and must fit it (else it is an evaluation error); `float32`
  rounds to 32 bits. `unit`
  (optional) is shown by the UIs and sent as the OPC UA engineering unit; it does not convert anything.

## 2. Kinds

| `kind` | what it computes | needs |
|---|---|---|
| `expression` (default) | one expression of the inputs | `expression` |
| `script` | a JavaScript function body of the inputs, with `ctx.state` between calls | `script` |
| `totalizer` | the integral of a rate input over time, with an optional reset input | `rate`, `per`, optional `reset`, `persist` |
| `window` | an aggregate of one input over a sliding time window | `of`, `aggregate`, `window_s` |

### 2.1 Expressions

The language is a JavaScript expression (RFC 0006 §9.1). The **plain** subset runs without a JavaScript context, in a few
microseconds:

- numbers (`12`, `0.5`, `1e3`, `0x1F`), `true`, `false`, the inputs by name, parentheses (no strings: a tag with a text
  input takes the script engine);
- `+ - * / % **`, `< <= > >= == != === !==` (as JavaScript: `==` of a number and a boolean converts), `&& || !` (they
  give an operand, as JavaScript does), the conditional `c ? a : b`;
- the functions of section 2.2.

Anything else (bitwise operators, arrow functions, `Math.sin`, member access, `let`) makes the tag a **script-engine
expression**: the same expression runs in a QuickJS context with the limits of section 7. The user does not choose; the
editor shows which path a tag takes. Both paths give the same answer for the plain subset (a conformance vector checks it).

Numbers are 64-bit floats on both paths. A 64-bit integer input beyond 2^53 loses precision; the engine says so once, as
a `precision_loss` warning of the tag.

### 2.2 Functions

All of them exist on both paths with the same meaning. `x` and the arguments are numbers unless said otherwise.

| function | meaning |
|---|---|
| `avg(a, b, ...)` | mean of the arguments (aggregate) |
| `min(a, b, ...)`, `max(a, b, ...)` | smallest, largest |
| `sum(a, b, ...)` | sum |
| `count(a, b, ...)` | how many arguments are `true` or non-zero |
| `abs(x)`, `sign(x)`, `sqrt(x)`, `pow(x, y)`, `exp(x)`, `ln(x)`, `log10(x)` | the usual |
| `round(x)`, `round(x, digits)`, `floor(x)`, `ceil(x)`, `trunc(x)` | rounding; `round` is half away from zero |
| `clamp(x, lo, hi)` | `x` limited to `lo..hi` |
| `scale(x, in_lo, in_hi, out_lo, out_hi)` | linear scaling, no clamping (`in_lo == in_hi` is an error) |
| `bit(x, n)` | bit `n` (0 to 63) of the integer `x`, as a boolean |
| `bits(x, lo, width)` | the `width` bits of `x` from bit `lo`, as an integer (extraction) |
| `between(x, lo, hi)` | `lo <= x && x <= hi` |
| `good(x)` | `true` when the input `x` has a value (a not-good input reads as `NaN`; see section 3) |

`bit` and `bits` take the integer part of `x` as a 64-bit integer (two's complement for negatives); a non-integer or a
value outside the 64-bit range is an error of the evaluation (section 3). An empty argument list of `avg`, `min`, `max`
is an error, `sum()` is 0.

**Conditionals** are the `?:` operator (and `&&`, `||` as in JavaScript). A conditional picks a **value**; it is not a
quality rule.

**Scaling** is `scale()` (or plain `x * k + b`). A tag's own `scale` block (TAG-10) is a property of a PLC tag and does not
apply to a derived tag.

### 2.3 Scripts

`script` is a function body. The parameters are the inputs by name and `ctx`:

```js
// inputs: a, b
const r = a - b;
ctx.state.max = Math.max(ctx.state.max ?? r, r);
return ctx.state.max;           // a number, string or boolean; or {value, quality}
```

`ctx` is the subset of the script API (`schema/opencap-script.d.ts`) that makes sense without a frame: `ctx.now` (the
evaluation time), `ctx.state` (kept between calls, lost at a reload) and `ctx.log` (does nothing yet); `ctx.units.convert`
throws. There is no way to read another tag by path (so the
dependency graph is exactly `inputs`) and no way to write anything.

### 2.4 Totalizer

`{"kind": "totalizer", "inputs": {"flow": "Plant A/PLC1/FLOW"}, "rate": "flow", "per": "hour", "reset": "rst"}`

The total grows by `rate * elapsed` with the rate held from the previous evaluation (rectangle rule): a flow in m3/h
for 90 s adds `flow * 90 / 3600`. `per` is the time unit of the rate: `second`, `minute`, `hour` or `day`. `reset`
names a boolean or numeric input: the total goes to 0 on its rising edge (false to true, 0 to non-zero). The default
trigger is `interval` 1000 ms (an `on_change` totalizer would stop counting while the rate stays constant).

While the rate input is bad the total is **held** (output bad, see 3) and the time of the bad period is not integrated: when
the input is good again, integration restarts from that moment. A gap longer than 10 trigger periods (the engine was
stopped or starved) is treated as a bad period, never integrated. By default the total is **kept in memory only**: a reload of the configuration keeps it, a restart of the engine begins at 0.
With `"persist": true` the total (and the state of the reset edge) is also written to `derived-state.json` in the node's
state directory (next to the outbox), every 10 s when it changed and at shutdown, to a temporary file renamed over the
old one. After a restart the total continues from the saved value; the time the engine was down is not integrated. A
crash loses at most the last 10 s of counting. A missing or unreadable file is a warning and the total starts at 0.

### 2.5 Window aggregates

`{"kind": "window", "inputs": {"t": "Plant A/PLC1/TEMP"}, "of": "t", "aggregate": "avg", "window_s": 300}`

`aggregate` is `avg`, `min`, `max`, `sum` or `delta` (newest sample minus oldest). `window_s` is 1 to 86 400. The tag has
exactly one input and a numeric `dtype`. The default trigger is `interval` 1000 ms, and each evaluation adds one sample;
the result covers the samples of the last `window_s` seconds. With the `on_change` trigger a sample is added only when the
input changes, so `avg` is then an average of the changes, not of time. While the input is not good (and `quality` is
`propagate`) the output takes that quality and no sample is added; the older samples stay until they age out. The samples
are in memory: a restart or a reload of the configuration starts the window empty, and the first evaluations
aggregate what has been seen so far.

## 3. Quality and timestamp

The qualities of the tag store are `good`, `stale` (never read, or older than allowed: "uncertain"), `bad_comm`,
`bad_config`, `bad_decode`. A derived tag's quality is:

1. **`quality: "propagate"` (default).** The output takes the **worst quality of its inputs**, in the order
   good < stale < bad_decode < bad_config < bad_comm. With any input not good the expression is **not evaluated**; the tag is written with that
   quality and, as for a PLC tag, the store keeps the last good value beside it. An input that has never had a value counts as `stale`. This is the rule of ROADMAP "any bad input gives
   a bad output".
2. **`quality: "expression"`.** The tag is evaluated whatever the inputs' quality; a not-good input has the value
   `NaN` (on both paths), and the expression can ask `good(a)`. The result is `good` unless a script returns `{value,
   quality}` (`good`, `stale`, `bad_comm`, `bad_config` or `bad_decode`). This is how to write "the average of the
   inputs that are good": `avg`, `min`, `max` and `sum` skip `NaN` arguments (`avg` and `min`/`max` give an error when
   none is left).
3. **An evaluation error** (division by zero, a non-finite result, a conversion that does not fit `dtype`, a script
   exception, a limit hit) gives `bad_decode` (the store keeps the last good value beside it), counts in the tag's error counter and keeps the last
   message, which the API shows (`last_error`). The tag carries on at the next evaluation.
4. **A tag that cannot be built** (syntax error, unknown function or input) is `bad_config`, listed under `problems` of
   the API, and does not stop any other derived tag.

The **timestamp** (`source_ts`) is the newest `source_ts` of the inputs; for an `interval` trigger and for a totalizer it
is the evaluation time. The `server_ts` is set by the store, as for every tag.

A derived tag is **written to the store only when its reading changes** (value, quality or timestamp, like any tag).

## 4. Triggers

- `{"kind": "on_change"}` (default): evaluate when any input changed. Changes that arrive together (one device batch,
  or the earlier tags of a chain) are evaluated once per batch, in dependency order.
- `{"kind": "interval", "every_ms": N}`: evaluate every `N` ms (50 to 86 400 000), whatever the inputs did.

An evaluation also happens once at start and after a config reload, so a derived tag is never missing from the store.

## 5. The dependency graph

Derived tags may use derived tags as inputs. The graph must be a **DAG**:

- a **cycle** (including a tag naming itself) is a **load error**: the project does not load, and the message names the
  cycle (`derived tags form a cycle: a -> b -> a`);
- a **depth above 8** (the longest chain of derived tags above a PLC tag) is a load error;
- an input path that is neither a tag, a system tag nor a derived tag is a load error that names the tag and the input.

One pass evaluates the tags in topological order, so a chain settles in one pass and a derived tag is never computed from
a half-updated chain.

## 6. In the tag store

Each virtual device (`Channel/Device`) is registered in the tag store with one layout holding its derived tags. The
derived task is its **one writer**; nobody else can write to it. It is **read-only for clients** by construction: the OPC
UA server exposes the nodes read-only (as all nodes), the write routes of the REST API refuse a path that is not a tag
of a project device (404), and no derived tag can be given a `write` grant.

## 7. Limits

| | default | where |
|---|---|---|
| expression length | 4 KiB | project validation |
| script length | 64 KiB | project validation |
| inputs per tag | 64 | project validation |
| derived tags per node | 10 000 | project validation |
| script CPU budget per call | 1 000 000 ticks (one tick is one call of QuickJS's interrupt handler, every 10 000 operations) | `streams.script.call_budget` in the node file |
| script wall time per call | 50 ms | `streams.script.wall_ms` |
| script heap per tag | 16 MiB | `streams.script.memory_mib` |
| `ctx.state` | 64 KiB serialised | engine |
| script tags per node | 1000 (each has a runtime of about 200 KiB) | engine |
| script threads | 1 (`streams.script.threads` applies when streams get scripts) | engine |
| failures in a row before a script tag is suspended | 10 (for 60 s) | engine |

A script has no clock (`Date.now()` is the evaluation time), no `Math.random` that differs between runs (a PRNG seeded with the tag id), no `eval`, no `Function`, no I/O. The sandbox rules of RFC 0006 §9.2 apply
unchanged.

## 8. KEPServerEX Advanced Tags: adopted, adapted, deferred

The KEPServerEX Advanced Tags plug-in builds tags from other tags. The names below are the plug-in's tag types as the
owner's brief and the KEPServerEX manual describe them; the exact property names of an exported project are read by the
importer (`import-kep`, see `docs/import/index.md`) and anything it does not recognise is kept in the import report.

| KEPServerEX type | here | status |
|---|---|---|
| Average Tag, Min-Max Tag (over several tags) | `avg()`, `min()`, `max()`, `sum()` in an expression | adopted |
| Average / Min-Max **over a time window** | `window` kind (`avg`, `min`, `max`, `sum`, `delta`) | adopted, in memory (a restart empties the window) |
| Math Tag, Complex Tag (an equation of several tags) | `expression` | adopted |
| Derived Tag (a value chosen by conditions) | `?:` in an `expression` | adopted |
| Totalizer (rate to total) | `totalizer` kind, `persist` option | adopted |
| Reference Tag (a second name for a tag) | an `expression` that names one input | adapted (the alias map, TAG-16, is the proper home) |
| bit extraction | `bit()`, `bits()` | adopted |
| scaling | `scale()` | adopted |
| Link Tag (copies a value to another tag, a PLC register included) | none | **out of scope**: it writes to devices (ADR-0008) |

Deferred: persisting the samples of a window across a restart (a window starts empty), and storing totals in the outbox
database instead of a state file. Neither blocks the use of the tag as an input of a stream or of an alarm.

## 9. API and project file

The project's `derived` list (a node without derived tags has no `derived` key):

```json
"derived": [{
  "id": "flow-total", "path": "Derived/Calc/FLOW_TOTAL", "dtype": "float64", "unit": "m3/h",
  "inputs": {"a": "Plant A/PLC1/FLOW_1", "b": "Plant A/PLC2/FLOW_1"},
  "trigger": {"kind": "on_change"},
  "expression": "a + b"
}]
```

`GET /api/v1/derived`, `GET|PUT|PATCH|DELETE /api/v1/derived/{id}`, `POST /api/v1/derived`: the rules of the streams
routes (admin, `If-Match`: 428 and 412, one audited atomic write, 422 with a `loc`). `GET /api/v1/derived/_state` tells what the engine runs: for each tag the evaluation path (`plain`, `script` or
`totalizer`), `evaluations`, `errors` and `last_error`, and the tags it could not build (`problems`). The readings are the
values of the virtual device (`GET /api/v1/devices/Derived%2FCalc/values`). `POST /api/v1/derived/_preview` evaluates a
draft against the live inputs and stores nothing; writes check that an expression compiles (a syntax error or an unknown
name is a 422 with line and column). 
