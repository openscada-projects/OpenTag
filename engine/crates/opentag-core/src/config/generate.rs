//! Multiple tag generation (TAG-09): many tags from one template. Pure: a template in, tag objects out. The
//! driver's own `plan()` decides which generated addresses are usable (the config writer asks it), so this
//! module knows nothing about a protocol except the size of an address unit, for `step: "auto"`.
//!
//! A template is `{name, address: [part...], dtype, ...}`. A part is `{"text": "DB1.DBD"}`, a range
//! `{"range": {"from": 0, "to": 100, "step": 4, "base": 10, "width": 0}}` (`to` is included; `step` may be
//! `"auto"`: the size of the dtype in address units) or a list `{"sequence": ["A", "B"]}`. Every range and
//! sequence advances together: tag `i` takes element `i` of each, so the count is the common length, or
//! `count` when the parts are all text. `name` has `{n}` (or `{n:3}`, zero padded) for the counter, which
//! starts at `start` and moves by `increment`.

use serde::Deserialize;
use serde_json::{json, Value as Json};

use super::models::DType;

/// Most tags one template makes.
pub const MAX_GENERATED: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    /// The tag name; `{n}` or `{n:W}` is the counter.
    pub name: String,
    #[serde(default = "one")]
    pub start: i64,
    #[serde(default = "one")]
    pub increment: i64,
    pub address: Vec<Part>,
    pub dtype: DType,
    #[serde(default)]
    pub scan_ms: Option<i64>,
    #[serde(default)]
    pub description: Option<String>,
    /// A name prefix: the tag is `group.name`.
    #[serde(default)]
    pub group: Option<String>,
    /// How many tags; needed when no part varies, and may be fewer than the parts give.
    #[serde(default)]
    pub count: Option<usize>,
    /// Bits in one address unit of the driver (`step: "auto"`): 16 for a Modbus register or a word of
    /// MELSEC and FINS, 8 for an S7 byte. Default 16.
    #[serde(default)]
    pub unit_bits: Option<u32>,
}

fn one() -> i64 {
    1
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Part {
    Text { text: String },
    Range { range: Range },
    Sequence { sequence: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Range {
    pub from: i64,
    pub to: i64,
    #[serde(default)]
    pub step: Step,
    /// 10, 8 or 16 (hex digits upper case).
    #[serde(default = "ten")]
    pub base: u32,
    /// Zero-pad to this many digits.
    #[serde(default)]
    pub width: usize,
}

fn ten() -> u32 {
    10
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Step {
    Fixed(i64),
    Auto(AutoStep),
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoStep {
    Auto,
}

impl Default for Step {
    fn default() -> Self {
        Step::Fixed(1)
    }
}

/// Bits one value of `dtype` takes; `None` for a string or a date (no one size: it depends on the device's format).
fn dtype_bits(dtype: DType) -> Option<u32> {
    Some(match dtype {
        DType::Bool => 1,
        DType::Int8 | DType::Uint8 => 8,
        DType::Int16 | DType::Uint16 | DType::Bcd16 => 16,
        DType::Int32 | DType::Uint32 | DType::Float32 | DType::Bcd32 => 32,
        DType::Int64 | DType::Uint64 | DType::Float64 => 64,
        DType::String | DType::Date => return None,
    })
}

fn digits(value: i64, base: u32, width: usize) -> String {
    let body = match base {
        8 => format!("{value:o}"),
        16 => format!("{value:X}"),
        _ => value.to_string(),
    };
    format!("{body:0>width$}")
}

/// Values of one range, or why it is not one.
fn range_values(r: &Range, t: &Template) -> Result<Vec<String>, String> {
    if ![8, 10, 16].contains(&r.base) {
        return Err(format!("range base {} is not 8, 10 or 16", r.base));
    }
    let step = match &r.step {
        Step::Fixed(s) => *s,
        Step::Auto(_) => {
            let bits =
                dtype_bits(t.dtype).ok_or("step \"auto\" needs a dtype with a fixed size, not a string or a date")?;
            let unit = i64::from(t.unit_bits.unwrap_or(16).max(1));
            ((i64::from(bits) + unit - 1) / unit).max(1)
        }
    };
    if step < 1 {
        return Err(format!("range step {step} must be at least 1"));
    }
    if r.to < r.from {
        return Err(format!("range from {} is above to {}", r.from, r.to));
    }
    if r.from < 0 {
        return Err("a range cannot start below 0".into());
    }
    let n = (r.to - r.from) / step + 1;
    if n as usize > MAX_GENERATED {
        return Err(format!("the range makes {n} values; at most {MAX_GENERATED} tags are made at once"));
    }
    Ok((0..n).map(|i| digits(r.from + i * step, r.base, r.width)).collect())
}

/// `{n}` and `{n:W}` replaced by the counter.
fn name_of(pattern: &str, n: i64) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('}') else { return Err(format!("name {pattern:?} has a '{{' without a '}}'")) };
        let hole = &rest[i + 1..i + j];
        match hole {
            "n" => out.push_str(&n.to_string()),
            _ => match hole.strip_prefix("n:").and_then(|w| w.parse::<usize>().ok()) {
                Some(w) if w <= 12 => out.push_str(&format!("{n:0>w$}")),
                _ => return Err(format!("name {pattern:?}: {{{hole}}} is not {{n}} or {{n:WIDTH}}")),
            },
        }
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The tags a template makes, as the tag objects of `devices.json`.
pub fn generate(template: &Json) -> Result<Vec<Json>, String> {
    let t: Template = serde_json::from_value(template.clone()).map_err(|e| {
        let text = e.to_string();
        if text.contains("did not match any variant") {
            "an address part must be {\"text\": ...}, {\"range\": {...}} or {\"sequence\": [...]}".to_string()
        } else {
            text
        }
    })?;
    if t.name.trim().is_empty() {
        return Err("name is empty".into());
    }
    if t.address.is_empty() {
        return Err("address has no parts".into());
    }
    let mut columns: Vec<Vec<String>> = Vec::new();
    let mut varying: Option<usize> = None;
    for part in &t.address {
        let values = match part {
            Part::Text { text } => vec![text.clone()],
            Part::Range { range } => range_values(range, &t)?,
            Part::Sequence { sequence } => {
                if sequence.is_empty() {
                    return Err("a sequence has no items".into());
                }
                sequence.clone()
            }
        };
        if !matches!(part, Part::Text { .. }) {
            match varying {
                None => varying = Some(values.len()),
                Some(n) if n != values.len() => {
                    return Err(format!("the ranges and sequences have different lengths ({n} and {})", values.len()))
                }
                _ => {}
            }
        }
        columns.push(values);
    }
    let count = match (varying, t.count) {
        (Some(n), Some(c)) if c > n => return Err(format!("count {c} is more than the ranges give ({n})")),
        (Some(_), Some(c)) | (None, Some(c)) => c,
        (Some(n), None) => n,
        (None, None) => return Err("no range or sequence in the address: say how many tags with \"count\"".into()),
    };
    if count == 0 {
        return Err("count is 0".into());
    }
    if count > MAX_GENERATED {
        return Err(format!("{count} tags is more than the {MAX_GENERATED} one template may make"));
    }
    name_of(&t.name, t.start)?;
    if count > 1 && !t.name.contains("{n") {
        return Err("name needs {n} (the counter) to make more than one tag".into());
    }
    let mut out = Vec::with_capacity(count);
    let mut seen = std::collections::HashSet::new();
    for i in 0..count {
        let n = t.start + (i as i64) * t.increment;
        let mut name = name_of(&t.name, n)?;
        if let Some(g) = t.group.as_deref().map(str::trim).filter(|g| !g.is_empty()) {
            name = format!("{g}.{name}");
        }
        let address: String =
            columns.iter().map(|c| if c.len() == 1 { c[0].as_str() } else { c[i].as_str() }).collect();
        if !seen.insert(name.clone()) {
            return Err(format!("the name {name:?} is made twice: change start, increment or the name"));
        }
        let mut tag = json!({"name": name, "address": address, "dtype": t.dtype.as_str()});
        if let Some(ms) = t.scan_ms {
            tag["scan_ms"] = json!(ms);
        }
        if let Some(d) = &t.description {
            tag["description"] = json!(d);
        }
        out.push(tag);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addresses(t: &Json) -> Vec<String> {
        generate(t).unwrap().iter().map(|g| g["address"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn a_decimal_range_with_the_default_step() {
        let t = json!({"name": "Reg{n}", "address": [{"range": {"from": 100, "to": 103}}], "dtype": "int16"});
        let tags = generate(&t).unwrap();
        assert_eq!(tags.len(), 4);
        assert_eq!(tags[0], json!({"name": "Reg1", "address": "100", "dtype": "int16"}));
        assert_eq!(tags[3]["name"], "Reg4");
        assert_eq!(tags[3]["address"], "103");
    }

    #[test]
    fn auto_step_follows_the_dtype_and_the_address_unit() {
        let word = |dtype: &str, unit: Option<u32>| {
            let mut t =
                json!({"name": "T{n}", "address": [{"range": {"from": 0, "to": 7, "step": "auto"}}], "dtype": dtype});
            if let Some(u) = unit {
                t["unit_bits"] = json!(u);
            }
            addresses(&t)
        };
        assert_eq!(word("int16", None), ["0", "1", "2", "3", "4", "5", "6", "7"]);
        assert_eq!(word("float32", None), ["0", "2", "4", "6"]);
        assert_eq!(word("float64", None), ["0", "4"]);
        assert_eq!(word("int32", Some(8)), ["0", "4"]);
        assert_eq!(word("bool", Some(8)).len(), 8);
        let s =
            json!({"name": "S{n}", "address": [{"range": {"from": 0, "to": 3, "step": "auto"}}], "dtype": "string"});
        assert!(generate(&s).unwrap_err().contains("fixed size"));
    }

    #[test]
    fn octal_and_hex_ranges_are_padded() {
        let hex = json!({"name": "H{n:2}", "address": [{"text": "M"}, {"range": {"from": 8, "to": 17, "base": 16, "width": 3}}],
            "dtype": "bool", "start": 9});
        let tags = generate(&hex).unwrap();
        assert_eq!(tags.len(), 10);
        assert_eq!(tags[0]["address"], "M008");
        assert_eq!(tags[3]["address"], "M00B");
        assert_eq!(tags[9]["address"], "M011");
        assert_eq!(tags[0]["name"], "H09");
        let oct = json!({"name": "O{n}", "address": [{"range": {"from": 6, "to": 10, "base": 8}}], "dtype": "bool"});
        assert_eq!(addresses(&oct), ["6", "7", "10", "11", "12"]);
    }

    #[test]
    fn parts_move_together_and_a_sequence_is_a_part() {
        let t = json!({"name": "M{n}", "address": [{"text": "DB"}, {"sequence": ["1", "2", "3"]}, {"text": ".DBD"},
            {"range": {"from": 0, "to": 8, "step": 4}}], "dtype": "float32", "group": "Motors", "scan_ms": 500,
            "description": "motor speed"});
        let tags = generate(&t).unwrap();
        assert_eq!(addresses(&t), ["DB1.DBD0", "DB2.DBD4", "DB3.DBD8"]);
        assert_eq!(tags[2]["name"], "Motors.M3");
        assert_eq!(tags[2]["scan_ms"], 500);
        assert_eq!(tags[2]["description"], "motor speed");
        let bad = json!({"name": "M{n}", "address": [{"sequence": ["1", "2"]}, {"range": {"from": 0, "to": 8, "step": 4}}], "dtype": "int16"});
        assert!(generate(&bad).unwrap_err().contains("different lengths"));
    }

    #[test]
    fn a_count_is_needed_when_nothing_varies_and_may_shorten() {
        let t = json!({"name": "X{n}", "address": [{"text": "40001"}], "dtype": "int16"});
        assert!(generate(&t).unwrap_err().contains("count"));
        let t = json!({"name": "X{n}", "address": [{"text": "40001"}], "dtype": "int16", "count": 3, "start": 10, "increment": 5});
        let tags = generate(&t).unwrap();
        assert_eq!(tags.iter().map(|g| g["name"].as_str().unwrap()).collect::<Vec<_>>(), ["X10", "X15", "X20"]);
        let t = json!({"name": "X{n}", "address": [{"range": {"from": 0, "to": 9}}], "dtype": "int16", "count": 4});
        assert_eq!(generate(&t).unwrap().len(), 4);
        let t = json!({"name": "X{n}", "address": [{"range": {"from": 0, "to": 9}}], "dtype": "int16", "count": 11});
        assert!(generate(&t).unwrap_err().contains("more than the ranges give"));
    }

    #[test]
    fn faults_are_named() {
        let g = |t: Json| generate(&t).unwrap_err();
        assert!(g(json!({"name": "X", "address": [{"range": {"from": 0, "to": 3}}], "dtype": "int16"})).contains("{n}"));
        assert!(g(json!({"name": "X{x}", "address": [{"range": {"from": 0, "to": 3}}], "dtype": "int16"}))
            .contains("not {n}"));
        assert!(g(json!({"name": "X{n}", "address": [{"range": {"from": 5, "to": 3}}], "dtype": "int16"}))
            .contains("above"));
        assert!(g(json!({"name": "X{n}", "address": [{"range": {"from": 0, "to": 3, "base": 7}}], "dtype": "int16"}))
            .contains("base"));
        assert!(g(json!({"name": "X{n}", "address": [{"range": {"from": 0, "to": 3, "step": 0}}], "dtype": "int16"}))
            .contains("step"));
        assert!(g(json!({"name": "X{n}", "address": [{"wat": 1}], "dtype": "int16"})).contains("address part"));
        assert!(g(json!({"name": "X{n}", "address": [{"range": {"from": 0, "to": 3}}], "dtype": "int17"}))
            .contains("int17"));
        assert!(g(json!({"name": "X{n}", "address": [{"range": {"from": 0, "to": 3}}], "dtype": "int16", "start": 1, "increment": 0}))
            .contains("made twice"));
        assert!(g(json!({"name": "X{n}", "address": [{"range": {"from": 0, "to": 99999}}], "dtype": "int16"}))
            .contains("at most"));
        assert!(g(json!({"name": "X{n}", "address": [], "dtype": "int16"})).contains("no parts"));
        assert!(g(json!({"name": "X{n}", "address": [{"range": {"from": 0, "to": 3}}], "dtype": "int16", "bogus": 1}))
            .contains("bogus"));
    }
}
