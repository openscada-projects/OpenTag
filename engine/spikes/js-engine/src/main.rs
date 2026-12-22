//! RFC 0006 §16 spike: one script workload, two engines. `--features boa` or `--features quickjs`.
//! Usage: opentag-js-spike all | w1 | w2 | w3 | ctx | features | globals | limits | child <test>

use std::time::{Duration, Instant};

#[cfg(feature = "boa")]
mod eng {
    use super::*;
    use boa_engine::{js_string, Context, JsValue, Source};

    pub const NAME: &str = "boa";

    pub struct Js {
        ctx: Context,
    }

    pub struct Limits {
        pub loop_iterations: u64,
        pub recursion: usize,
        pub stack: usize,
        #[allow(dead_code)]
        pub memory: Option<usize>,
        #[allow(dead_code)]
        pub wall: Option<Duration>,
    }

    impl Js {
        pub fn new(l: &Limits) -> Js {
            let mut ctx = Context::default();
            let rl = ctx.runtime_limits_mut();
            rl.set_loop_iteration_limit(l.loop_iterations);
            rl.set_recursion_limit(l.recursion);
            rl.set_stack_size_limit(l.stack);
            Js { ctx }
        }
        pub fn run(&mut self, code: &str) -> Result<String, String> {
            let v = self.ctx.eval(Source::from_bytes(code)).map_err(|e| e.to_string())?;
            Ok(v.to_string(&mut self.ctx).map_err(|e| e.to_string())?.to_std_string_escaped())
        }
        pub fn call_str(&mut self, func: &str, arg: &str) -> Result<String, String> {
            let f = self
                .ctx
                .global_object()
                .get(boa_engine::JsString::from(func), &mut self.ctx)
                .map_err(|e| e.to_string())?;
            let callable = f.as_callable().ok_or("not callable")?;
            let r = callable
                .call(&JsValue::undefined(), &[JsValue::from(boa_engine::JsString::from(arg))], &mut self.ctx)
                .map_err(|e| e.to_string())?;
            Ok(r.to_string(&mut self.ctx).map_err(|e| e.to_string())?.to_std_string_escaped())
        }
        pub fn call_nums(&mut self, func: &str, a: f64, b: f64) -> Result<f64, String> {
            let f = self
                .ctx
                .global_object()
                .get(boa_engine::JsString::from(func), &mut self.ctx)
                .map_err(|e| e.to_string())?;
            let callable = f.as_callable().ok_or("not callable")?;
            let r = callable
                .call(&JsValue::undefined(), &[JsValue::from(a), JsValue::from(b)], &mut self.ctx)
                .map_err(|e| e.to_string())?;
            r.to_number(&mut self.ctx).map_err(|e| e.to_string())
        }
        pub fn has_wall_limit() -> bool {
            false
        }
        pub fn has_memory_limit() -> bool {
            false
        }
    }
    #[allow(unused)]
    fn _unused() -> boa_engine::JsString {
        js_string!("x")
    }
}

#[cfg(feature = "quickjs")]
mod eng {
    use super::*;
    use rquickjs::{Context, Function, Runtime};

    pub const NAME: &str = "quickjs";

    pub struct Js {
        _rt: Runtime,
        ctx: Context,
        deadline: std::sync::Arc<std::sync::Mutex<Option<Instant>>>,
    }

    pub struct Limits {
        #[allow(dead_code)]
        pub loop_iterations: u64,
        #[allow(dead_code)]
        pub recursion: usize,
        pub stack: usize,
        pub memory: Option<usize>,
        pub wall: Option<Duration>,
    }

    impl Js {
        pub fn new(l: &Limits) -> Js {
            let rt = Runtime::new().expect("runtime");
            if let Some(m) = l.memory {
                rt.set_memory_limit(m);
            }
            rt.set_max_stack_size(l.stack);
            let deadline = std::sync::Arc::new(std::sync::Mutex::new(None::<Instant>));
            if l.wall.is_some() {
                let d = deadline.clone();
                rt.set_interrupt_handler(Some(Box::new(move || d.lock().unwrap().is_some_and(|t| Instant::now() > t))));
            }
            let ctx = Context::full(&rt).expect("context");
            let me = Js { _rt: rt, ctx, deadline };
            if let Some(w) = l.wall {
                WALL.with(|c| c.set(Some(w)));
            }
            me
        }
        fn arm(&self) {
            if let Some(w) = WALL.with(|c| c.get()) {
                *self.deadline.lock().unwrap() = Some(Instant::now() + w);
            }
        }
        pub fn run(&mut self, code: &str) -> Result<String, String> {
            self.arm();
            self.ctx.with(|c| {
                let v: rquickjs::Value = c.eval(code).map_err(|e| format!("{e} {:?}", c.catch()))?;
                let s: rquickjs::convert::Coerced<String> = v.get().map_err(|e| e.to_string())?;
                Ok(s.0)
            })
        }
        pub fn call_str(&mut self, func: &str, arg: &str) -> Result<String, String> {
            self.arm();
            self.ctx.with(|c| {
                let f: Function = c.globals().get(func).map_err(|e| e.to_string())?;
                f.call::<_, String>((arg,)).map_err(|e| format!("{e} {:?}", c.catch()))
            })
        }
        pub fn call_nums(&mut self, func: &str, a: f64, b: f64) -> Result<f64, String> {
            self.arm();
            self.ctx.with(|c| {
                let f: Function = c.globals().get(func).map_err(|e| e.to_string())?;
                f.call::<_, f64>((a, b)).map_err(|e| e.to_string())
            })
        }
        pub fn has_wall_limit() -> bool {
            true
        }
        pub fn has_memory_limit() -> bool {
            true
        }
    }

    thread_local! {
        static WALL: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
    }
}

use eng::{Js, Limits, NAME};

/// What the host runs before a user script: no dynamic code, no shared memory, no timers or weak references.
const HARDEN: &str = r#"
(() => {
  const dead = () => { throw new TypeError("dynamic code is not available"); };
  const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
  const GeneratorFunction = Object.getPrototypeOf(function* () {}).constructor;
  for (const F of [Function, AsyncFunction, GeneratorFunction]) {
    try { Object.defineProperty(F.prototype, "constructor", { value: dead, writable: false, configurable: false }); } catch (e) {}
  }
  for (const name of ["eval", "Function", "SharedArrayBuffer", "Atomics", "WeakRef", "FinalizationRegistry", "queueMicrotask", "Temporal", "WebAssembly"]) {
    try { delete globalThis[name]; } catch (e) {}
  }
})();
"#;

fn sandbox() {
    let attempts: &[(&str, &str)] = &[
        ("eval", r#"typeof eval === "function" ? eval("1+1") : "absent""#),
        ("Function ctor", r#"typeof Function === "function" ? Function("return 1+1")() : "absent""#),
        ("(f).constructor", r#"(function(){}).constructor("return 1+1")()"#),
        ("[].constructor.constructor", r#"[].constructor.constructor("return 1+1")()"#),
        ("async fn constructor", r#"Object.getPrototypeOf(async function(){}).constructor("return 1")"#),
        ("generator fn constructor", r#"Object.getPrototypeOf(function*(){}).constructor("return 1")"#),
        ("globalThis.constructor", r#"typeof globalThis.constructor"#),
        ("import()", r#"typeof import("x")"#),
    ];
    for hardened in [false, true] {
        let mut js = Js::new(&limits());
        if hardened {
            js.run(HARDEN).expect("harden");
        }
        let results: Vec<String> = attempts
            .iter()
            .map(|(n, c)| match js.run(c) {
                Ok(v) => format!("{n}={v}"),
                Err(e) => format!("{n}=ERR({})", e.lines().next().unwrap_or("").chars().take(40).collect::<String>()),
            })
            .collect();
        println!(
            "{NAME} dynamic-code attempts, hardening prelude {}: {}",
            if hardened { "ON" } else { "off" },
            results.join("; ")
        );
    }
}

fn limits() -> Limits {
    Limits {
        loop_iterations: 5_000_000,
        recursion: 400,
        stack: 512 * 1024,
        memory: Some(16 * 1024 * 1024),
        wall: Some(Duration::from_millis(50)),
    }
}

/// The shape script of workload W1: 100 samples in, a renamed, scaled, filtered JSON object out.
const W1: &str = r#"
const UNITS = { bar: 1, psi: 0.0689476, kpa: 0.01 };
function shape(frame) {
  const out = {};
  let bad = 0;
  for (const s of frame.samples) {
    if (s.quality !== "good") { bad++; continue; }
    const k = s.tag.toLowerCase().replace(/[^a-z0-9]+/g, "_");
    const f = UNITS[s.unit] ?? 1;
    out[k] = typeof s.value === "number" ? Math.round(s.value * f * 100) / 100 : s.value;
  }
  return { topic: `plant/${frame.samples[0].device}/data`, payload: { ts: frame.at, bad, data: out } };
}
globalThis.__call = (text) => JSON.stringify(shape(JSON.parse(text)));
"#;

/// W2: a stateful moving average over many tags (state across calls).
const W2: &str = r#"
const state = {};
function shape(frame) {
  const out = {};
  for (const s of frame.samples) {
    const w = (state[s.path] ??= []);
    w.push(s.value);
    if (w.length > 10) w.shift();
    out[s.path] = w.reduce((a, b) => a + b, 0) / w.length;
  }
  return out;
}
globalThis.__avg = (text) => JSON.stringify(shape(JSON.parse(text)));
"#;

/// W3: a derived-tag expression.
const W3: &str = "globalThis.__expr = (a, b) => a + b * 2;";

fn frame(n: usize, i: usize) -> String {
    let samples: Vec<String> = (0..n)
        .map(|k| {
            format!(
                r#"{{"channel":"Plant A","device":"PLC1","tag":"FLOW_{k}","path":"Plant A/PLC1/FLOW_{k}","dtype":"float32","value":{},"quality":"{}","ts":"2026-12-01T10:00:00.200Z","unit":"{}"}}"#,
                (k * 7 + i) as f64 / 3.0,
                if k % 17 == 0 { "bad" } else { "good" },
                ["bar", "psi", "kpa"][k % 3]
            )
        })
        .collect();
    format!(r#"{{"trigger":"on_change","at":"2026-12-01T10:00:00.250Z","samples":[{}]}}"#, samples.join(","))
}

fn rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        })
        .unwrap_or(0)
}

fn pct(sorted: &[Duration], p: f64) -> f64 {
    sorted[((sorted.len() as f64 - 1.0) * p) as usize].as_secs_f64() * 1e6
}

fn bench_str(label: &str, js: &mut Js, func: &str, frames: &[String], calls: usize) {
    for f in frames.iter().take(20) {
        js.call_str(func, f).expect("warm-up");
    }
    let mut times = Vec::with_capacity(calls);
    let mut bytes = 0usize;
    let total = Instant::now();
    for i in 0..calls {
        let f = &frames[i % frames.len()];
        let t = Instant::now();
        let r = js.call_str(func, f).expect("call");
        times.push(t.elapsed());
        bytes += r.len();
    }
    let total = total.elapsed();
    times.sort();
    let mean = total.as_secs_f64() / calls as f64 * 1e6;
    println!(
        "{NAME} {label}: {calls} calls in {:.2} s, mean {mean:.0} us, p50 {:.0} us, p99 {:.0} us, max {:.0} us; 50 calls/s = {:.1} % of one core; out {} B/call",
        total.as_secs_f64(),
        pct(&times, 0.5),
        pct(&times, 0.99),
        pct(&times, 1.0),
        mean * 50.0 / 1e4,
        bytes / calls
    );
}

fn w1() {
    let mut js = Js::new(&limits());
    js.run(W1).expect("script");
    let frames: Vec<String> = (0..50).map(|i| frame(100, i)).collect();
    bench_str("W1 100 samples -> JSON", &mut js, "__call", &frames, 3000);
}

fn w2() {
    let mut js = Js::new(&limits());
    js.run(W2).expect("script");
    let frames: Vec<String> = (0..20).map(|i| frame(1000, i)).collect();
    bench_str("W2 1000-tag moving average", &mut js, "__avg", &frames, 200);
}

fn w3() {
    let mut js = Js::new(&limits());
    js.run(W3).expect("script");
    for i in 0..1000 {
        js.call_nums("__expr", i as f64, 2.0).unwrap();
    }
    let n = 200_000;
    let mut times = Vec::with_capacity(n);
    let total = Instant::now();
    for i in 0..n {
        let t = Instant::now();
        let v = js.call_nums("__expr", i as f64, 2.0).unwrap();
        times.push(t.elapsed());
        assert_eq!(v, i as f64 + 4.0);
    }
    let total = total.elapsed();
    times.sort();
    println!(
        "{NAME} W3 derived expression: {n} calls in {:.2} s, mean {:.1} us, p50 {:.1} us, p99 {:.1} us ({:.0} calls/s on one core)",
        total.as_secs_f64(),
        total.as_secs_f64() / n as f64 * 1e6,
        pct(&times, 0.5),
        pct(&times, 0.99),
        n as f64 / total.as_secs_f64()
    );
}

fn ctx_cost() {
    let l = limits();
    let t = Instant::now();
    let n = 200;
    for _ in 0..n {
        let _ = Js::new(&l);
    }
    println!("{NAME} context create: {:.2} ms each (empty, {n} runs)", t.elapsed().as_secs_f64() * 1000.0 / n as f64);
    let t = Instant::now();
    for _ in 0..n {
        let mut j = Js::new(&l);
        j.run(W1).unwrap();
    }
    println!(
        "{NAME} context create + load the W1 script: {:.2} ms each",
        t.elapsed().as_secs_f64() * 1000.0 / n as f64
    );
    let before = rss_kib();
    let mut keep = Vec::new();
    for _ in 0..64 {
        let mut j = Js::new(&l);
        j.run(W1).unwrap();
        j.call_str("__call", &frame(100, 1)).unwrap();
        keep.push(j);
    }
    let after = rss_kib();
    println!(
        "{NAME} memory: 64 live contexts with W1 loaded and called once: RSS {} -> {} KiB, {:.0} KiB per context",
        before,
        after,
        (after.saturating_sub(before)) as f64 / 64.0
    );
    drop(keep);
}

fn features() {
    let tests: &[(&str, &str)] = &[
        ("JSON", r#"JSON.stringify(JSON.parse('{"a":[1,2,{"b":null}]}'))==='{"a":[1,2,{"b":null}]}'"#),
        ("Date ISO round trip", r#"new Date("2026-12-01T10:00:00.250Z").toISOString()==="2026-12-01T10:00:00.250Z""#),
        ("Date arithmetic", r#"new Date(Date.UTC(2026,11,1)).getTime()===1796083200000"#),
        ("Math", r#"Math.round(2.5)===3 && Math.max(1,2,3)===3 && Math.hypot(3,4)===5 && Math.trunc(-1.7)===-1"#),
        (
            "Array map/filter/reduce/find/some/every/sort",
            r#"[3,1,2].map(x=>x*2).filter(x=>x>2).reduce((a,b)=>a+b,0)===10 && [1,2].find(x=>x>1)===2 && [1].some(x=>x)&&[1].every(x=>x)&&[3,1,2].sort().join()==="1,2,3""#,
        ),
        (
            "Array flat/flatMap/at/includes",
            r#"[[1],[2]].flat().length===2 && [1,2].flatMap(x=>[x,x]).length===4 && [1,2,3].at(-1)===3 && [1].includes(1)"#,
        ),
        ("Array toSorted/findLast (ES2023)", r#"[3,1].toSorted().join()==="1,3" && [1,2,3].findLast(x=>x<3)===2"#),
        (
            "Object entries/fromEntries/assign",
            r#"Object.fromEntries(Object.entries({a:1})).a===1 && Object.assign({}, {b:2}).b===2"#,
        ),
        (
            "Object.groupBy (ES2024)",
            r#"typeof Object.groupBy==="function" && Object.groupBy([1,2,3],x=>x%2?"o":"e").o.length===2"#,
        ),
        (
            "Map/Set/WeakMap",
            r#"new Map([[1,2]]).get(1)===2 && new Set([1,1]).size===1 && new WeakMap() instanceof WeakMap"#,
        ),
        ("template literals", "`a${1+1}b`===\"a2b\""),
        (
            "destructuring/spread/rest",
            r#"(()=>{const {a,...r}={a:1,b:2}; const [x,...y]=[1,2,3]; return a===1&&r.b===2&&x===1&&y.length===2&&[...y,4].length===3;})()"#,
        ),
        ("optional chaining and ??", r#"({a:null}).a?.b===undefined && (null ?? 5)===5"#),
        ("let/const/arrow/default args", r#"((a, b=2)=>a+b)(1)===3"#),
        (
            "classes and getters",
            r#"(()=>{class A{#p=1; get v(){return this.#p} static s(){return 2}}; return new A().v===1 && A.s()===2;})()"#,
        ),
        (
            "BigInt",
            r#"(2n**64n).toString()==="18446744073709551616" && BigInt.asUintN(64,-1n)===18446744073709551615n"#,
        ),
        (
            "typed arrays",
            r#"(()=>{const b=new Uint8Array(4); new DataView(b.buffer).setUint16(0,0x1234); return b[0]===0x12 && new Float32Array(1).BYTES_PER_ELEMENT===4;})()"#,
        ),
        ("TextEncoder/TextDecoder", r#"typeof TextEncoder==="function" && new TextEncoder().encode("é").length===2"#),
        (
            "String padStart/replaceAll/localeCompare",
            r#""5".padStart(3,"0")==="005" && "a-b-c".replaceAll("-","+")==="a+b+c" && "a".localeCompare("b")<0"#,
        ),
        (
            "regex named groups, lookbehind, sticky",
            r#"/(?<y>\d{4})/.exec("in 2026").groups.y==="2026" && /(?<=\$)\d+/.exec("$42")[0]==="42""#,
        ),
        ("generators and iterators", r#"(()=>{function* g(){yield 1; yield 2;} return [...g()].length===2;})()"#),
        (
            "Symbol, Proxy, Reflect",
            r#"typeof Symbol.iterator==="symbol" && new Proxy({}, {get:()=>7}).x===7 && Reflect.ownKeys({a:1}).length===1"#,
        ),
        ("exponent, numeric separators, toFixed", r#"2**10===1024 && 1_000===1000 && (1.005).toFixed(2)==="1.00""#),
        (
            "labels, getters/setters, tagged templates",
            r#"(()=>{const t=(s,...v)=>s.raw.join("|")+v.join(); return t`a${1}b`==="a|b1";})()"#,
        ),
        ("structuredClone", r#"typeof structuredClone==="function""#),
        ("Intl", r#"typeof Intl==="object""#),
        ("async/await and Promise (not needed)", r#"typeof Promise==="function""#),
        ("eval/Function present (to be removed)", r#"typeof eval==="function" && typeof Function==="function""#),
    ];
    let mut js = Js::new(&limits());
    let mut fails = Vec::new();
    for (name, code) in tests {
        match js.run(code) {
            Ok(r) if r == "true" => {}
            Ok(r) => fails.push(format!("{name}: false ({r})")),
            Err(e) => fails.push(format!("{name}: error {}", e.lines().next().unwrap_or(""))),
        }
    }
    println!("{NAME} ES features: {} of {} pass", tests.len() - fails.len(), tests.len());
    for f in fails {
        println!("  FAIL {f}");
    }
    // determinism: replace the clock and the random source from the script itself
    let det = r#"(()=>{ const Real=Date; const FIXED=1796083200000;
        globalThis.Date = class extends Real { constructor(...a){ if(a.length===0) super(FIXED); else super(...a);} static now(){return FIXED;} };
        let s=12345; Math.random=()=>{ s=(s*1103515245+12345)%2147483648; return s/2147483648; };
        return Date.now()===FIXED && new Date().getTime()===FIXED && Math.random()===Math.random()===false && new Date("2026-01-01T00:00:00Z").getTime()===1767225600000; })()"#;
    println!("{NAME} determinism (Date and Math.random replaced from script): {:?}", js.run(det));
}

fn globals() {
    let mut js = Js::new(&limits());
    let names = js.run("Object.getOwnPropertyNames(globalThis).sort().join(' ')").unwrap();
    println!("{NAME} globals: {names}");
    let probe = js
        .run(r#"["fetch","require","process","setTimeout","setInterval","XMLHttpRequest","WebAssembly","console","print","std","os","queueMicrotask","SharedArrayBuffer","Atomics","FinalizationRegistry","WeakRef","Intl","TextEncoder"].filter(n=>typeof globalThis[n]!=="undefined").join(" ")"#)
        .unwrap();
    println!("{NAME} dangerous/IO globals present: [{probe}]");
}

fn child(test: &str) {
    let mut js = Js::new(&limits());
    let code = match test {
        "loop" => "while(true){}",
        "loop_alloc" => "let a=[]; while(true){ a.push({x:1}); }",
        "bomb" => "const a=[]; for(;;) a.push(new Array(100000).fill(1));",
        "bigstring" => "'x'.repeat(1<<30).length",
        "bigarray" => "new Array(1<<28).fill(0).length",
        "recursion" => "function f(n){return f(n+1)+1} f(0)",
        "regex" => "/(a+)+$/.test('a'.repeat(40)+'b')",
        "output" => "let s='x'; for(let i=0;i<30;i++) s+=s; s.length",
        _ => panic!("unknown test"),
    };
    let t = Instant::now();
    let r = js.run(code);
    println!(
        "{NAME} limit test {test}: stopped after {:.0} ms with {}",
        t.elapsed().as_secs_f64() * 1000.0,
        match r {
            Ok(v) => format!("a result ({})", v.chars().take(40).collect::<String>()),
            Err(e) => format!("an error ({})", e.lines().next().unwrap_or("").chars().take(70).collect::<String>()),
        }
    );
}

fn limit_tests() {
    println!(
        "{NAME} limits offered: wall-time interrupt {}, memory cap {}, loop budget and stack limit (see code)",
        Js::has_wall_limit(),
        Js::has_memory_limit()
    );
    let exe = std::env::current_exe().unwrap();
    for test in ["loop", "loop_alloc", "bomb", "bigstring", "bigarray", "recursion", "regex", "output"] {
        // each test in its own process, 20 s wall clock and 3 GB of address space at most
        let cmd = format!("ulimit -v 3000000; timeout 20 '{}' child {test} 2>&1", exe.display());
        let t = Instant::now();
        let out = std::process::Command::new("sh").arg("-c").arg(&cmd).output().expect("sh");
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text.lines().last().unwrap_or("").to_string();
        if line.contains("limit test") {
            println!("{line}");
        } else {
            println!(
                "{NAME} limit test {test}: process ended after {:.1} s without a clean answer (exit {:?}): {}",
                t.elapsed().as_secs_f64(),
                out.status.code(),
                line.chars().take(90).collect::<String>()
            );
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str).unwrap_or("all") {
        "w1" => w1(),
        "w2" => w2(),
        "w3" => w3(),
        "ctx" => ctx_cost(),
        "features" => features(),
        "globals" => globals(),
        "sandbox" => sandbox(),
        "limits" => limit_tests(),
        "child" => child(&args[1]),
        _ => {
            ctx_cost();
            w1();
            w2();
            w3();
            features();
            globals();
            sandbox();
            limit_tests();
        }
    }
}
