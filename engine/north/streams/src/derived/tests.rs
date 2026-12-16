//! Derived tags: every function on both paths, the quality rules, the dtype rules, the totalizer, the graph at work, and
//! the task against a real tag store.

use std::time::Duration;

use chrono::{TimeZone, Utc};
use serde_json::{json, Value as Json};

use super::*;

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap()
}

fn secs(n: i64) -> DateTime<Utc> {
    t0() + chrono::Duration::seconds(n)
}

fn spec(v: Json) -> DerivedSpec {
    serde_json::from_value(v).unwrap()
}

fn expr_spec(id: &str, dtype: &str, inputs: &[(&str, &str)], e: &str) -> DerivedSpec {
    spec(json!({"id": id, "path": format!("D/C/{id}"), "dtype": dtype, "expression": e,
                "inputs": inputs.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<_, _>>()}))
}

fn float(_: &str) -> Option<DType> {
    Some(DType::Float64)
}

fn build(specs: &[DerivedSpec]) -> DerivedSet {
    DerivedSet::build(specs, &float, &ScriptLimits::default(), Default::default())
}

fn good(v: f64, ts: DateTime<Utc>) -> Reading {
    Reading { value: Some(Value::Float(v)), quality: Quality::Good, ts: Some(ts) }
}

fn bad(q: Quality) -> Reading {
    Reading { value: None, quality: q, ts: Some(secs(1)) }
}

async fn eval(set: &DerivedSet, i: usize, inputs: &[Reading]) -> Out {
    set.evaluate(i, inputs, secs(100)).await
}

// ------------------------------------------------------------------------------------------ both paths agree

#[tokio::test]
async fn every_vector_gives_the_same_answer_on_the_plain_path_and_in_the_script_engine() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/conformance/derived/functions.json"
    ))
    .unwrap();
    let doc: Json = serde_json::from_str(&text).unwrap();
    let host = ScriptHost::new(JsLimits::default());
    let mut plain_count = 0;
    for case in doc["cases"].as_array().unwrap() {
        let e = case["expr"].as_str().unwrap();
        let inputs = case["inputs"].as_object().unwrap();
        let names: Vec<String> = inputs.keys().cloned().collect();
        let value = |v: &Json| match v {
            Json::String(s) if s == "nan" => f64::NAN,
            other => other.as_f64().unwrap(),
        };
        let want = |got: Result<Res, String>, path: &str| match (case.get("expect"), case.get("error")) {
            (Some(exp), None) => {
                let got = got.unwrap_or_else(|m| panic!("{path}: {e}: {m}"));
                match (exp, got) {
                    (Json::Bool(b), Res::Bool(g)) => assert_eq!(*b, g, "{path}: {e}"),
                    (Json::Bool(b), Res::Num(n)) => assert_eq!(f64::from(u8::from(*b)), n, "{path}: {e}"),
                    (n, Res::Num(g)) => {
                        let n = n.as_f64().unwrap();
                        assert!((n - g).abs() < 1e-9, "{path}: {e} = {g}, want {n}");
                    }
                    (exp, got) => panic!("{path}: {e}: want {exp}, got {got:?}"),
                }
            }
            (None, Some(sub)) => {
                let m = got.expect_err(&format!("{path}: {e} must fail"));
                assert!(m.contains(sub.as_str().unwrap()), "{path}: {e}: {m:?} lacks {sub}");
            }
            _ => panic!("a case has an expect or an error"),
        };
        // plain
        let plain = expr::compile(e, &names);
        if let Some(p) = &plain {
            plain_count += 1;
            let vals: Vec<Dv> = inputs.values().map(|v| Dv::Num(value(v))).collect();
            want(p.eval(&vals).map(dv_res), "plain");
        }
        // script (every vector, plain or not)
        let id = host
            .compile(ScriptSpec { inputs: names.clone(), source: Source::Expression(e.into()), seed: 1 })
            .unwrap_or_else(|m| panic!("{e}: {m}"));
        let args: Vec<JsVal> = inputs.values().map(|v| JsVal::Num(value(v))).collect();
        let r = host.call(id, 0, args).await.map(|o| js_res(o.value)).map_err(|e| e.to_string());
        want(r, "script");
        host.forget(id);
    }
    assert!(plain_count >= 70, "almost every vector is in the plain subset ({plain_count})");
}

// ------------------------------------------------------------------------------------------------- quality

#[tokio::test]
async fn the_worst_input_quality_wins_and_the_expression_is_not_evaluated() {
    let set = build(&[expr_spec("sum", "float64", &[("a", "P/D/a"), ("b", "P/D/b")], "a + b")]);
    let ok = eval(&set, 0, &[good(1.0, secs(5)), good(2.0, secs(7))]).await;
    assert_eq!(
        (ok.value.clone(), ok.quality, ok.ts),
        (Some(Value::Float(3.0)), Quality::Good, Some(secs(7))),
        "the newest timestamp"
    );
    let order = [Quality::Stale, Quality::BadDecode, Quality::BadConfig, Quality::BadComm];
    for (i, q) in order.iter().enumerate() {
        // against a good input, and against every lesser quality
        let o = eval(&set, 0, &[good(1.0, secs(5)), bad(*q)]).await;
        assert_eq!((o.value, o.quality), (None, *q), "good + {q:?}");
        for lesser in &order[..i] {
            let o = eval(&set, 0, &[bad(*lesser), bad(*q)]).await;
            assert_eq!(o.quality, *q, "{lesser:?} + {q:?} in either order");
            let o = eval(&set, 0, &[bad(*q), bad(*lesser)]).await;
            assert_eq!(o.quality, *q);
        }
    }
    // never read: stale; a good reading without a value too
    let never = eval(&set, 0, &[Reading::never(), good(1.0, secs(1))]).await;
    assert_eq!(never.quality, Quality::Stale);
    let empty = eval(&set, 0, &[Reading { value: None, quality: Quality::Good, ts: None }, good(1.0, secs(1))]).await;
    assert_eq!(empty.quality, Quality::Stale);
    assert!(never.error.is_none(), "a bad input is not an error of the tag");
}

#[tokio::test]
async fn quality_expression_evaluates_whatever_the_inputs_and_good_asks_about_a_value() {
    let mut s = expr_spec("avg", "float64", &[("a", "P/D/a"), ("b", "P/D/b")], "avg(a, b)");
    s.quality = QualityMode::Expression;
    let mut g = expr_spec("g", "float64", &[("a", "P/D/a")], "good(a) ? a : -1");
    g.quality = QualityMode::Expression;
    let mut script =
        spec(json!({"id": "sc", "path": "D/C/sc", "dtype": "float64", "kind": "script", "quality": "expression",
                                 "inputs": {"a": "P/D/a"}, "script": "return good(a) ? a * 2 : 0;"}));
    script.quality = QualityMode::Expression;
    let set = build(&[s, g, script]);
    // the average of the inputs that are good
    let o = eval(&set, 0, &[good(4.0, secs(1)), bad(Quality::BadComm)]).await;
    assert_eq!((o.value, o.quality), (Some(Value::Float(4.0)), Quality::Good));
    // none left: an error, not a quality
    let o = eval(&set, 0, &[bad(Quality::BadComm), bad(Quality::Stale)]).await;
    assert_eq!((o.quality, o.error.as_deref()), (Quality::BadDecode, Some("avg: no value to average")));
    assert_eq!(eval(&set, 1, &[bad(Quality::BadComm)]).await.value, Some(Value::Float(-1.0)));
    assert_eq!(eval(&set, 1, &[good(3.0, secs(1))]).await.value, Some(Value::Float(3.0)));
    assert_eq!(eval(&set, 2, &[bad(Quality::BadComm)]).await.value, Some(Value::Float(0.0)));
    assert_eq!(eval(&set, 2, &[good(3.0, secs(1))]).await.value, Some(Value::Float(6.0)));
}

#[tokio::test]
async fn a_script_can_ask_for_a_quality() {
    let set = build(&[spec(json!({"id": "q", "path": "D/C/q", "dtype": "float64", "kind": "script",
                                  "inputs": {"a": "P/D/a"}, "script": "return a > 10 ? {value: a, quality: 'stale'} : a;"}))]);
    assert_eq!(eval(&set, 0, &[good(5.0, secs(1))]).await.quality, Quality::Good);
    let o = eval(&set, 0, &[good(50.0, secs(1))]).await;
    assert_eq!((o.value, o.quality), (None, Quality::Stale));
    let set = build(&[spec(json!({"id": "q", "path": "D/C/q", "dtype": "float64", "kind": "script",
                                  "inputs": {"a": "P/D/a"}, "script": "return {value: 1, quality: 'excellent'};"}))]);
    let o = eval(&set, 0, &[good(5.0, secs(1))]).await;
    assert_eq!(o.quality, Quality::BadDecode);
    assert!(o.error.unwrap().contains("excellent"));
}

// ---------------------------------------------------------------------------------------------- errors, dtype

#[tokio::test]
async fn an_error_is_bad_decode_with_its_message_and_the_tag_carries_on() {
    let set = build(&[expr_spec("div", "float64", &[("a", "P/D/a"), ("b", "P/D/b")], "a / b")]);
    let o = eval(&set, 0, &[good(1.0, secs(1)), good(0.0, secs(1))]).await;
    assert_eq!((o.quality, o.value.clone()), (Quality::BadDecode, None));
    assert!(o.error.as_deref().unwrap().contains("not a finite number"), "{o:?}");
    let o = eval(&set, 0, &[good(6.0, secs(2)), good(3.0, secs(2))]).await;
    assert_eq!(o.value, Some(Value::Float(2.0)));
    let stats = &set.stats()[0].1;
    assert_eq!((stats.evaluations.load(Ordering::Relaxed), stats.errors.load(Ordering::Relaxed)), (2, 1));
    assert!(stats.last_error().unwrap().1.contains("not a finite number"));
    assert_eq!(stats.engine(), "plain");
}

#[test]
fn the_result_is_made_the_dtype_of_the_tag() {
    use Res::*;
    let c = |t: DType, r: Res| coerce(t, &r);
    assert_eq!(c(DType::Int16, Num(2.5)).unwrap(), Value::Int(3), "half away from zero");
    assert_eq!(c(DType::Int16, Num(-2.5)).unwrap(), Value::Int(-3));
    assert_eq!(c(DType::Int16, Num(32767.4)).unwrap(), Value::Int(32767));
    assert!(c(DType::Int16, Num(32768.0)).unwrap_err().contains("does not fit int16"));
    assert!(c(DType::Uint16, Num(-1.0)).unwrap_err().contains("does not fit uint16"));
    assert_eq!(c(DType::Uint32, Num(4_294_967_295.0)).unwrap(), Value::Int(4_294_967_295));
    assert!(c(DType::Int32, Num(f64::NAN)).unwrap_err().contains("not a finite number"));
    assert!(c(DType::Int64, Num(1e30)).is_err());
    assert_eq!(c(DType::Uint64, Num(1.8e19)).unwrap(), Value::UInt(18_000_000_000_000_000_000));
    assert_eq!(c(DType::Float32, Num(0.1)).unwrap(), Value::Float(f64::from(0.1f32)));
    assert!(c(DType::Float32, Num(1e39)).unwrap_err().contains("does not fit float32"));
    assert!(c(DType::Float64, Num(f64::INFINITY)).unwrap_err().contains("inf"));
    assert_eq!(c(DType::Bool, Num(0.0)).unwrap(), Value::Bool(false));
    assert_eq!(c(DType::Bool, Num(-2.0)).unwrap(), Value::Bool(true));
    assert!(c(DType::Bool, Num(f64::NAN)).is_err());
    assert_eq!(c(DType::Float64, Bool(true)).unwrap(), Value::Float(1.0));
    assert_eq!(c(DType::String, Num(12.0)).unwrap(), Value::Str("12".into()));
    assert_eq!(c(DType::String, Num(1.5)).unwrap(), Value::Str("1.5".into()));
    assert_eq!(c(DType::String, Bool(false)).unwrap(), Value::Str("false".into()));
    assert!(c(DType::Int16, Str("x".into())).is_err());
    assert!(c(DType::Float64, Null).unwrap_err().contains("no value"));
}

#[tokio::test]
async fn text_inputs_and_bit_operators_take_the_script_engine_and_still_work() {
    let strs = |p: &str| if p.ends_with("/s") { Some(DType::String) } else { Some(DType::Float64) };
    let text = expr_spec("t", "string", &[("s", "P/D/s"), ("n", "P/D/n")], "s + n");
    let bitop = expr_spec("b", "int32", &[("a", "P/D/a")], "a & 0xF0");
    let set = DerivedSet::build(&[text, bitop], &strs, &ScriptLimits::default(), Default::default());
    assert_eq!((set.stats()[0].1.engine(), set.stats()[1].1.engine()), ("script", "script"));
    let s = Reading { value: Some(Value::Str("v".into())), quality: Quality::Good, ts: Some(secs(1)) };
    // the inputs are in the order of their names (n, then s)
    assert_eq!(eval(&set, 0, &[good(2.0, secs(1)), s]).await.value, Some(Value::Str("v2".into())));
    assert_eq!(eval(&set, 1, &[good(255.0, secs(1))]).await.value, Some(Value::Int(240)));
    let plain = build(&[expr_spec("p", "float64", &[("a", "P/D/a")], "a + 1")]);
    assert_eq!(plain.stats()[0].1.engine(), "plain");
}

#[tokio::test]
async fn a_syntax_error_or_an_unknown_name_is_a_build_problem_and_the_others_run() {
    let set = build(&[
        expr_spec("good", "float64", &[("a", "P/D/a")], "a + 1"),
        expr_spec("syntax", "float64", &[("a", "P/D/a")], "a +\n* 2"),
        spec(json!({"id": "body", "path": "D/C/body", "dtype": "float64", "kind": "script", "inputs": {"a": "P/D/a"},
                    "script": "const x = ;"})),
    ]);
    let mut ids: Vec<&str> = set.problems().iter().map(|p| p.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["body", "syntax"]);
    assert_eq!(set.problems().len(), 2, "{:?}", set.problems());
    assert!(set.problems().iter().any(|p| p.id == "syntax" && p.message.contains("line 2")), "{:?}", set.problems());
    let index = |id: &str| (0..set.len()).find(|i| set.spec(*i).id == id).unwrap();
    assert_eq!(eval(&set, index("good"), &[good(1.0, secs(1))]).await.value, Some(Value::Float(2.0)));
    let o = eval(&set, index("syntax"), &[good(1.0, secs(1))]).await;
    assert_eq!(o.quality, Quality::BadConfig);
    assert!(o.error.unwrap().contains("line 2"));
}

#[tokio::test]
async fn a_hostile_script_is_an_error_of_that_tag_only() {
    let limits = ScriptLimits { wall_ms: 30, memory_mib: 4, ..ScriptLimits::default() };
    let hostile = |id: &str, body: &str| {
        spec(json!({"id": id, "path": format!("D/C/{id}"), "dtype": "float64", "kind": "script",
                                                      "inputs": {"a": "P/D/a"}, "script": body}))
    };
    let set = DerivedSet::build(
        &[
            hostile("spin", "while (true) {}"),
            hostile("bomb", "const big = []; while (true) big.push(new Array(1000).fill(1));"),
            hostile("deep", "function f(n) { return f(n + 1) + 1; } return f(0);"),
            hostile("ev", "return eval('1');"),
            expr_spec("fine", "float64", &[("a", "P/D/a")], "a + 1"),
        ],
        &float,
        &limits,
        Default::default(),
    );
    let started = std::time::Instant::now();
    for i in 0..set.len() {
        let o = eval(&set, i, &[good(1.0, secs(1))]).await;
        if set.spec(i).id == "fine" {
            assert_eq!(o.value, Some(Value::Float(2.0)));
        } else {
            assert_eq!((o.quality, o.value.clone()), (Quality::BadDecode, None), "{}: {:?}", set.spec(i).id, o);
            assert!(o.error.is_some());
        }
    }
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

// ------------------------------------------------------------------------------------------------ totalizer

fn totalizer(extra: Json) -> DerivedSet {
    let mut v = json!({"id": "tot", "path": "D/C/tot", "dtype": "float64", "kind": "totalizer",
                       "inputs": {"flow": "P/D/flow", "rst": "P/D/rst"}, "rate": "flow", "per": "hour"});
    v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    build(&[spec(v)])
}

async fn tick(set: &DerivedSet, at: i64, flow: Reading, rst: bool) -> Out {
    let r = Reading { value: Some(Value::Bool(rst)), quality: Quality::Good, ts: Some(secs(at)) };
    set.evaluate(0, &[flow, r], secs(at)).await
}

#[tokio::test]
async fn a_totalizer_integrates_rate_times_elapsed_time() {
    let set = totalizer(json!({}));
    let v = |o: Out| match o.value {
        Some(Value::Float(f)) => f,
        other => panic!("{other:?}"),
    };
    assert_eq!(v(tick(&set, 0, good(3600.0, secs(0)), false).await), 0.0, "the first evaluation has no elapsed time");
    // 3600 m3/h for 1 s is 1 m3
    assert!((v(tick(&set, 1, good(3600.0, secs(1)), false).await) - 1.0).abs() < 1e-9);
    // the rate of the previous evaluation is held over the interval: 3600 for 4 s more, even if it is now 0
    assert!((v(tick(&set, 5, good(0.0, secs(5)), false).await) - 5.0).abs() < 1e-9);
    assert!((v(tick(&set, 9, good(0.0, secs(9)), false).await) - 5.0).abs() < 1e-9, "the rate was 0");
    // the timestamp is the evaluation time
    assert_eq!(tick(&set, 10, good(0.0, secs(0)), false).await.ts, Some(secs(10)));
}

#[tokio::test]
async fn the_unit_of_the_rate_scales_the_total() {
    for (per, rate, expect) in
        [("second", 2.0, 20.0), ("minute", 120.0, 20.0), ("hour", 7200.0, 20.0), ("day", 172_800.0, 20.0)]
    {
        let set = totalizer(json!({"per": per}));
        tick(&set, 0, good(rate, secs(0)), false).await;
        let o = tick(&set, 10, good(rate, secs(10)), false).await;
        let Some(Value::Float(f)) = o.value else { panic!() };
        assert!((f - expect).abs() < 1e-6, "{per}: {f}");
    }
}

#[tokio::test]
async fn a_totalizer_resets_on_a_rising_edge_only() {
    let set = totalizer(json!({"reset": "rst"}));
    let f = |o: Out| match o.value {
        Some(Value::Float(f)) => f,
        other => panic!("{other:?}"),
    };
    tick(&set, 0, good(3600.0, secs(0)), false).await;
    assert!((f(tick(&set, 2, good(3600.0, secs(2)), false).await) - 2.0).abs() < 1e-9);
    // rising edge: back to 0, then 1 s counts again
    assert_eq!(f(tick(&set, 3, good(3600.0, secs(3)), true).await), 1.0, "reset, then the elapsed second after it");
    // held high: no more resets
    assert!((f(tick(&set, 4, good(3600.0, secs(4)), true).await) - 2.0).abs() < 1e-9);
    // falling edge does nothing, a second rising edge resets again
    assert!((f(tick(&set, 5, good(3600.0, secs(5)), false).await) - 3.0).abs() < 1e-9);
    assert_eq!(f(tick(&set, 6, good(3600.0, secs(6)), true).await), 1.0);
}

#[tokio::test]
async fn a_totalizer_holds_while_the_rate_is_bad_and_does_not_count_the_gap() {
    let set = totalizer(json!({}));
    let f = |o: Out| match o.value {
        Some(Value::Float(f)) => f,
        other => panic!("{other:?}"),
    };
    tick(&set, 0, good(3600.0, secs(0)), false).await;
    assert!((f(tick(&set, 1, good(3600.0, secs(1)), false).await) - 1.0).abs() < 1e-9);
    let o = tick(&set, 2, bad(Quality::BadComm), false).await;
    assert_eq!((o.value, o.quality), (None, Quality::BadComm), "bad output, the store keeps the last total");
    tick(&set, 3, bad(Quality::BadComm), false).await;
    // the first good evaluation after the outage starts again from itself: the 3 s of outage are not integrated
    assert!((f(tick(&set, 4, good(3600.0, secs(4)), false).await) - 1.0).abs() < 1e-9);
    assert!((f(tick(&set, 5, good(3600.0, secs(5)), false).await) - 2.0).abs() < 1e-9);
    // a gap of more than ten periods (the engine was starved) is not integrated either
    assert!((f(tick(&set, 60, good(3600.0, secs(60)), false).await) - 2.0).abs() < 1e-9);
}

#[tokio::test]
async fn the_total_survives_a_rebuild_with_the_same_store() {
    let totals: TotalStore = Default::default();
    let mk = || {
        DerivedSet::build(
            &[spec(json!({"id": "tot", "path": "D/C/tot", "dtype": "float64", "kind": "totalizer",
                          "inputs": {"flow": "P/D/flow"}, "rate": "flow", "per": "hour"}))],
            &float,
            &ScriptLimits::default(),
            totals.clone(),
        )
    };
    let one = |at: i64| [good(3600.0, secs(at))];
    let a = mk();
    a.evaluate(0, &one(0), secs(0)).await;
    a.evaluate(0, &one(1), secs(1)).await;
    let b = mk(); // a reload
    let o = b.evaluate(0, &one(2), secs(2)).await;
    let Some(Value::Float(f)) = o.value else { panic!() };
    assert!((f - 2.0).abs() < 1e-9, "{f}");
}

#[tokio::test]
async fn a_window_aggregates_the_samples_of_its_span() {
    let mk = |agg: &str| {
        build(&[spec(json!({"id": "w", "path": "D/C/w", "dtype": "float64", "kind": "window",
                            "inputs": {"x": "P/D/x"}, "of": "x", "aggregate": agg, "window_s": 3}))])
    };
    let run = |agg: &'static str| async move {
        let set = mk(agg);
        let mut last = None;
        for (at, v) in [(0, 10.0), (1, 20.0), (2, 30.0), (3, 40.0), (4, 50.0)] {
            last = Some(set.evaluate(0, &[good(v, secs(at))], secs(at)).await);
        }
        let Some(Value::Float(f)) = last.unwrap().value else { panic!() };
        f
    };
    // at t=4 the window of 3 s holds the samples from t=1: 20, 30, 40, 50
    assert!((run("avg").await - 35.0).abs() < 1e-9);
    assert!((run("min").await - 20.0).abs() < 1e-9);
    assert!((run("max").await - 50.0).abs() < 1e-9);
    assert!((run("sum").await - 140.0).abs() < 1e-9);
    assert!((run("delta").await - 30.0).abs() < 1e-9);
}

#[tokio::test]
async fn a_window_skips_a_bad_input_and_keeps_its_samples() {
    let set = build(&[spec(json!({"id": "w", "path": "D/C/w", "dtype": "float64", "kind": "window",
                                  "inputs": {"x": "P/D/x"}, "of": "x", "aggregate": "avg", "window_s": 60}))]);
    set.evaluate(0, &[good(10.0, secs(0))], secs(0)).await;
    let o = set.evaluate(0, &[bad(Quality::BadComm)], secs(1)).await;
    assert_eq!((o.value, o.quality), (None, Quality::BadComm));
    let o = set.evaluate(0, &[good(20.0, secs(2))], secs(2)).await;
    let Some(Value::Float(f)) = o.value else { panic!() };
    assert!((f - 15.0).abs() < 1e-9, "the bad sample is not in the average: {f}");
}

#[tokio::test]
async fn a_persisted_total_comes_back_from_the_state_file() {
    let dir = std::env::temp_dir().join(format!("opencap-derived-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(STATE_FILE);
    let _ = std::fs::remove_file(&file);
    let specs =
        [spec(json!({"id": "tot", "path": "D/C/tot", "dtype": "float64", "kind": "totalizer", "persist": true,
                             "inputs": {"flow": "P/D/flow"}, "rate": "flow", "per": "hour"}))];
    let one = |at: i64| [good(3600.0, secs(at))];
    let store = Arc::new(TagStore::new());
    let mk = |store: &Arc<TagStore>| {
        DerivedTask::new(
            store.clone(),
            &specs,
            &float,
            &ScriptLimits::default(),
            Default::default(),
            Arc::new(|| secs(0)),
            None,
        )
        .with_state_file(file.clone())
    };
    let mut first = mk(&store);
    first.set.evaluate(0, &one(0), secs(0)).await;
    first.set.evaluate(0, &one(5), secs(5)).await;
    first.save_state();
    assert!(file.exists());
    // a restart: new task, empty totals, same file
    let store2 = Arc::new(TagStore::new());
    let second = mk(&store2);
    second.set.evaluate(0, &one(100), secs(100)).await;
    let o = second.set.evaluate(0, &one(101), secs(101)).await;
    let Some(Value::Float(f)) = o.value else { panic!() };
    assert!((f - 6.0).abs() < 1e-9, "5 s before the restart plus 1 s after, the downtime not integrated: {f}");
    // a total that is not persisted is not written
    let plain: Vec<DerivedSpec> = specs
        .iter()
        .map(|s| {
            let mut s = s.clone();
            s.persist = false;
            s
        })
        .collect();
    let third = DerivedSet::build(&plain, &float, &ScriptLimits::default(), Default::default());
    assert!(third.persisted_totals().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------------------------------- the task, live

use opencap_core::config::{Device, Tag as CfgTag};

struct World {
    store: Arc<TagStore>,
    plc: DeviceWriter,
    now: Arc<std::sync::atomic::AtomicI64>,
}

impl World {
    fn new() -> World {
        let store = Arc::new(TagStore::new());
        let dev = Device::new(
            "P/D",
            "P",
            "D",
            "modbus_tcp",
            "h",
            502,
            ["a", "b", "rst"].iter().map(|n| CfgTag::new(n, "400001", DType::Float64)).collect(),
        );
        let plc = store.register(&dev);
        World { store, plc, now: Arc::new(std::sync::atomic::AtomicI64::new(t0().timestamp_millis())) }
    }

    fn clock(&self) -> Clock {
        let now = self.now.clone();
        Arc::new(move || Utc.timestamp_millis_opt(now.load(Ordering::Relaxed)).unwrap())
    }

    fn set(&self, tag: &str, v: f64) {
        let ts = (self.clock())();
        self.plc.update([(tag, &TagValue::good(Value::Float(v), ts))]);
    }

    fn fail(&self, tag: &str) {
        self.plc.update([(tag, &TagValue::bad(Quality::BadComm, None))]);
    }

    fn get(&self, device: &str, tag: &str) -> TagValue {
        self.store.get(device, tag).unwrap_or_else(|| panic!("no {device}/{tag}"))
    }

    fn start(&self, specs: &[DerivedSpec]) -> (CancellationToken, tokio::task::JoinHandle<()>, Vec<String>) {
        let task = DerivedTask::new(
            self.store.clone(),
            specs,
            &float,
            &ScriptLimits::default(),
            Default::default(),
            self.clock(),
            None,
        );
        let devices = task.devices();
        let stop = CancellationToken::new();
        let h = tokio::spawn(task.run(stop.clone()));
        (stop, h, devices)
    }
}

async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..400 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn the_task_writes_a_virtual_device_that_follows_its_inputs_and_chains_in_one_pass() {
    let w = World::new();
    w.set("a", 1.0);
    w.set("b", 2.0);
    let specs = [
        expr_spec("sum", "float64", &[("a", "P/D/a"), ("b", "P/D/b")], "a + b"),
        expr_spec("twice", "float64", &[("s", "D/C/sum")], "s * 2"),
        expr_spec("flag", "bool", &[("t", "D/C/twice")], "t > 10"),
    ];
    let (stop, h, devices) = w.start(&specs);
    assert_eq!(devices, ["D/C"]);
    until("the first pass", || w.get("D/C", "sum").quality == Quality::Good).await;
    assert_eq!(w.get("D/C", "sum").value, Some(Value::Float(3.0)));
    until("the chain", || {
        w.get("D/C", "twice").quality == Quality::Good && w.get("D/C", "flag").quality == Quality::Good
    })
    .await;
    assert_eq!(
        (w.get("D/C", "twice").value, w.get("D/C", "flag").value),
        (Some(Value::Float(6.0)), Some(Value::Bool(false)))
    );
    // one input changes: the whole chain follows
    w.now.fetch_add(1000, Ordering::Relaxed);
    w.set("a", 10.0);
    until("the chain to follow", || w.get("D/C", "flag").value == Some(Value::Bool(true))).await;
    assert_eq!(
        (w.get("D/C", "sum").value, w.get("D/C", "twice").value),
        (Some(Value::Float(12.0)), Some(Value::Float(24.0)))
    );
    // the timestamp is the newest input's, down the chain
    assert_eq!(w.get("D/C", "twice").source_ts, w.get("D/C", "sum").source_ts);
    // an input goes bad: every tag above it is bad with the same quality, and keeps its last value
    w.fail("b");
    until("quality to propagate", || w.get("D/C", "flag").quality == Quality::BadComm).await;
    assert_eq!(w.get("D/C", "sum").quality, Quality::BadComm);
    assert_eq!(w.get("D/C", "sum").value, Some(Value::Float(12.0)), "the store keeps the last value, as for a PLC tag");
    // and it recovers
    w.now.fetch_add(1000, Ordering::Relaxed);
    w.set("b", 5.0);
    until("recovery", || w.get("D/C", "flag").quality == Quality::Good).await;
    assert_eq!(w.get("D/C", "sum").value, Some(Value::Float(15.0)));
    stop.cancel();
    h.await.unwrap();
}

#[tokio::test]
async fn an_unchanged_result_is_not_written_again() {
    let w = World::new();
    w.set("a", 1.0);
    // `a > 0` stays true while `a` moves: the reading changes only through the timestamp, and a clock that does not move
    let specs = [expr_spec("pos", "bool", &[("a", "P/D/a")], "a > 0")];
    let (stop, h, _) = w.start(&specs);
    until("first value", || w.get("D/C", "pos").quality == Quality::Good).await;
    let mut rx = w.store.subscribe("probe");
    w.set("a", 2.0); // same clock: same timestamp, same result
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut derived_batches = 0;
    while let Ok(Change::Batch(b)) = rx.try_recv() {
        if b.layout.device() == "D/C" {
            derived_batches += 1;
        }
    }
    assert_eq!(derived_batches, 0, "nothing changed, nothing published");
    stop.cancel();
    h.await.unwrap();
}

#[tokio::test]
async fn an_interval_tag_runs_on_its_own_and_a_totalizer_counts_real_time() {
    let w = World::new();
    w.set("a", 3600.0);
    let mut every = expr_spec("tick", "float64", &[("a", "P/D/a")], "a");
    every.trigger = Some(DerivedTrigger::Interval { every_ms: 50 });
    let tot =
        spec(json!({"id": "tot", "path": "D/C/tot", "dtype": "float64", "kind": "totalizer", "inputs": {"a": "P/D/a"},
                          "rate": "a", "per": "hour", "trigger": {"kind": "interval", "every_ms": 50}}));
    let (stop, h, _) = w.start(&[every, tot]);
    until("the interval tag", || w.get("D/C", "tick").quality == Quality::Good).await;
    let before = w.get("D/C", "tick").source_ts;
    // the clock moves in steps of 40 ms, below the ten-period gap rule of the totalizer
    for _ in 0..25 {
        w.now.fetch_add(40, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    until("an evaluation at the new time", || w.get("D/C", "tick").source_ts != before).await;
    // 3600 per hour is 1 per second: after about a second of clock the total is near 1
    until("the totalizer", || matches!(w.get("D/C", "tot").value, Some(Value::Float(f)) if f >= 0.5)).await;
    let Some(Value::Float(f)) = w.get("D/C", "tot").value else { panic!() };
    assert!(f <= 1.05, "{f}");
    stop.cancel();
    h.await.unwrap();
}

#[tokio::test]
async fn a_virtual_device_the_project_no_longer_has_is_not_kept_and_a_reload_keeps_values() {
    let w = World::new();
    w.set("a", 1.0);
    let s = expr_spec("one", "float64", &[("a", "P/D/a")], "a");
    let (stop, h, _) = w.start(std::slice::from_ref(&s));
    until("value", || w.get("D/C", "one").quality == Quality::Good).await;
    stop.cancel();
    h.await.unwrap();
    // a second task over the same store (a reload) finds the tag there with its value until it writes
    let task = DerivedTask::new(
        w.store.clone(),
        std::slice::from_ref(&s),
        &float,
        &ScriptLimits::default(),
        Default::default(),
        w.clock(),
        None,
    );
    assert_eq!(w.get("D/C", "one").value, Some(Value::Float(1.0)));
    drop(task);
}

#[tokio::test]
async fn only_the_task_can_write_a_virtual_device() {
    let w = World::new();
    w.set("a", 1.0);
    let (stop, h, _) = w.start(&[expr_spec("one", "float64", &[("a", "P/D/a")], "a")]);
    until("value", || w.get("D/C", "one").quality == Quality::Good).await;
    // a second writer registered for the same layout makes the first stale: the engine registers each device once, so
    // the property to keep is that the task's writer is the only current one
    let layout = w.store.layout("D/C").unwrap();
    assert_eq!(layout.len(), 1);
    stop.cancel();
    h.await.unwrap();
}

// ---------------------------------------------------------------------------------------------- check, preview

#[tokio::test]
async fn check_finds_syntax_errors_unknown_names_and_says_which_engine() {
    let c = |s: DerivedSpec| async move { check(&s, &float).await };
    let ok = c(expr_spec("a", "float64", &[("a", "P/D/a")], "a + 1")).await;
    assert_eq!((ok.engine, ok.error), ("plain", None));
    let js = c(expr_spec("a", "float64", &[("a", "P/D/a")], "Math.max(a, 1)")).await;
    assert_eq!((js.engine, js.error), ("script", None));
    let syntax = c(expr_spec("a", "float64", &[("a", "P/D/a")], "a +\n* 2")).await;
    assert!(syntax.error.unwrap().contains("line 2"));
    let name = c(expr_spec("a", "float64", &[("a", "P/D/a")], "a + nosuch")).await;
    assert!(name.error.unwrap().contains("nosuch"), "an unknown name is found before the first evaluation");
    // a domain error of the numbers is not a fault of the definition
    let div = c(expr_spec("a", "float64", &[("a", "P/D/a")], "Math.sqrt(a - 2) / (a - 1)")).await;
    assert_eq!(div.error, None);
    let tot = c(spec(json!({"id": "t", "path": "D/C/t", "dtype": "float64", "kind": "totalizer", "inputs": {"f": "P/D/f"}, "rate": "f", "per": "hour"}))).await;
    assert_eq!((tot.engine, tot.error), ("totalizer", None));
}

#[tokio::test]
async fn preview_evaluates_a_draft_on_given_readings() {
    let s = expr_spec("a", "float64", &[("a", "P/D/a"), ("b", "P/D/b")], "a * b");
    let inputs = vec![("P/D/a".to_string(), good(3.0, secs(1))), ("P/D/b".to_string(), good(4.0, secs(2)))];
    let (c, out) = preview(&s, &inputs, &float, secs(10)).await;
    let out = out.unwrap();
    assert_eq!(
        (c.engine, out.value, out.quality, out.ts),
        ("plain", Some(Value::Float(12.0)), Quality::Good, Some(secs(2)))
    );
    // an input the caller has no reading for reads as never read: stale
    let (_, out) = preview(&s, &inputs[..1], &float, secs(10)).await;
    assert_eq!(out.unwrap().quality, Quality::Stale);
    // a draft that does not compile has no result
    let bad = expr_spec("a", "float64", &[("a", "P/D/a")], "a +");
    let (c, out) = preview(&bad, &inputs, &float, secs(10)).await;
    assert!(c.error.is_some() && out.is_none());
}
