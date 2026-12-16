//! Derived tags (docs/spec/derived-tags.md, RFC 0006 §9.4): the `derived` list of a project v2.
//!
//! This module is **schema and validation only**. The evaluation (the plain-expression path and the QuickJS path) is
//! `opencap-streams::derived`, because it needs the script engine; what it cannot know here (whether an expression
//! parses) it reports when the engine is built, never at load. What a load can decide without evaluating anything is
//! decided here: names, the shape of each kind, that the inputs exist, that no virtual device is a real one, and that
//! the graph is a DAG no deeper than [`MAX_DEPTH`].
//!
//! A derived tag lives on a **virtual device** `Channel/Device` of the tag store; [`virtual_channels`] gives the
//! consumers (MQTT, OPC UA, the REST values routes) the same `Channel` / `Device` / `Tag` model as for a PLC, so none of
//! them has a second code path. The device has the driver name [`DRIVER`], which no driver registers: it is never polled.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::models::{name_rule_problems, underscore_names, Channel, DType, Device, Tag};

/// The `driver` of a virtual device (never registered, never polled).
pub const DRIVER: &str = "derived";
/// The longest chain of derived tags above a PLC tag.
pub const MAX_DEPTH: usize = 8;
pub const MAX_DERIVED: usize = 10_000;
pub const MAX_INPUTS: usize = 64;
pub const MAX_EXPRESSION_BYTES: usize = 4 * 1024;
pub const MAX_SCRIPT_BYTES: usize = 64 * 1024;
const MIN_INTERVAL_MS: i64 = 50;
const MAX_INTERVAL_MS: i64 = 86_400_000;
/// The default period of an `interval` trigger, and of a totalizer without a trigger.
pub const DEFAULT_INTERVAL_MS: i64 = 1000;

/// Words an input cannot be named, because the expression language uses them.
const RESERVED: &[&str] = &[
    "true",
    "false",
    "null",
    "undefined",
    "NaN",
    "Infinity",
    "ctx",
    "var",
    "let",
    "const",
    "function",
    "return",
    "if",
    "else",
    "for",
    "while",
    "do",
    "new",
    "this",
    "typeof",
    "in",
    "of",
    "delete",
    "void",
    "class",
    "async",
    "await",
    "yield",
    "switch",
    "case",
    "break",
    "continue",
    "throw",
    "try",
    "catch",
    "finally",
    "import",
    "export",
    "default",
    "with",
    "super",
    "enum",
    "eval",
    "arguments",
];

fn d_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DerivedKind {
    #[default]
    Expression,
    Script,
    Totalizer,
    /// An aggregate (average, min, max, sum, delta) of one input over a sliding time window.
    Window,
}

/// What a `window` tag computes over its samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aggregate {
    Avg,
    Min,
    Max,
    Sum,
    /// The newest sample minus the oldest one in the window.
    Delta,
}

/// The longest window (a day) and the shortest (a second).
pub const MIN_WINDOW_S: i64 = 1;
pub const MAX_WINDOW_S: i64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityMode {
    /// The worst input quality; the expression is not evaluated when an input is not good.
    #[default]
    Propagate,
    /// Evaluated whatever the inputs' quality; the expression asks `good(a)` / `quality(a)`.
    Expression,
}

/// The time unit of a totalizer's rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Per {
    Second,
    Minute,
    Hour,
    Day,
}

impl Per {
    pub fn seconds(self) -> f64 {
        match self {
            Per::Second => 1.0,
            Per::Minute => 60.0,
            Per::Hour => 3600.0,
            Per::Day => 86_400.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DerivedTrigger {
    OnChange,
    Interval { every_ms: i64 },
}

/// One derived tag (the project's `derived` list).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivedSpec {
    pub id: String,
    /// `Channel/Device/Tag` (the tag part may hold `.` groups).
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default = "d_true")]
    pub enabled: bool,
    pub dtype: DType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default)]
    pub kind: DerivedKind,
    /// `name -> tag path` (a project tag or another derived tag).
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// Totalizer: the input that is the rate, the unit of that rate and the optional reset input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per: Option<Per>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<String>,
    /// Totalizer: keep the total across a restart of the engine (a state file next to the outbox).
    #[serde(default, skip_serializing_if = "is_false")]
    pub persist: bool,
    /// Window: the input that is aggregated, what is computed and the length of the window in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregate: Option<Aggregate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_s: Option<i64>,
    #[serde(default, skip_serializing_if = "is_propagate")]
    pub quality: QualityMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<DerivedTrigger>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_propagate(q: &QualityMode) -> bool {
    *q == QualityMode::Propagate
}

impl DerivedSpec {
    /// `Channel/Device` and the tag name; `None` when the path does not have the three parts.
    pub fn split_path(&self) -> Option<(&str, &str, &str)> {
        split_tag_path(&self.path)
    }

    /// The virtual device id `Channel/Device`.
    pub fn device_id(&self) -> Option<String> {
        self.split_path().map(|(c, d, _)| format!("{c}/{d}"))
    }

    /// The trigger in force: the given one, else `interval` for a totalizer and `on_change` for the rest.
    pub fn effective_trigger(&self) -> DerivedTrigger {
        self.trigger.unwrap_or(match self.kind {
            DerivedKind::Totalizer | DerivedKind::Window => DerivedTrigger::Interval { every_ms: DEFAULT_INTERVAL_MS },
            _ => DerivedTrigger::OnChange,
        })
    }

    /// Every rule that needs only this tag. `at` is the prefix of an error (`derived[2] (flow-total)`).
    pub fn validate(&self, at: &str) -> Result<(), String> {
        let err = |field: &str, msg: &str| Err(format!("{at}.{field}: {msg}"));
        if !valid_id(&self.id) {
            return Err(format!("{at}.id: {:?} must be a slug of 1 to 40 characters [a-z0-9-]", self.id));
        }
        if self.split_path().is_none() {
            return err("path", "must be Channel/Device/Tag (three non-empty parts separated by '/')");
        }
        if let Some(d) = &self.description {
            if d.chars().count() > 512 || d.chars().any(|c| c.is_control()) {
                return err("description", "at most 512 printable characters");
            }
        }
        if let Some(u) = &self.unit {
            if u.chars().count() > 32 || u.chars().any(|c| c.is_control()) {
                return err("unit", "at most 32 printable characters");
            }
        }
        if self.inputs.len() > MAX_INPUTS {
            return err("inputs", &format!("at most {MAX_INPUTS} inputs"));
        }
        for (name, path) in &self.inputs {
            if !valid_identifier(name) || RESERVED.contains(&name.as_str()) {
                return err(
                    &format!("inputs.{name}"),
                    "an input name is an identifier [A-Za-z_][A-Za-z0-9_]{0,31} that is not a word of the language",
                );
            }
            if split_tag_path(path).is_none() {
                return err(&format!("inputs.{name}"), &format!("{path:?} is not a tag path Channel/Device/Tag"));
            }
        }
        if let Some(DerivedTrigger::Interval { every_ms }) = self.trigger {
            if !(MIN_INTERVAL_MS..=MAX_INTERVAL_MS).contains(&every_ms) {
                return err(
                    "trigger.every_ms",
                    &format!("{every_ms} is outside {MIN_INTERVAL_MS} to {MAX_INTERVAL_MS} ms"),
                );
            }
        }
        if matches!(self.dtype, DType::Bcd16 | DType::Bcd32 | DType::Date) {
            // D-470: these say how a device stores a value; a calculation gives a number, a bool or text
            return err(
                "dtype",
                &format!(
                    "a derived tag cannot be {}: use an integer or float dtype (or string for a date and time)",
                    self.dtype.as_str()
                ),
            );
        }
        match self.kind {
            DerivedKind::Expression => {
                let Some(e) = &self.expression else { return err("expression", "an expression tag needs one") };
                if e.trim().is_empty() || e.len() > MAX_EXPRESSION_BYTES {
                    return err("expression", &format!("1 to {MAX_EXPRESSION_BYTES} bytes"));
                }
                self.no_other(at, &["script", "rate", "per", "reset", "persist", "of", "aggregate", "window_s"])?;
            }
            DerivedKind::Script => {
                let Some(s) = &self.script else { return err("script", "a script tag needs one") };
                if s.trim().is_empty() || s.len() > MAX_SCRIPT_BYTES {
                    return err("script", &format!("1 to {MAX_SCRIPT_BYTES} bytes"));
                }
                self.no_other(at, &["expression", "rate", "per", "reset", "persist", "of", "aggregate", "window_s"])?;
            }
            DerivedKind::Totalizer => {
                let Some(rate) = &self.rate else { return err("rate", "a totalizer names the input that is its rate") };
                if !self.inputs.contains_key(rate) {
                    return err("rate", &format!("{rate:?} is not one of the inputs"));
                }
                if self.per.is_none() {
                    return err("per", "a totalizer needs the time unit of its rate (second, minute, hour, day)");
                }
                if let Some(reset) = &self.reset {
                    if !self.inputs.contains_key(reset) {
                        return err("reset", &format!("{reset:?} is not one of the inputs"));
                    }
                    if reset == rate {
                        return err("reset", "the reset input cannot be the rate input");
                    }
                }
                if !matches!(
                    self.dtype,
                    DType::Float32 | DType::Float64 | DType::Int32 | DType::Uint32 | DType::Int64 | DType::Uint64
                ) {
                    return err("dtype", "a totalizer is a float or a 32 or 64 bit integer");
                }
                self.no_other(at, &["expression", "script", "of", "aggregate", "window_s"])?;
            }
            DerivedKind::Window => {
                let Some(of) = &self.of else { return err("of", "a window tag names the input it aggregates") };
                if !self.inputs.contains_key(of) {
                    return err("of", &format!("{of:?} is not one of the inputs"));
                }
                if self.aggregate.is_none() {
                    return err("aggregate", "a window tag needs what to compute (avg, min, max, sum, delta)");
                }
                let Some(w) = self.window_s else { return err("window_s", "a window tag needs its length in seconds") };
                if !(MIN_WINDOW_S..=MAX_WINDOW_S).contains(&w) {
                    return err("window_s", &format!("{w} is outside {MIN_WINDOW_S} to {MAX_WINDOW_S} seconds"));
                }
                if self.inputs.len() != 1 {
                    return err("inputs", "a window tag has exactly one input");
                }
                if matches!(self.dtype, DType::Bool | DType::String) {
                    return err("dtype", "a window tag is a number");
                }
                self.no_other(at, &["expression", "script", "rate", "per", "reset", "persist"])?;
            }
        }
        if self.kind != DerivedKind::Totalizer && self.inputs.is_empty() {
            return err("inputs", "a derived tag needs at least one input");
        }
        Ok(())
    }

    fn no_other(&self, at: &str, fields: &[&str]) -> Result<(), String> {
        for f in fields {
            let set = match *f {
                "expression" => self.expression.is_some(),
                "script" => self.script.is_some(),
                "rate" => self.rate.is_some(),
                "per" => self.per.is_some(),
                "reset" => self.reset.is_some(),
                "persist" => self.persist,
                "of" => self.of.is_some(),
                "aggregate" => self.aggregate.is_some(),
                "window_s" => self.window_s.is_some(),
                _ => false,
            };
            if set {
                return Err(format!("{at}.{f}: not used by a {:?} tag", self.kind).replace('"', ""));
            }
        }
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_identifier(s: &str) -> bool {
    let mut b = s.bytes();
    matches!(b.next(), Some(c) if c.is_ascii_alphabetic() || c == b'_')
        && s.len() <= 32
        && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// `Channel/Device/Tag` -> its three parts (the tag part may contain `/` only if the project's tag does).
pub fn split_tag_path(path: &str) -> Option<(&str, &str, &str)> {
    let mut it = path.splitn(3, '/');
    let (c, d, t) = (it.next()?, it.next()?, it.next()?);
    (!c.is_empty() && !d.is_empty() && !t.is_empty()).then_some((c, d, t))
}

/// The rules of the list alone (run with the project): each tag, unique ids and paths, the count, the graph.
pub fn validate_derived(list: &[DerivedSpec]) -> Result<(), String> {
    if list.len() > MAX_DERIVED {
        return Err(format!("derived: at most {MAX_DERIVED} derived tags per node (got {})", list.len()));
    }
    let mut ids = HashSet::new();
    let mut paths = HashSet::new();
    for (i, s) in list.iter().enumerate() {
        let at = format!("derived[{i}] ({})", s.id);
        s.validate(&at)?;
        if !ids.insert(s.id.as_str()) {
            return Err(format!("{at}.id: {:?} is used by another derived tag", s.id));
        }
        if !paths.insert(s.path.as_str()) {
            return Err(format!("{at}.path: {:?} is the path of another derived tag", s.path));
        }
    }
    order(list).map(|_| ())
}

/// The tags in an order where every input comes before its users, and each tag's depth (0 = fed by PLC tags only).
/// A cycle or a depth above [`MAX_DEPTH`] is an error whose text names the tags.
pub fn order(list: &[DerivedSpec]) -> Result<Vec<(usize, usize)>, String> {
    let by_path: HashMap<&str, usize> = list.iter().enumerate().map(|(i, s)| (s.path.as_str(), i)).collect();
    let deps: Vec<Vec<usize>> = list
        .iter()
        .map(|s| {
            let mut v: Vec<usize> = s.inputs.values().filter_map(|p| by_path.get(p.as_str()).copied()).collect();
            v.sort_unstable();
            v.dedup();
            v
        })
        .collect();
    // 0 = new, 1 = on the stack, 2 = done
    let mut state = vec![0u8; list.len()];
    let mut depth = vec![0usize; list.len()];
    let mut out = Vec::with_capacity(list.len());
    for start in 0..list.len() {
        if state[start] != 0 {
            continue;
        }
        // iterative depth-first search: (node, next dependency to visit)
        let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
        state[start] = 1;
        while let Some(&mut (n, ref mut next)) = stack.last_mut() {
            if let Some(&d) = deps[n].get(*next) {
                *next += 1;
                match state[d] {
                    0 => {
                        state[d] = 1;
                        stack.push((d, 0));
                    }
                    1 => {
                        let from = stack.iter().position(|(x, _)| *x == d).unwrap_or(0);
                        let mut names: Vec<&str> = stack[from..].iter().map(|(x, _)| list[*x].id.as_str()).collect();
                        names.push(list[d].id.as_str());
                        return Err(format!("derived tags form a cycle: {}", names.join(" -> ")));
                    }
                    _ => {}
                }
            } else {
                depth[n] = deps[n].iter().map(|d| depth[*d] + 1).max().unwrap_or(0);
                if depth[n] + 1 > MAX_DEPTH {
                    return Err(format!(
                        "derived tag {:?} is {} derived tags above a PLC tag; the limit is {MAX_DEPTH}",
                        list[n].id,
                        depth[n] + 1
                    ));
                }
                state[n] = 2;
                out.push((n, depth[n]));
                stack.pop();
            }
        }
    }
    Ok(out)
}

/// The tag paths of the project's enabled tags of enabled devices of enabled channels.
fn project_paths(channels: &[Channel]) -> HashSet<String> {
    let mut set = HashSet::new();
    for ch in channels.iter().filter(|c| c.enabled) {
        for dev in ch.devices.iter().filter(|d| d.enabled) {
            for t in dev.tags.iter().filter(|t| t.enabled) {
                set.insert(format!("{}/{}/{}", ch.name, dev.name, t.name));
            }
        }
    }
    set
}

/// The rules that need the project's devices: the virtual device is not a device of the project, names follow the
/// naming rules, an input exists, a path is not a project tag. Returns warnings.
pub fn check_derived(list: &[DerivedSpec], channels: &[Channel]) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    if list.is_empty() {
        return Ok(warnings);
    }
    let real: HashSet<String> =
        channels.iter().flat_map(|c| c.devices.iter().map(|d| format!("{}/{}", c.name, d.name))).collect();
    let tags = project_paths(channels);
    let derived: HashSet<&str> = list.iter().map(|s| s.path.as_str()).collect();
    // D-471: an input is one value; the array tags of the project, by path
    let mut arrays: std::collections::HashMap<String, Vec<u32>> = std::collections::HashMap::new();
    for d in channels.iter().flat_map(|c| c.devices.iter()) {
        for t in &d.tags {
            if let Ok(Some(dims)) = super::arrays::tag_dims(&d.driver, t) {
                arrays.insert(format!("{}/{}", d.id, t.name), dims);
            }
        }
    }
    for (i, s) in list.iter().enumerate() {
        let at = format!("derived[{i}] ({})", s.id);
        if let Some(dev) = s.device_id() {
            if real.contains(&dev) {
                return Err(format!(
                    "{at}.path: {dev:?} is a device of the project; a derived tag lives on a virtual device of its own (one writer per device)"
                ));
            }
        }
        if tags.contains(&s.path) {
            return Err(format!("{at}.path: {:?} is a tag of the project", s.path));
        }
        for (name, path) in &s.inputs {
            if !tags.contains(path) && !derived.contains(path.as_str()) {
                return Err(format!("{at}.inputs.{name}: {path:?} is not a tag of the project or a derived tag"));
            }
            if let Some(dims) = arrays.get(path.as_str()) {
                return Err(format!("{at}.inputs.{name}: {}", super::arrays::single_value_refusal(path, dims)));
            }
            if path == &s.path {
                return Err(format!("derived tags form a cycle: {} -> {}", s.id, s.id));
            }
        }
    }
    let synthetic = virtual_channels(list);
    let mut problems = underscore_names(&synthetic);
    problems.extend(name_rule_problems(&synthetic));
    if let Some(p) = problems.first() {
        return Err(format!(
            "derived: {p}{}",
            if problems.len() > 1 { format!(" (+{} more)", problems.len() - 1) } else { String::new() }
        ));
    }
    for ch in &synthetic {
        if super::models::reserved_word(&ch.name, &super::models::RESERVED_CHANNEL_NAMES).is_some() {
            return Err(format!("derived: the channel name {:?} is reserved for system tags", ch.name));
        }
    }
    let disabled = list.iter().filter(|s| !s.enabled).count();
    if disabled > 0 {
        warnings.push(format!("{disabled} derived tag(s) are disabled"));
    }
    Ok(warnings)
}

/// The virtual channels, devices and tags of the enabled derived tags in the same model as a PLC's, for every consumer
/// of `Channel`: MQTT, OPC UA, the REST values routes. A virtual device has [`DRIVER`], no host, and one tag per derived
/// tag whose `address` is the tag's `id`. A channel of the project with a virtual device is a channel of its own here
/// (the caller merges by name).
pub fn virtual_channels(list: &[DerivedSpec]) -> Vec<Channel> {
    let mut channels: BTreeMap<String, BTreeMap<String, Vec<Tag>>> = BTreeMap::new();
    for s in list.iter().filter(|s| s.enabled) {
        let Some((c, d, t)) = s.split_path() else { continue };
        let mut tag = Tag::new(t, &s.id, s.dtype);
        tag.description = s.description.clone();
        tag.scan_ms = None;
        channels.entry(c.to_string()).or_default().entry(d.to_string()).or_default().push(tag);
    }
    channels
        .into_iter()
        .map(|(c, devs)| Channel {
            name: c.clone(),
            enabled: true,
            devices: devs
                .into_iter()
                .map(|(d, tags)| {
                    let mut dev = Device::new(&format!("{c}/{d}"), &c, &d, DRIVER, "", 0, tags);
                    dev.scan_ms = 1000;
                    dev
                })
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(v: serde_json::Value) -> DerivedSpec {
        serde_json::from_value(v).unwrap()
    }

    fn expr(id: &str, path: &str, inputs: &[(&str, &str)], e: &str) -> DerivedSpec {
        spec(json!({"id": id, "path": path, "dtype": "float64",
                    "inputs": inputs.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<_, _>>(),
                    "expression": e}))
    }

    fn plant() -> Vec<Channel> {
        let tags = |names: &[&str]| names.iter().map(|n| Tag::new(n, "400001", DType::Float32)).collect::<Vec<_>>();
        vec![Channel {
            name: "Plant A".into(),
            enabled: true,
            devices: vec![Device::new(
                "Plant A/PLC1",
                "Plant A",
                "PLC1",
                "modbus_tcp",
                "192.0.2.1",
                502,
                tags(&["FLOW_1", "FLOW_2"]),
            )],
        }]
    }

    #[test]
    fn a_plain_expression_tag_is_valid_and_round_trips() {
        let s = expr(
            "flow-total",
            "Derived/Calc/FLOW_TOTAL",
            &[("a", "Plant A/PLC1/FLOW_1"), ("b", "Plant A/PLC1/FLOW_2")],
            "a + b",
        );
        validate_derived(std::slice::from_ref(&s)).unwrap();
        assert_eq!(check_derived(std::slice::from_ref(&s), &plant()).unwrap(), Vec::<String>::new());
        let back: DerivedSpec = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        assert_eq!(s.effective_trigger(), DerivedTrigger::OnChange);
        assert_eq!(s.device_id().as_deref(), Some("Derived/Calc"));
    }

    #[test]
    fn each_field_rule_has_a_text_that_says_where() {
        let ok = || expr("t1", "D/C/T", &[("a", "Plant A/PLC1/FLOW_1")], "a");
        let bad = |f: &dyn Fn(&mut DerivedSpec)| {
            let mut s = ok();
            f(&mut s);
            s.validate("derived[0] (t1)").unwrap_err()
        };
        assert!(bad(&|s| s.id = "Bad Id".into()).contains("derived[0] (t1).id"));
        assert!(bad(&|s| s.path = "only/two".into()).contains(".path: must be Channel/Device/Tag"));
        assert!(bad(&|s| s.expression = None).contains(".expression: an expression tag needs one"));
        assert!(bad(&|s| s.expression = Some("  ".into())).contains(".expression"));
        assert!(bad(&|s| s.script = Some("return 1".into())).contains(".script: not used"));
        assert!(bad(&|s| {
            s.inputs.insert("class".into(), "Plant A/PLC1/FLOW_2".into());
        })
        .contains("inputs.class"));
        assert!(bad(&|s| {
            s.inputs.insert("1x".into(), "Plant A/PLC1/FLOW_2".into());
        })
        .contains("inputs.1x"));
        assert!(bad(&|s| {
            s.inputs.insert("b".into(), "nonsense".into());
        })
        .contains("inputs.b"));
        assert!(bad(&|s| s.inputs.clear()).contains("at least one input"));
        assert!(bad(&|s| s.trigger = Some(DerivedTrigger::Interval { every_ms: 10 })).contains("trigger.every_ms"));
        assert!(bad(&|s| s.unit = Some("x".repeat(40))).contains(".unit"));
        let many: BTreeMap<String, String> =
            (0..65).map(|i| (format!("i{i}"), "Plant A/PLC1/FLOW_1".to_string())).collect();
        assert!(bad(&|s| s.inputs = many.clone()).contains("at most 64 inputs"));
    }

    #[test]
    fn a_totalizer_needs_its_rate_unit_and_inputs() {
        let t = |v: serde_json::Value| {
            let mut base = json!({"id": "tot", "path": "D/C/TOTAL", "dtype": "float64", "kind": "totalizer",
                                  "inputs": {"flow": "Plant A/PLC1/FLOW_1", "rst": "Plant A/PLC1/FLOW_2"}, "rate": "flow", "per": "hour"});
            base.as_object_mut().unwrap().extend(v.as_object().unwrap().clone());
            spec(base).validate("derived[0] (tot)")
        };
        assert!(t(json!({})).is_ok());
        assert!(t(json!({"reset": "rst"})).is_ok());
        assert!(t(json!({"rate": "nope"})).unwrap_err().contains(".rate"));
        assert!(t(json!({"reset": "flow"})).unwrap_err().contains(".reset"));
        assert!(t(json!({"reset": "nope"})).unwrap_err().contains(".reset"));
        assert!(t(json!({"dtype": "string"})).unwrap_err().contains(".dtype"));
        assert!(t(json!({"dtype": "int8"})).unwrap_err().contains("a totalizer is a float"));
        for d in ["bcd16", "bcd32", "date"] {
            let e = spec(json!({"id": "x", "path": "D/C/X", "dtype": d, "expression": "a", "inputs": {"a": "S/D/T"}}))
                .validate("derived[0]")
                .unwrap_err();
            assert!(e.contains(".dtype") && e.contains(&format!("cannot be {d}")), "{e}");
        }
        for d in ["int8", "uint8"] {
            spec(json!({"id": "x", "path": "D/C/X", "dtype": d, "expression": "a", "inputs": {"a": "S/D/T"}}))
                .validate("derived[0]")
                .unwrap();
        }
        assert!(t(json!({"expression": "1"})).unwrap_err().contains(".expression"));
        let mut s = spec(json!({"id": "tot", "path": "D/C/TOTAL", "dtype": "float64", "kind": "totalizer",
                                "inputs": {"flow": "Plant A/PLC1/FLOW_1"}, "rate": "flow", "per": "minute"}));
        assert_eq!(s.effective_trigger(), DerivedTrigger::Interval { every_ms: 1000 });
        s.per = None;
        assert!(s.validate("x").unwrap_err().contains(".per"));
    }

    #[test]
    fn unknown_fields_are_refused() {
        let e = serde_json::from_value::<DerivedSpec>(
            json!({"id": "a", "path": "D/C/T", "dtype": "float64", "expresion": "1"}),
        )
        .unwrap_err();
        assert!(e.to_string().contains("unknown field"), "{e}");
    }

    #[test]
    fn ids_and_paths_are_unique() {
        let a = expr("a", "D/C/A", &[("x", "Plant A/PLC1/FLOW_1")], "x");
        let mut b = a.clone();
        b.path = "D/C/B".into();
        assert!(validate_derived(&[a.clone(), b]).unwrap_err().contains("used by another"));
        let mut c = a.clone();
        c.id = "c".into();
        assert!(validate_derived(&[a, c]).unwrap_err().contains("path of another"));
    }

    #[test]
    fn a_cycle_is_a_load_error_that_names_it() {
        let a = expr("a", "D/C/A", &[("x", "D/C/B")], "x");
        let b = expr("b", "D/C/B", &[("x", "D/C/A")], "x");
        assert_eq!(validate_derived(&[a, b]).unwrap_err(), "derived tags form a cycle: a -> b -> a");
        // the tag naming itself
        let me = expr("me", "D/C/ME", &[("x", "D/C/ME")], "x");
        assert!(check_derived(&[me], &plant()).unwrap_err().contains("cycle: me -> me"));
        // a longer loop with a tail in front of it
        let t = expr("t", "D/C/T", &[("x", "Plant A/PLC1/FLOW_1")], "x");
        let p = expr("p", "D/C/P", &[("x", "D/C/T"), ("y", "D/C/R")], "x");
        let q = expr("q", "D/C/Q", &[("x", "D/C/P")], "x");
        let r = expr("r", "D/C/R", &[("x", "D/C/Q")], "x");
        assert_eq!(validate_derived(&[t, p, q, r]).unwrap_err(), "derived tags form a cycle: p -> r -> q -> p");
    }

    #[test]
    fn a_chain_of_eight_is_allowed_and_nine_is_not() {
        let chain = |n: usize| -> Vec<DerivedSpec> {
            (0..n)
                .map(|i| {
                    let input = if i == 0 { "Plant A/PLC1/FLOW_1".to_string() } else { format!("D/C/T{}", i - 1) };
                    expr(&format!("t{i}"), &format!("D/C/T{i}"), &[("x", &input)], "x")
                })
                .collect()
        };
        let ok = chain(8);
        validate_derived(&ok).unwrap();
        let order = order(&ok).unwrap();
        assert_eq!(order.iter().map(|(i, _)| *i).collect::<Vec<_>>(), (0..8).collect::<Vec<_>>(), "inputs first");
        assert_eq!(order.last().unwrap().1, 7);
        let err = validate_derived(&chain(9)).unwrap_err();
        assert!(err.contains("\"t8\" is 9 derived tags above a PLC tag; the limit is 8"), "{err}");
    }

    #[test]
    fn the_project_decides_the_rest() {
        let ch = plant();
        let bad = |s: DerivedSpec| check_derived(&[s], &ch).unwrap_err();
        assert!(bad(expr("a", "Plant A/PLC1/NEW", &[("x", "Plant A/PLC1/FLOW_1")], "x"))
            .contains("is a device of the project"));
        assert!(bad(expr("a", "D/C/T", &[("x", "Plant A/PLC1/NOPE")], "x")).contains("derived[0] (a).inputs.x"));
        assert!(bad(expr("a", "_D/C/T", &[("x", "Plant A/PLC1/FLOW_1")], "x")).contains("starts with '_'"));
        assert!(bad(expr("a", "D/C.x/T", &[("x", "Plant A/PLC1/FLOW_1")], "x")).contains("contains"));
        assert!(bad(expr("a", "_System/C/T", &[("x", "Plant A/PLC1/FLOW_1")], "x")).contains("_System"));
        // a new device under a project channel is fine
        let ok = expr("a", "Plant A/_x/T", &[("x", "Plant A/PLC1/FLOW_1")], "x");
        assert!(check_derived(&[ok], &ch).is_err(), "underscore");
        let ok = expr("a", "Plant A/Calc/T", &[("x", "Plant A/PLC1/FLOW_1")], "x");
        assert!(check_derived(&[ok], &ch).is_ok());
    }

    #[test]
    fn an_array_tag_is_not_an_input() {
        // D-471: by the address suffix or by the tag's own field
        let mut ch = plant();
        ch[0].devices[0].tags.push(Tag::new("ROW", "400010[4]", DType::Int16));
        ch[0].devices[0].tags.push(Tag { array: Some(vec![2, 3]), ..Tag::new("GRID", "400020", DType::Int16) });
        let e = check_derived(&[expr("a", "D/C/T", &[("x", "Plant A/PLC1/ROW")], "x")], &ch).unwrap_err();
        assert!(e.contains("inputs.x: Plant A/PLC1/ROW is an array [4]: this needs a tag with a single value"), "{e}");
        let e = check_derived(&[expr("a", "D/C/T", &[("x", "Plant A/PLC1/GRID")], "x")], &ch).unwrap_err();
        assert!(e.contains("is an array [2][3]"), "{e}");
        assert!(check_derived(&[expr("a", "D/C/T", &[("x", "Plant A/PLC1/FLOW_1")], "x")], &ch).is_ok());
    }

    #[test]
    fn virtual_channels_use_the_plc_model() {
        let a = expr("a", "Derived/Calc/Sum", &[("x", "Plant A/PLC1/FLOW_1")], "x");
        let b = expr("b", "Derived/Calc/Totals.Flow", &[("x", "Plant A/PLC1/FLOW_1")], "x");
        let mut c = expr("c", "Plant A/Calc2/Z", &[("x", "Plant A/PLC1/FLOW_1")], "x");
        let mut off = expr("off", "Derived/Calc/Off", &[("x", "Plant A/PLC1/FLOW_1")], "x");
        off.enabled = false;
        c.description = Some("zed".into());
        let v = virtual_channels(&[a, b, c, off]);
        assert_eq!(v.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Derived", "Plant A"]);
        let d = &v[0].devices[0];
        assert_eq!((d.id.as_str(), d.driver.as_str(), d.tags.len()), ("Derived/Calc", DRIVER, 2));
        assert_eq!(d.tags.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Sum", "Totals.Flow"]);
        assert_eq!(v[1].devices[0].tags[0].description.as_deref(), Some("zed"));
    }
}
