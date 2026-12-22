//! Level 2 of the shape (RFC 0006 §5.4): a `jq` program over the frame, run by `jaq`.
//!
//! The frame is JSON, the program's outputs are the messages: a string is sent as it is (`text/plain`), any other
//! value as compact JSON (`application/json`), `null` is "nothing to send". The target (topic, path, file) is the
//! sink's template, rendered from the frame as at level 1.
//!
//! `jaq` has no step budget and cannot be interrupted, so a program does not run on the caller's thread: each program
//! has its own worker thread and the caller waits for the answer (`wall_ms` plus a little for the thread to be
//! scheduled). A program that misses it [`SUSPEND_AFTER`] frames in a row is **suspended** (every later frame of the
//! stream is an error until the next reload) so it cannot freeze the other streams. A program that loops for ever keeps
//! its worker thread busy until the node restarts, so the node allows only [`MAX_STUCK`] such threads at a time: after
//! that no new jq program is built (previews and reloads say why) instead of leaking a busy thread for each attempt. The standard library has no I/O: `env`, `debug`, `stderr`,
//! `input` and `halt` are removed.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jaq_core::load::{Arena, File, Loader};
use jaq_core::{data, unwrap_valr, Compiler, Ctx, Vars};
use jaq_json::{read, Val};
use serde_json::Value as Json;

use crate::shape::{Message, ShapeError, ShapeLimits, Shaped, Target, TargetKind};

/// Native filters a stream's program may not call: `env` reads the process environment, where the secrets are.
const BANNED_NATIVES: &[&str] = &["env"];
/// Definitions of the standard library that write to the log or stop the process.
const BANNED_DEFS: &[&str] = &["debug", "stderr", "halt", "halt_error"];

/// Frames in a row that may miss their time before the program is suspended: one stall of a loaded node is not a verdict.
const SUSPEND_AFTER: u32 = 3;
/// What a caller waits beyond `wall_ms` for the worker thread to be scheduled and to answer.
const SCHEDULING_SLACK: Duration = Duration::from_millis(250);
/// Worker threads that were given up on and may still be running: more than this and no jq program is built.
pub const MAX_STUCK: usize = 4;

static STUCK: AtomicUsize = AtomicUsize::new(0);

/// Whether a worker was given up on, counted in [`STUCK`] until the thread ends.
#[derive(Default)]
struct Abandon {
    state: Mutex<(bool, bool)>, // (abandoned, exited)
}

impl Abandon {
    fn give_up(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.0 && !st.1 {
            st.0 = true;
            STUCK.fetch_add(1, Ordering::SeqCst);
        }
    }
    fn exited(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.1 = true;
        if st.0 {
            STUCK.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Runs [`Abandon::exited`] however the worker ends.
struct ExitGuard(Arc<Abandon>);
impl Drop for ExitGuard {
    fn drop(&mut self) {
        self.0.exited();
    }
}

struct Req {
    frame: String,
    reply: SyncSender<Result<Vec<String>, String>>,
}

pub struct JqShaper {
    tx: Mutex<Option<Sender<Req>>>,
    target: Option<Target>,
    limits: ShapeLimits,
    suspended: AtomicBool,
    late: AtomicU32,
    abandon: Arc<Abandon>,
}

impl std::fmt::Debug for JqShaper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JqShaper").field("suspended", &self.suspended.load(Ordering::Relaxed)).finish()
    }
}

/// `line N, column M` of the place `at` (a piece of `code`) in the program.
fn place(code: &str, at: &str) -> String {
    let start = at.as_ptr() as usize;
    let base = code.as_ptr() as usize;
    let off = if start >= base && start <= base + code.len() { start - base } else { 0 };
    let before = &code[..off.min(code.len())];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    format!("line {line}, column {col}")
}

fn compile_error(code: &str, e: &jaq_core::load::Error<&str>) -> String {
    use jaq_core::load::Error as E;
    match e {
        E::Lex(v) => v
            .iter()
            .map(|(exp, at)| format!("jq: {}: expected {}", place(code, at), exp.as_str()))
            .collect::<Vec<_>>()
            .join("; "),
        E::Parse(v) => v
            .iter()
            .map(|(exp, at)| format!("jq: {}: expected {}", place(code, at), exp.as_str()))
            .collect::<Vec<_>>()
            .join("; "),
        E::Io(v) => v.iter().map(|(_, m)| format!("jq: {m}")).collect::<Vec<_>>().join("; "),
    }
}

/// Compile `code` and answer requests until the sender is dropped. The first answer on `init` says whether the
/// program compiled.
fn worker(
    code: String,
    rx: Receiver<Req>,
    init: SyncSender<Result<(), String>>,
    limits: ShapeLimits,
    abandon: Arc<Abandon>,
) {
    let _exit = ExitGuard(abandon);
    let defs =
        jaq_core::defs().chain(jaq_std::defs()).chain(jaq_json::defs()).filter(|d| !BANNED_DEFS.contains(&d.name));
    let funs = jaq_core::funs()
        .chain(jaq_std::funs())
        .chain(jaq_json::funs())
        .filter(|(name, _, _)| !BANNED_NATIVES.contains(name));
    let loader = Loader::new(defs);
    let arena = Arena::default();
    let modules = match loader.load(&arena, File { code: code.as_str(), path: () }) {
        Ok(m) => m,
        Err(errs) => {
            let msg = errs.iter().map(|(_, e)| compile_error(&code, e)).collect::<Vec<_>>().join("; ");
            let _ = init.send(Err(msg));
            return;
        }
    };
    let filter = match Compiler::default().with_funs(funs).compile(modules) {
        Ok(f) => f,
        Err(errs) => {
            let mut msgs = Vec::new();
            for (_, list) in &errs {
                for (name, why) in list {
                    msgs.push(format!("jq: {}: undefined {} {name:?}", place(&code, name), why.as_str()));
                }
            }
            let _ = init.send(Err(msgs.join("; ")));
            return;
        }
    };
    let _ = init.send(Ok(()));
    for req in rx {
        let reply = (|| {
            let input =
                read::parse_single(req.frame.as_bytes()).map_err(|e| format!("jq: the frame is not JSON: {e}"))?;
            let ctx = Ctx::<data::JustLut<Val>>::new(&filter.lut, Vars::new([]));
            let started = Instant::now();
            let mut bytes = 0usize;
            let mut out = Vec::new();
            for v in filter.id.run((ctx, input)).map(unwrap_valr) {
                let v = v.map_err(|e| format!("jq: {e}"))?;
                let text = v.to_string();
                bytes += text.len();
                if out.len() >= limits.max_messages {
                    return Err(format!("jq: more than {} messages from one frame", limits.max_messages));
                }
                if bytes > limits.output_max_bytes {
                    return Err(format!("jq: the output is larger than the limit ({} bytes)", limits.output_max_bytes));
                }
                if started.elapsed() > Duration::from_millis(limits.wall_ms) {
                    return Err(format!("jq: the program ran longer than {} ms", limits.wall_ms));
                }
                out.push(text);
            }
            Ok(out)
        })();
        let _ = req.reply.send(reply);
    }
}

impl Drop for JqShaper {
    /// A shaper dropped while its last frame had not been answered (a preview, a reload) leaves a worker that may still
    /// be running: it is counted until the thread ends.
    fn drop(&mut self) {
        if self.late.load(Ordering::Relaxed) > 0 {
            self.abandon.give_up();
        }
    }
}

impl JqShaper {
    /// Whether the worker was given up on (and counted as busy) because its program stopped answering.
    #[cfg(test)]
    fn given_up(&self) -> bool {
        self.abandon.state.lock().unwrap_or_else(|e| e.into_inner()).0
    }

    /// Compile the program. A compile error carries the line and column.
    pub fn new(
        program: &str,
        kind: TargetKind,
        target: Option<&str>,
        limits: ShapeLimits,
    ) -> Result<JqShaper, ShapeError> {
        let target = target.map(|t| Target::new(kind, t)).transpose()?;
        let stuck = STUCK.load(Ordering::SeqCst);
        if stuck >= MAX_STUCK {
            return Err(ShapeError::Compile(format!(
                "jq: {stuck} earlier programs did not finish and still occupy a thread each; restart the node before \
                 running another jq program"
            )));
        }
        let abandon = Arc::new(Abandon::default());
        let (tx, rx) = channel();
        let (init_tx, init_rx) = sync_channel(1);
        let code = program.to_string();
        std::thread::Builder::new()
            .name("opentag-jq".into())
            .spawn({
                let abandon = abandon.clone();
                move || worker(code, rx, init_tx, limits, abandon)
            })
            .map_err(|e| ShapeError::Compile(format!("jq: cannot start the worker: {e}")))?;
        match init_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => {}
            Ok(Err(msg)) => return Err(ShapeError::Compile(msg)),
            Err(_) => return Err(ShapeError::Compile("jq: the program did not compile in 10 s".into())),
        }
        Ok(JqShaper {
            tx: Mutex::new(Some(tx)),
            target,
            limits,
            suspended: AtomicBool::new(false),
            late: AtomicU32::new(0),
            abandon,
        })
    }

    pub fn shape(&self, frame: &Json) -> Result<Shaped, ShapeError> {
        if self.suspended.load(Ordering::Relaxed) {
            return Err(ShapeError::Render(
                "jq: the program is suspended (it did not answer in time); reload to start it again".into(),
            ));
        }
        let (reply_tx, reply_rx) = sync_channel(1);
        {
            let guard = self.tx.lock().unwrap_or_else(|e| e.into_inner());
            let Some(tx) = guard.as_ref() else {
                return Err(ShapeError::Render("jq: the program's worker is gone".into()));
            };
            tx.send(Req { frame: frame.to_string(), reply: reply_tx })
                .map_err(|_| ShapeError::Render("jq: the program's worker is gone".into()))?;
        }
        let wait = Duration::from_millis(self.limits.wall_ms) + SCHEDULING_SLACK;
        let outputs = match reply_rx.recv_timeout(wait) {
            Ok(r) => {
                self.late.store(0, Ordering::Relaxed);
                r.map_err(ShapeError::Render)?
            }
            Err(RecvTimeoutError::Timeout) => {
                let late = self.late.fetch_add(1, Ordering::Relaxed) + 1;
                if late < SUSPEND_AFTER {
                    return Err(ShapeError::Render(format!(
                        "jq: the program did not answer in {} ms (missed {late} of {SUSPEND_AFTER} frames before it is suspended)",
                        self.limits.wall_ms
                    )));
                }
                self.suspended.store(true, Ordering::Relaxed);
                // the worker may never come back: its queue is dropped and it ends if it ever returns
                *self.tx.lock().unwrap_or_else(|e| e.into_inner()) = None;
                self.abandon.give_up();
                return Err(ShapeError::Render(format!(
                    "jq: the program did not answer in {} ms, {SUSPEND_AFTER} frames in a row, and is suspended; reload to start it again",
                    self.limits.wall_ms
                )));
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(ShapeError::Render("jq: the program's worker stopped".into()))
            }
        };
        let mut warnings = Vec::new();
        let target = match &self.target {
            None => None,
            Some(t) => {
                let (text, w) = t.render(frame)?;
                warnings.extend(w);
                Some(text)
            }
        };
        let mut messages = Vec::new();
        for text in outputs {
            let (payload, content_type) = match serde_json::from_str::<Json>(&text) {
                Ok(Json::Null) => continue,
                Ok(Json::String(s)) => (s.into_bytes(), "text/plain"),
                _ => (text.into_bytes(), "application/json"),
            };
            messages.push(Message {
                payload,
                topic: target.clone(),
                content_type: Some(content_type.to_string()),
                ..Default::default()
            });
        }
        warnings.sort();
        warnings.dedup();
        Ok(Shaped { messages, warnings, ..Default::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn frame() -> Json {
        json!({"trigger": "on_change", "at": "2026-12-01T10:00:00.250Z", "resync": false, "stream": "s1",
               "samples": [
                 {"channel": "Plant A", "device": "PLC1", "tag": "FLOW_1", "path": "Plant A/PLC1/FLOW_1", "dtype": "float32",
                  "value": 12.5, "quality": "good", "ts": "2026-12-01T10:00:00.200Z"},
                 {"channel": "Plant A", "device": "PLC1", "tag": "LEVEL", "path": "Plant A/PLC1/LEVEL", "dtype": "float32",
                  "value": 3, "quality": "bad", "ts": "2026-12-01T10:00:00.200Z"}],
               "changed": ["Plant A/PLC1/FLOW_1"]})
    }

    fn shaper_with(program: &str, limits: ShapeLimits) -> JqShaper {
        JqShaper::new(program, TargetKind::Topic, Some("plant/{{device | slug}}/data"), limits).unwrap()
    }

    fn shaper(program: &str) -> JqShaper {
        JqShaper::new(program, TargetKind::Topic, Some("plant/{{device | slug}}/data"), ShapeLimits::default()).unwrap()
    }

    fn payloads(s: &Shaped) -> Vec<String> {
        s.messages.iter().map(|m| String::from_utf8(m.payload.clone()).unwrap()).collect()
    }

    #[test]
    fn the_rfc_example_makes_one_json_message_with_the_streams_topic() {
        let s = shaper("{site: .samples[0].channel, ts: .at, data: (.samples | map({(.tag): .value}) | add)}");
        let out = s.shape(&frame()).unwrap();
        assert_eq!(out.messages.len(), 1);
        let m = &out.messages[0];
        assert_eq!(m.topic.as_deref(), Some("plant/plc1/data"));
        assert_eq!(m.content_type.as_deref(), Some("application/json"));
        assert_eq!(
            serde_json::from_slice::<Json>(&m.payload).unwrap(),
            json!({"site": "Plant A", "ts": "2026-12-01T10:00:00.250Z", "data": {"FLOW_1": 12.5, "LEVEL": 3}})
        );
    }

    #[test]
    fn each_output_is_a_message_a_string_is_raw_and_null_is_nothing() {
        let out = shaper(r#".samples[] | select(.quality == "good") | "\(.tag)=\(.value)""#).shape(&frame()).unwrap();
        assert_eq!(payloads(&out), ["FLOW_1=12.5"]);
        assert_eq!(out.messages[0].content_type.as_deref(), Some("text/plain"));
        let out = shaper(".samples[] | .tag").shape(&frame()).unwrap();
        assert_eq!(payloads(&out), ["LEVEL", "FLOW_1"].iter().rev().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(shaper("null").shape(&frame()).unwrap().messages.is_empty());
        assert!(shaper("empty").shape(&frame()).unwrap().messages.is_empty());
        assert!(shaper(".samples | map(select(.quality == \"nope\")) | if length == 0 then null else . end")
            .shape(&frame())
            .unwrap()
            .messages
            .is_empty());
    }

    #[test]
    fn the_standard_library_is_there_but_not_the_environment() {
        let s = shaper(
            r#"[.samples[] | .value] | {n: length, max: max, mean: (add / length), at: ("2026-12-01T10:00:00Z" | fromdateiso8601)}"#,
        );
        let out = s.shape(&frame()).unwrap();
        assert_eq!(payloads(&out), [r#"{"n":2,"max":12.5,"mean":7.75,"at":1796119200}"#]);
        for banned in ["env", "$ENV", "input", "debug", "stderr", "halt"] {
            let e = JqShaper::new(banned, TargetKind::Topic, None, ShapeLimits::default());
            match e {
                Err(ShapeError::Compile(m)) => assert!(m.contains("undefined"), "{banned}: {m}"),
                Ok(s) => {
                    // a filter that exists but cannot run is also acceptable: it must not do its work
                    let r = s.shape(&frame());
                    assert!(r.is_err(), "{banned} must not run: {r:?}");
                }
                Err(e) => panic!("{banned}: {e}"),
            }
        }
        let out = shaper("now | type").shape(&frame()).unwrap();
        assert_eq!(payloads(&out), ["number"]);
    }

    #[test]
    fn a_compile_error_says_line_and_column() {
        let e = JqShaper::new("{a: 1}\n| .samples[", TargetKind::Topic, None, ShapeLimits::default()).unwrap_err();
        assert!(matches!(&e, ShapeError::Compile(m) if m.starts_with("jq: line 2")), "{e}");
        let e = JqShaper::new(".a | nosuchfilter", TargetKind::Topic, None, ShapeLimits::default()).unwrap_err();
        assert!(matches!(&e, ShapeError::Compile(m) if m.contains("line 1") && m.contains("nosuchfilter")), "{e}");
    }

    #[test]
    fn a_runtime_error_is_an_error_of_that_frame_not_of_the_stream() {
        let s = shaper(".samples[0].tag | tonumber");
        let e = s.shape(&frame()).unwrap_err();
        assert!(matches!(&e, ShapeError::Render(m) if m.starts_with("jq:")), "{e}");
        // the next frame is shaped as usual
        let ok = shaper(".samples[0].value");
        assert_eq!(payloads(&ok.shape(&frame()).unwrap()), ["12.5"]);
        assert!(ok.shape(&frame()).is_ok());
    }

    #[test]
    fn a_bad_target_is_refused_as_at_level_one() {
        let s = JqShaper::new("1", TargetKind::Topic, Some("plant/{{tag}}"), ShapeLimits::default()).unwrap();
        let mut f = frame();
        f["samples"][0]["tag"] = json!("a/+");
        f["samples"][0]["device"] = json!("d");
        let e = s.shape(&f).unwrap_err();
        assert!(matches!(&e, ShapeError::Render(m) if m.contains("sink.topic")), "{e}");
    }

    #[test]
    fn output_limits_drop_the_frame() {
        let small = ShapeLimits { output_max_bytes: 20, ..Default::default() };
        let s = JqShaper::new(".samples", TargetKind::Topic, None, small).unwrap();
        assert!(matches!(s.shape(&frame()), Err(ShapeError::Render(m)) if m.contains("larger than the limit")));
        let few = ShapeLimits { max_messages: 3, ..Default::default() };
        let s = JqShaper::new("range(10)", TargetKind::Topic, None, few).unwrap();
        assert!(matches!(s.shape(&frame()), Err(ShapeError::Render(m)) if m.contains("more than 3 messages")));
    }

    #[test]
    fn a_program_that_never_answers_is_suspended_after_three_frames_and_the_caller_is_not_blocked() {
        let limits = ShapeLimits { wall_ms: 100, ..Default::default() };
        // `last(repeat(1))` never ends; the worker thread stays busy, the caller does not
        let s = JqShaper::new("last(repeat(1))", TargetKind::Topic, None, limits).unwrap();
        let t = Instant::now();
        for n in 1..SUSPEND_AFTER {
            let e = s.shape(&frame()).unwrap_err();
            assert!(matches!(&e, ShapeError::Render(m) if m.contains(&format!("missed {n} of"))), "{e}");
        }
        assert!(!s.given_up(), "not given up on yet");
        let e = s.shape(&frame()).unwrap_err();
        assert!(t.elapsed() < Duration::from_secs(5), "the caller waited {:?}", t.elapsed());
        assert!(matches!(&e, ShapeError::Render(m) if m.contains("suspended")), "{e}");
        assert!(s.given_up() && STUCK.load(Ordering::SeqCst) > 0, "the busy worker is counted");
        let e = s.shape(&frame()).unwrap_err();
        assert!(matches!(&e, ShapeError::Render(m) if m.contains("suspended")), "{e}");
    }

    #[test]
    fn one_missed_frame_does_not_suspend_a_program_that_answers_again() {
        // calibrate: how many steps take about 700 ms here (longer than the 50 ms limit plus the slack)
        let probe = shaper_with("last(range(0; 300000))", ShapeLimits { wall_ms: 60_000, ..Default::default() });
        let t = Instant::now();
        probe.shape(&frame()).unwrap();
        let per_step = t.elapsed().as_secs_f64() / 300_000.0;
        let n = (0.7 / per_step.max(1e-9)) as u64;
        let program = format!("if .samples[0].value > 100 then last(range(0; {n})) else . end");
        let s = shaper_with(&program, ShapeLimits { wall_ms: 50, ..Default::default() });
        let mut slow = frame();
        slow["samples"][0]["value"] = json!(500);
        assert!(s.shape(&slow).is_err(), "the slow frame is an error");
        // the worker finishes the slow frame, then answers the next one: one miss is not a verdict
        std::thread::sleep(Duration::from_millis(1500));
        assert!(s.shape(&frame()).is_ok(), "it answers again");
        assert!(!s.suspended.load(Ordering::Relaxed) && !s.given_up());
    }

    #[test]
    fn a_dropped_shaper_with_an_unanswered_frame_counts_its_worker_until_it_ends() {
        let limits = ShapeLimits { wall_ms: 50, ..Default::default() };
        let s = JqShaper::new("last(repeat(1))", TargetKind::Topic, None, limits).unwrap();
        let _ = s.shape(&frame());
        let a = s.abandon.clone();
        drop(s);
        assert!(a.state.lock().unwrap().0, "the dropped shaper's busy worker is counted");
    }

    #[test]
    fn too_many_busy_workers_stop_new_programs() {
        let a = Abandon::default();
        a.give_up();
        a.give_up(); // counted once
        let n = STUCK.load(Ordering::SeqCst);
        a.exited();
        assert_eq!(STUCK.load(Ordering::SeqCst), n - 1, "counted once, released once");
        a.give_up(); // after the exit: not counted
        assert_eq!(STUCK.load(Ordering::SeqCst), n - 1);
    }
}
