//! The operator's expected values (`field-check --expect FILE`): the file, the comparison with a tolerance, and the
//! hints that can be computed from the value that was read. Pure: no I/O and no device.
//!
//! Values are compared as JSON (`Value::to_json()`), so this module does not depend on the shape of the engine's
//! value enum, and a tag's data type is taken by its name (`float32`), so a dtype this module does not know simply
//! gets no bit-level hint.

use serde_json::Value as Json;

/// How far a number may be from the expected one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tolerance {
    /// `0.5`: at most this far away.
    Absolute(f64),
    /// `1%`: at most this share of the expected value away.
    Percent(f64),
}

impl Tolerance {
    pub fn text(&self) -> String {
        match self {
            Tolerance::Absolute(t) => format!("{t}"),
            Tolerance::Percent(p) => format!("{p}%"),
        }
    }
}

/// One row of the expected-values file.
#[derive(Debug, Clone, PartialEq)]
pub struct Expectation {
    pub tag: String,
    /// The expected value as written.
    pub expected: String,
    pub tolerance: Option<Tolerance>,
    /// The line of the file (1-based), for messages.
    pub line: usize,
}

/// A number as written: integers stay exact (a 64-bit counter does not fit a float).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Num {
    Int(i128),
    Float(f64),
}

impl Num {
    pub fn as_f64(self) -> f64 {
        match self {
            Num::Int(i) => i as f64,
            Num::Float(f) => f,
        }
    }

    /// The number a JSON value holds; `None` for anything else.
    pub fn of_json(v: &Json) -> Option<Num> {
        let n = v.as_number()?;
        if let Some(i) = n.as_i64() {
            Some(Num::Int(i128::from(i)))
        } else if let Some(u) = n.as_u64() {
            Some(Num::Int(i128::from(u)))
        } else {
            n.as_f64().map(Num::Float)
        }
    }

    pub fn to_json(self) -> Json {
        match self {
            Num::Int(i) => i64::try_from(i)
                .map(Json::from)
                .or_else(|_| u64::try_from(i).map(Json::from))
                .unwrap_or_else(|_| Json::from(i as f64)),
            Num::Float(f) => serde_json::Number::from_f64(f).map(Json::Number).unwrap_or(Json::Null),
        }
    }
}

/// One CSV record: fields separated by commas, a field may be in double quotes (`""` is a quote inside it).
fn split_record(line: &str) -> Result<Vec<String>, String> {
    let mut fields = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| *c == ' ' || *c == '\t') {
            chars.next();
        }
        let mut field = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            loop {
                match chars.next() {
                    None => return Err("a quoted field is not closed".into()),
                    Some('"') if chars.peek() == Some(&'"') => {
                        chars.next();
                        field.push('"');
                    }
                    Some('"') => break,
                    Some(c) => field.push(c),
                }
            }
            while chars.peek().is_some_and(|c| *c == ' ' || *c == '\t') {
                chars.next();
            }
            match chars.next() {
                None => {
                    fields.push(field);
                    return Ok(fields);
                }
                Some(',') => fields.push(field),
                Some(c) => return Err(format!("unexpected {c:?} after a quoted field")),
            }
        } else {
            loop {
                match chars.next() {
                    None => {
                        fields.push(field.trim_end().to_string());
                        return Ok(fields);
                    }
                    Some(',') => break,
                    Some(c) => field.push(c),
                }
            }
            fields.push(field.trim_end().to_string());
        }
    }
}

fn parse_tolerance(text: &str) -> Result<Tolerance, String> {
    let (body, percent) = match text.strip_suffix('%') {
        Some(b) => (b.trim(), true),
        None => (text, false),
    };
    let value: f64 = match parse_number(body) {
        Some((n, _)) => n.as_f64(),
        None => return Err(format!("tolerance {text:?} is not a number (write 0.5, or 1% of the expected value)")),
    };
    if !value.is_finite() || value < 0.0 {
        return Err(format!("tolerance {text:?} must be zero or more"));
    }
    Ok(if percent { Tolerance::Percent(value) } else { Tolerance::Absolute(value) })
}

/// The expected-values file: CSV with the columns `tag`, `expected` and an optional `tolerance`. Empty lines and
/// lines that start with `#` are skipped, a first row `tag,expected[,tolerance]` is a header, and a UTF-8 byte order
/// mark (a file saved by a spreadsheet) is ignored. The error names the line.
pub fn parse_expect_file(text: &str) -> Result<Vec<Expectation>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out: Vec<Expectation> = Vec::new();
    let mut first = true;
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let fields = split_record(trimmed).map_err(|e| format!("line {line}: {e}"))?;
        if std::mem::take(&mut first) && fields[0].eq_ignore_ascii_case("tag") {
            continue;
        }
        if fields.len() == 1 && fields[0].contains(';') {
            return Err(format!("line {line}: one field only; the columns are separated by commas, not semicolons"));
        }
        if !(2..=3).contains(&fields.len()) {
            return Err(format!(
                "line {line}: {} field(s); a row is `tag,expected` or `tag,expected,tolerance` (put a value with a comma in double quotes)",
                fields.len()
            ));
        }
        let (tag, expected) = (fields[0].clone(), fields[1].clone());
        if tag.is_empty() {
            return Err(format!("line {line}: the tag name is empty"));
        }
        if expected.is_empty() {
            return Err(format!("line {line}: no expected value for {tag}"));
        }
        let tolerance = match fields.get(2).map(String::as_str).filter(|t| !t.is_empty()) {
            None => None,
            Some(t) => {
                if parse_number(&expected).is_none() && parse_list(&expected).is_none() {
                    return Err(format!(
                        "line {line}: a tolerance needs a numeric expected value, and {expected:?} is not a number"
                    ));
                }
                Some(parse_tolerance(t).map_err(|e| format!("line {line}: {e}"))?)
            }
        };
        if let Some(prev) = out.iter().find(|e| e.tag == tag) {
            return Err(format!("line {line}: {tag} is already on line {}", prev.line));
        }
        out.push(Expectation { tag, expected, tolerance, line });
    }
    Ok(out)
}

/// A number as an operator writes it: `42`, `-7`, `42.50`, `1.5e3`, `0x1F`. Returns it with the number of decimals
/// it was written with (`42.50` has 2), which is what the comparison without a tolerance uses. Words that Rust's
/// float parser accepts (`inf`, `nan`) are not numbers here.
pub fn parse_number(text: &str) -> Option<(Num, u32)> {
    let t = text.trim();
    let (negative, body) = match t.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    if body.is_empty() || body.starts_with(['+', '-']) {
        return None;
    }
    if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        let v = i128::from(u64::from_str_radix(hex, 16).ok()?);
        return Some((Num::Int(if negative { -v } else { v }), 0));
    }
    if body.bytes().all(|b| b.is_ascii_digit()) {
        let v: i128 = body.parse().ok()?;
        return Some((Num::Int(if negative { -v } else { v }), 0));
    }
    if !body.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
        || !body.bytes().any(|b| b.is_ascii_digit())
    {
        return None;
    }
    let value: f64 = body.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(i) => (&body[..i], body[i + 1..].parse::<i64>().ok()?),
        None => (body, 0),
    };
    let written = mantissa.split_once('.').map_or(0, |(_, frac)| frac.len() as i64);
    let decimals = (written - exponent).clamp(0, 30) as u32;
    Some((Num::Float(if negative { -value } else { value }), decimals))
}

pub fn parse_bool(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "on" => Some(true),
        "false" | "0" | "off" => Some(false),
        _ => None,
    }
}

/// An array as written: `[1, 2, 3]`, `[1;2;3]` or `[1 2 3]`; an element may itself be an array (`[[1, 2], [3, 4]]`, a
/// two-dimensional tag as rows), kept as text with its brackets. `None` when the text is not in brackets or its brackets
/// do not match.
pub fn parse_list(text: &str) -> Option<Vec<String>> {
    let inner = text.trim().strip_prefix('[')?.strip_suffix(']')?;
    let (mut items, mut current, mut depth) = (Vec::new(), String::new(), 0i32);
    for c in inner.chars() {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return None;
        }
        if depth == 0 && (c == ',' || c == ';' || c.is_whitespace()) {
            if !current.is_empty() {
                items.push(std::mem::take(&mut current));
            }
        } else {
            current.push(c);
        }
    }
    if depth != 0 {
        return None;
    }
    if !current.is_empty() {
        items.push(current);
    }
    Some(items)
}

/// The tolerance of a comparison without one: half a unit of the last decimal the expected value was written with,
/// because a display that shows `42.5` holds anything from 42.45 to 42.55. Two integers must be equal.
pub fn number_matches(read: Num, expected: Num, decimals: u32, tolerance: Option<&Tolerance>) -> bool {
    let diff = match (read, expected) {
        (Num::Int(a), Num::Int(b)) => (a - b).abs() as f64,
        _ => (read.as_f64() - expected.as_f64()).abs(),
    };
    if !diff.is_finite() {
        return false;
    }
    match tolerance {
        Some(Tolerance::Absolute(t)) => diff <= *t,
        Some(Tolerance::Percent(p)) => diff <= expected.as_f64().abs() * p / 100.0,
        None => match (read, expected) {
            (Num::Int(a), Num::Int(b)) => a == b,
            // the small factor absorbs the binary rounding of a value that sits exactly on the half unit
            _ => diff <= 0.5 * 10f64.powi(-(decimals as i32)) * (1.0 + 1e-9),
        },
    }
}

/// What comparing a read value with an expected one gave.
#[derive(Debug, Clone, PartialEq)]
pub enum Cmp {
    Match,
    Mismatch,
    /// The expected text cannot be a value of the kind that was read (a word against a number); it counts as a
    /// mismatch and the text says why.
    Incomparable(String),
}

/// Compare a value as the engine delivers it (after the tag's scaling) with the expected text.
pub fn compare(read: &Json, expected: &str, tolerance: Option<&Tolerance>) -> Cmp {
    let verdict = |ok: bool| if ok { Cmp::Match } else { Cmp::Mismatch };
    match read {
        Json::Bool(b) => match parse_bool(expected) {
            Some(e) => verdict(*b == e),
            None => Cmp::Incomparable("the tag is a boolean: write true or false (or 1, 0, on, off)".into()),
        },
        Json::Number(_) => match (Num::of_json(read), parse_number(expected)) {
            (Some(r), Some((e, decimals))) => verdict(number_matches(r, e, decimals, tolerance)),
            _ => Cmp::Incomparable("the tag is a number and the expected value is not".into()),
        },
        Json::String(s) => verdict(s == expected),
        Json::Array(items) => match parse_list(expected) {
            None => Cmp::Incomparable("the tag is an array: write the expected values as [1, 2, 3]".into()),
            Some(want) if want.len() != items.len() => Cmp::Mismatch,
            Some(want) => {
                let mut all = true;
                for (item, w) in items.iter().zip(&want) {
                    match compare(item, w, tolerance) {
                        Cmp::Match => {}
                        Cmp::Mismatch => all = false,
                        other => return other,
                    }
                }
                verdict(all)
            }
        },
        Json::Null => Cmp::Incomparable("the value read is not a finite number".into()),
        Json::Object(_) => {
            let text = read.to_string();
            verdict(text == expected)
        }
    }
}

/// The bits of a number of this dtype, and their width; `None` for a dtype without a fixed width here or a value
/// outside the dtype's range.
fn to_bits(dtype: &str, n: Num) -> Option<(u64, u32)> {
    let int = |lo: i128, hi: i128| match n {
        Num::Int(i) if (lo..=hi).contains(&i) => Some(i),
        _ => None,
    };
    Some(match dtype {
        "int16" => (int(i128::from(i16::MIN), i128::from(i16::MAX))? as i16 as u16 as u64, 16),
        "uint16" => (int(0, i128::from(u16::MAX))? as u64, 16),
        "int32" => (int(i128::from(i32::MIN), i128::from(i32::MAX))? as i32 as u32 as u64, 32),
        "uint32" => (int(0, i128::from(u32::MAX))? as u64, 32),
        "int64" => (int(i128::from(i64::MIN), i128::from(i64::MAX))? as i64 as u64, 64),
        "uint64" => (int(0, i128::from(u64::MAX))? as u64, 64),
        "float32" => (u64::from((n.as_f64() as f32).to_bits()), 32),
        "float64" => (n.as_f64().to_bits(), 64),
        _ => return None,
    })
}

fn from_bits(dtype: &str, bits: u64) -> Option<Num> {
    Some(match dtype {
        "int16" => Num::Int(i128::from(bits as u16 as i16)),
        "uint16" => Num::Int(i128::from(bits as u16)),
        "int32" => Num::Int(i128::from(bits as u32 as i32)),
        "uint32" => Num::Int(i128::from(bits as u32)),
        "int64" => Num::Int(i128::from(bits as i64)),
        "uint64" => Num::Int(i128::from(bits)),
        "float32" => Num::Float(f64::from(f32::from_bits(bits as u32))),
        "float64" => Num::Float(f64::from_bits(bits)),
        _ => return None,
    })
}

fn swap_bytes_in_words(bits: u64, width: u32) -> u64 {
    let mut out = 0u64;
    for i in 0..width / 16 {
        let word = (bits >> (16 * i)) as u16;
        out |= u64::from(word.swap_bytes()) << (16 * i);
    }
    out
}

fn reverse_words(bits: u64, width: u32) -> u64 {
    let n = width / 16;
    let mut out = 0u64;
    for i in 0..n {
        let word = (bits >> (16 * i)) & 0xFFFF;
        out |= word << (16 * (n - 1 - i));
    }
    out
}

/// The other byte and word orders a value of `width` bits can have been read in.
fn reorderings(bits: u64, width: u32) -> Vec<(&'static str, u64)> {
    match width {
        16 => vec![("its two bytes swapped", u64::from((bits as u16).swap_bytes()))],
        32 => vec![
            ("its two 16-bit words swapped", reverse_words(bits, 32)),
            ("the two bytes of each 16-bit word swapped", swap_bytes_in_words(bits, 32)),
            ("its four bytes in reverse order", u64::from((bits as u32).swap_bytes())),
        ],
        64 => vec![
            ("its four 16-bit words in reverse order", reverse_words(bits, 64)),
            ("its two 32-bit halves swapped", bits.rotate_left(32)),
            ("the two bytes of each 16-bit word swapped", swap_bytes_in_words(bits, 64)),
            ("its eight bytes in reverse order", bits.swap_bytes()),
        ],
        _ => Vec::new(),
    }
}

/// The params that set the word and byte order, for the drivers whose page documents them (docs/drivers/*).
fn order_params(driver: &str) -> &'static str {
    match driver {
        "modbus_tcp" | "modbus_rtu" => " (params `first_word_low`, `byte_order_big`, `first_dword_low`)",
        "melsec_mc" | "omron_fins" => " (param `first_word_low`)",
        "s7" => " (param `byte_order_big`)",
        _ => "",
    }
}

/// The drivers whose page documents `nonnormal_float` (default `zero`).
fn zeroes_nonnormal_floats(driver: &str) -> bool {
    matches!(driver, "modbus_tcp" | "modbus_rtu" | "melsec_mc" | "s7")
}

/// These bits are a denormal, infinite or not-a-number float of this width.
fn nonnormal(bits: u64, width: u32) -> bool {
    match width {
        32 => {
            let f = f32::from_bits(bits as u32);
            f.is_nan() || f.is_infinite() || f.is_subnormal()
        }
        64 => {
            let f = f64::from_bits(bits);
            f.is_nan() || f.is_infinite() || f.is_subnormal()
        }
        _ => false,
    }
}

fn show(n: Num) -> String {
    n.to_json().to_string()
}

/// Hints for a value that does not match, each computed from the value that was read and nothing else: the same bits
/// in another word or byte order, the same bits as another data type, a factor of ten, a string that differs only in
/// case or surrounding spaces. `scaled` says the tag has a `scale`: its raw bits are not known then, so the bit-level
/// hints are left out. An empty list means no hint could be computed.
pub fn hints(read: &Json, exp: &Expectation, dtype: &str, driver: &str, scaled: bool) -> Vec<String> {
    let mut out = Vec::new();
    if let (Json::String(got), want) = (read, exp.expected.as_str()) {
        if got.trim() == want.trim() {
            out.push("the text differs only by leading or trailing spaces".to_string());
        } else if got.eq_ignore_ascii_case(want) {
            out.push("the text differs only by upper and lower case".to_string());
        }
        return out;
    }
    let (Some(got), Some((want, decimals))) = (Num::of_json(read), parse_number(&exp.expected)) else {
        return out;
    };
    let matches = |candidate: Num| number_matches(candidate, want, decimals, exp.tolerance.as_ref());
    // A float that reads exactly 0: the drivers with `nonnormal_float` report a denormal, infinite or not-a-number
    // float as 0 by default, and a round value in the wrong word order is a denormal (42.5 is 0x422A0000; with its
    // words swapped, 0x0000422A). The bits that were read are gone, so this is worked out from the expected value.
    if !scaled && zeroes_nonnormal_floats(driver) && got.as_f64() == 0.0 && want.as_f64() != 0.0 {
        let orders: Vec<&str> = match to_bits(dtype, want) {
            Some((bits, width)) if dtype.starts_with("float") => reorderings(bits, width)
                .into_iter()
                .filter(|(_, b)| nonnormal(*b, width))
                .map(|(what, _)| what)
                .collect(),
            _ => Vec::new(),
        };
        if !orders.is_empty() {
            out.push(format!(
                "the value read is 0, and {} with {} is a denormal or not-a-number float, which this driver reports as 0 unless the param `nonnormal_float` is `unmodified`: check the word and byte order of the device{}",
                exp.expected.trim(),
                orders.join(", or with "),
                order_params(driver)
            ));
        }
    }
    if !scaled {
        if let Some((bits, width)) = to_bits(dtype, got) {
            // a denormal is next to 0 and would "match" an expected 0: it is not offered as an explanation
            let is_float = |d: &str| d.starts_with("float");
            for (what, reordered) in reorderings(bits, width) {
                if is_float(dtype) && nonnormal(reordered, width) {
                    continue;
                }
                if let Some(candidate) = from_bits(dtype, reordered).filter(|c| matches(*c)) {
                    out.push(format!(
                        "with {what} the value is {}: check the word and byte order of the device{}",
                        show(candidate),
                        order_params(driver)
                    ));
                }
            }
            let same_width: &[&str] = match width {
                16 => &["int16", "uint16"],
                32 => &["int32", "uint32", "float32"],
                _ => &["int64", "uint64", "float64"],
            };
            for other in same_width.iter().filter(|o| **o != dtype) {
                if is_float(other) && nonnormal(bits, width) {
                    continue;
                }
                if let Some(candidate) = from_bits(other, bits).filter(|c| matches(*c)) {
                    out.push(format!(
                        "the same bits read as {other} give {}: the tag's dtype ({dtype}) may be wrong",
                        show(candidate)
                    ));
                }
            }
        }
    }
    let (g, w) = (got.as_f64(), want.as_f64());
    if g != 0.0 && w != 0.0 {
        for k in 1..=3 {
            let f = 10f64.powi(k);
            if matches(Num::Float(g / f)) {
                out.push(format!(
                    "the value read is {f} times the expected one: the device may hold it with {k} implied decimal(s); a `scale` on the tag converts it"
                ));
            } else if matches(Num::Float(g * f)) {
                out.push(format!(
                    "the value read is the expected one divided by {f}: check the tag's `scale` and the unit of the expected value"
                ));
            }
        }
    }
    out
}

/// The Modbus addresses one reference below and one above a plain address (`400010` gives `400009` and `400011`),
/// in the same number of digits. `None` for an address with a suffix (a bit, a string length, an array), which has
/// no single neighbour, and for a neighbour that does not exist.
pub fn modbus_neighbours(address: &str) -> (Option<String>, Option<String>) {
    let text = address.trim();
    if !(text.len() == 5 || text.len() == 6) || !text.bytes().all(|b| b.is_ascii_digit()) {
        return (None, None);
    }
    let (area, reference) = text.split_at(1);
    let width = reference.len();
    let Ok(n) = reference.parse::<u32>() else { return (None, None) };
    let max = if width == 4 { 9999 } else { 65536 };
    let render = |r: u32| format!("{area}{r:0width$}");
    (n.checked_sub(1).filter(|r| *r >= 1).map(render), Some(n + 1).filter(|r| *r <= max).map(render))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn exp(expected: &str, tolerance: Option<Tolerance>) -> Expectation {
        Expectation { tag: "T".into(), expected: expected.into(), tolerance, line: 1 }
    }

    #[test]
    fn the_file_is_csv_with_an_optional_header_comments_and_quotes() {
        let text =
            "\u{feff}# values read from the panel\ntag,expected,tolerance\n\nFLOW_1, 42.5\nLEVEL,1200,5\nRUN,true,\n\
                    \"Name, long\",\"Pump \"\"A\"\", north\"\nPCT,50,1%\n  # indented comment\nARR,\"[1, 2, 3]\",0.5\n";
        let rows = parse_expect_file(text).unwrap();
        let brief: Vec<(&str, &str, Option<Tolerance>, usize)> =
            rows.iter().map(|e| (e.tag.as_str(), e.expected.as_str(), e.tolerance, e.line)).collect();
        assert_eq!(
            brief,
            [
                ("FLOW_1", "42.5", None, 4),
                ("LEVEL", "1200", Some(Tolerance::Absolute(5.0)), 5),
                ("RUN", "true", None, 6),
                ("Name, long", "Pump \"A\", north", None, 7),
                ("PCT", "50", Some(Tolerance::Percent(1.0)), 8),
                ("ARR", "[1, 2, 3]", Some(Tolerance::Absolute(0.5)), 10),
            ]
        );
        // no header: the first row is data; a tag that is really called "tag" needs the header above it
        assert_eq!(parse_expect_file("A,1\nB,2\n").unwrap().len(), 2);
        assert_eq!(parse_expect_file("TAG,Expected\nA,1\n").unwrap().len(), 1);
        assert_eq!(parse_expect_file("tag,expected\ntag,7\n").unwrap()[0].tag, "tag");
        assert!(parse_expect_file("").unwrap().is_empty());
        assert!(parse_expect_file("# nothing\n\n").unwrap().is_empty());
    }

    #[test]
    fn a_bad_row_is_refused_with_its_line() {
        for (text, want) in [
            ("A\n", "line 1: 1 field(s)"),
            ("A;1\n", "line 1: one field only; the columns are separated by commas"),
            ("A,1,2,3\n", "line 1: 4 field(s)"),
            ("# c\n,1\n", "line 2: the tag name is empty"),
            ("A,\n", "line 1: no expected value for A"),
            ("A,1\nB,2\nA,3\n", "line 3: A is already on line 1"),
            ("A,1,x\n", "line 1: tolerance \"x\" is not a number"),
            ("A,1,-1\n", "line 1: tolerance \"-1\" must be zero or more"),
            ("A,1,x%\n", "line 1: tolerance \"x%\" is not a number"),
            ("A,running,1\n", "line 1: a tolerance needs a numeric expected value"),
            ("A,\"x\n", "line 1: a quoted field is not closed"),
            ("A,\"x\"y\n", "line 1: unexpected 'y' after a quoted field"),
        ] {
            let err = parse_expect_file(text).unwrap_err();
            assert!(err.starts_with(want), "{text:?}: {err}");
        }
    }

    #[test]
    fn numbers_are_read_as_written() {
        assert_eq!(parse_number("42"), Some((Num::Int(42), 0)));
        assert_eq!(parse_number(" -7 "), Some((Num::Int(-7), 0)));
        assert_eq!(parse_number("+7"), Some((Num::Int(7), 0)));
        assert_eq!(parse_number("0x1F"), Some((Num::Int(31), 0)));
        assert_eq!(parse_number("-0X10"), Some((Num::Int(-16), 0)));
        assert_eq!(parse_number("18446744073709551615"), Some((Num::Int(u64::MAX as i128), 0)));
        assert_eq!(parse_number("42.50"), Some((Num::Float(42.5), 2)));
        assert_eq!(parse_number("-0.125"), Some((Num::Float(-0.125), 3)));
        assert_eq!(parse_number("1.5e3"), Some((Num::Float(1500.0), 0)));
        assert_eq!(parse_number("25e-1"), Some((Num::Float(2.5), 1)));
        assert_eq!(parse_number(".5"), Some((Num::Float(0.5), 1)));
        assert_eq!(parse_number("5."), Some((Num::Float(5.0), 0)));
        for bad in ["", "-", "abc", "inf", "NaN", "infinity", "1,5", "0x", "0xZZ", "1e", "e3", "--1", "1.2.3", "."] {
            assert_eq!(parse_number(bad), None, "{bad:?}");
        }
        assert_eq!(parse_bool(" TRUE "), Some(true));
        assert_eq!(parse_bool("off"), Some(false));
        assert_eq!(parse_bool("0"), Some(false));
        assert_eq!(parse_bool("yes"), None);
        assert_eq!(parse_list("[1, 2;3 4]"), Some(vec!["1".into(), "2".into(), "3".into(), "4".into()]));
        assert_eq!(parse_list("[]"), Some(vec![]));
        assert_eq!(parse_list("1,2"), None);
    }

    #[test]
    fn without_a_tolerance_a_number_matches_at_the_precision_it_was_written_with() {
        let m = |read: Json, expected: &str| compare(&read, expected, None);
        // the display says 42.5: anything that rounds to it
        assert_eq!(m(json!(42.5), "42.5"), Cmp::Match);
        assert_eq!(m(json!(f64::from(42.5f32)), "42.5"), Cmp::Match);
        assert_eq!(m(json!(f64::from(42.1f32)), "42.1"), Cmp::Match, "a float32 is not exactly 42.1");
        assert_eq!(m(json!(42.54), "42.5"), Cmp::Match);
        assert_eq!(m(json!(42.46), "42.5"), Cmp::Match);
        assert_eq!(m(json!(42.56), "42.5"), Cmp::Mismatch);
        assert_eq!(m(json!(42.44), "42.5"), Cmp::Mismatch);
        assert_eq!(m(json!(42.504), "42.50"), Cmp::Match);
        assert_eq!(m(json!(42.506), "42.50"), Cmp::Mismatch, "two decimals written, two compared");
        assert_eq!(m(json!(42.4), "42"), Cmp::Match, "a float against a whole number rounds too");
        assert_eq!(m(json!(42.6), "42"), Cmp::Mismatch);
        assert_eq!(m(json!(1499.6), "1.5e3"), Cmp::Match);
        // integers are exact
        assert_eq!(m(json!(42), "42"), Cmp::Match);
        assert_eq!(m(json!(43), "42"), Cmp::Mismatch);
        assert_eq!(m(json!(31), "0x1F"), Cmp::Match);
        assert_eq!(m(json!(42), "42.0"), Cmp::Match);
        assert_eq!(m(json!(u64::MAX), "18446744073709551615"), Cmp::Match);
        assert_eq!(m(json!(u64::MAX), "18446744073709551614"), Cmp::Mismatch, "exact above 2^53");
        assert_eq!(m(json!(-5), "-5"), Cmp::Match);
    }

    #[test]
    fn a_tolerance_is_absolute_or_a_share_of_the_expected_value() {
        let abs = Tolerance::Absolute(0.5);
        assert_eq!(compare(&json!(42.9), "42.5", Some(&abs)), Cmp::Match);
        assert_eq!(compare(&json!(43.1), "42.5", Some(&abs)), Cmp::Mismatch);
        assert_eq!(compare(&json!(1203), "1200", Some(&Tolerance::Absolute(5.0))), Cmp::Match);
        assert_eq!(compare(&json!(1206), "1200", Some(&Tolerance::Absolute(5.0))), Cmp::Mismatch);
        assert_eq!(compare(&json!(1200), "1200", Some(&Tolerance::Absolute(0.0))), Cmp::Match);
        assert_eq!(compare(&json!(42.54), "42.5", Some(&Tolerance::Absolute(0.0))), Cmp::Mismatch, "zero is exact");
        let pct = Tolerance::Percent(1.0);
        assert_eq!(compare(&json!(202.0), "200", Some(&pct)), Cmp::Match);
        assert_eq!(compare(&json!(202.1), "200", Some(&pct)), Cmp::Mismatch);
        assert_eq!(compare(&json!(-202.0), "-200", Some(&pct)), Cmp::Match);
        assert_eq!(compare(&json!(0.1), "0", Some(&pct)), Cmp::Mismatch, "a share of zero is zero");
        assert_eq!(Tolerance::Absolute(0.5).text(), "0.5");
        assert_eq!(Tolerance::Percent(1.0).text(), "1%");
    }

    #[test]
    fn booleans_strings_arrays_and_values_that_cannot_be_compared() {
        assert_eq!(compare(&json!(true), "true", None), Cmp::Match);
        assert_eq!(compare(&json!(true), "1", None), Cmp::Match);
        assert_eq!(compare(&json!(true), "OFF", None), Cmp::Mismatch);
        assert!(matches!(compare(&json!(true), "running", None), Cmp::Incomparable(_)));
        assert_eq!(compare(&json!("Pump A"), "Pump A", None), Cmp::Match);
        assert_eq!(compare(&json!("Pump A "), "Pump A", None), Cmp::Mismatch);
        assert_eq!(compare(&json!("42"), "42", None), Cmp::Match, "a string tag holding digits");
        assert!(matches!(compare(&json!(42), "forty-two", None), Cmp::Incomparable(_)));
        assert!(matches!(compare(&Json::Null, "1", None), Cmp::Incomparable(_)));
        assert_eq!(compare(&json!([1, 2, 3]), "[1, 2, 3]", None), Cmp::Match);
        assert_eq!(compare(&json!([1.04, 2.0]), "[1.0; 2.0]", None), Cmp::Match);
        assert_eq!(compare(&json!([1, 2, 4]), "[1, 2, 3]", None), Cmp::Mismatch);
        assert_eq!(compare(&json!([1, 2]), "[1, 2, 3]", None), Cmp::Mismatch);
        assert_eq!(compare(&json!([true, false]), "[1 0]", None), Cmp::Match);
        assert!(matches!(compare(&json!([1, 2]), "1", None), Cmp::Incomparable(_)));
        assert!(matches!(compare(&json!([1, 2]), "[1, x]", None), Cmp::Incomparable(_)));
        // a two-dimensional tag is a list of rows
        let grid = json!([[0, 0, 0, 0], [0, 0, 99, 0], [0, 0, 0, 0]]);
        assert_eq!(compare(&grid, "[[0,0,0,0],[0,0,99,0],[0,0,0,0]]", None), Cmp::Match);
        assert_eq!(compare(&grid, "[[0 0 0 0]; [0 0 99 0]; [0 0 0 0]]", None), Cmp::Match);
        assert_eq!(compare(&grid, "[[0,0,0,0],[0,99,0,0],[0,0,0,0]]", None), Cmp::Mismatch, "99 in the wrong column");
        assert_eq!(compare(&grid, "[[0,0,0,0],[0,0,99,0]]", None), Cmp::Mismatch, "a row missing");
        assert_eq!(compare(&grid, "[0,0,0,0,0,0,99,0]", None), Cmp::Mismatch, "a flat list for a grid");
        assert_eq!(parse_list("[[1, 2], [3]]"), Some(vec!["[1, 2]".to_string(), "[3]".to_string()]));
        assert_eq!(parse_list("[[1, 2]"), None, "unbalanced brackets");
        assert_eq!(parse_list("[1, 2]]"), None);
    }

    /// The value a float32 has when its two words are swapped on the wire.
    fn word_swapped_f32(v: f32) -> f64 {
        f64::from(f32::from_bits(v.to_bits().rotate_left(16)))
    }

    #[test]
    fn a_swapped_word_or_byte_order_is_recognised_from_the_value_read() {
        let read = json!(word_swapped_f32(42.5));
        let h = hints(&read, &exp("42.5", None), "float32", "modbus_tcp", false);
        assert_eq!(
            h,
            ["with its two 16-bit words swapped the value is 42.5: check the word and byte order of the device (params `first_word_low`, `byte_order_big`, `first_dword_low`)"]
        );
        // an int32 70000 = 0x0001_1170 read with the words swapped is 0x1170_0001
        let h = hints(&json!(0x1170_0001), &exp("70000", None), "int32", "melsec_mc", false);
        assert_eq!(h.len(), 1, "{h:?}");
        assert!(
            h[0].starts_with("with its two 16-bit words swapped the value is 70000")
                && h[0].contains("`first_word_low`")
        );
        // bytes swapped inside each word, and fully reversed (an S7 device set to little endian)
        let h = hints(&json!(0x0100_7011), &exp("70000", None), "int32", "x", false);
        assert!(h[0].starts_with("with the two bytes of each 16-bit word swapped the value is 70000"), "{h:?}");
        assert!(h[0].ends_with("of the device"), "a driver with no documented order param names none: {h:?}");
        let h = hints(&json!(0x7011_0100), &exp("70000", None), "int32", "s7", false);
        assert!(
            h[0].starts_with("with its four bytes in reverse order the value is 70000")
                && h[0].contains("`byte_order_big`")
        );
        let h = hints(&json!(0x3412), &exp("0x1234", None), "uint16", "x", false);
        assert!(h[0].starts_with("with its two bytes swapped the value is 4660"), "{h:?}");
        // 64 bits: the four words in reverse order
        let v: u64 = 0x0001_0002_0003_0004;
        let h = hints(&json!(0x0004_0003_0002_0001u64), &exp(&v.to_string(), None), "uint64", "x", false);
        assert!(h[0].starts_with("with its four 16-bit words in reverse order the value is"), "{h:?}");
        let h = hints(&json!(0x0003_0004_0001_0002u64), &exp(&v.to_string(), None), "uint64", "x", false);
        assert!(h[0].starts_with("with its two 32-bit halves swapped"), "{h:?}");
        let h = hints(
            &json!(f64::from_bits(1234.5f64.to_bits().swap_bytes())),
            &exp("1234.5", None),
            "float64",
            "x",
            false,
        );
        assert!(h.iter().any(|l| l.starts_with("with its eight bytes in reverse order the value is 1234.5")), "{h:?}");
    }

    #[test]
    fn a_wrong_dtype_and_a_factor_of_ten_are_recognised() {
        let h = hints(&json!(-1), &exp("65535", None), "int16", "x", false);
        assert_eq!(h, ["the same bits read as uint16 give 65535: the tag's dtype (int16) may be wrong"]);
        let h = hints(&json!(4_000_000_000u32), &exp("-294967296", None), "uint32", "x", false);
        assert_eq!(h, ["the same bits read as int32 give -294967296: the tag's dtype (uint32) may be wrong"]);
        // a float32 42.5 read as an integer
        let h = hints(&json!(42.5f32.to_bits()), &exp("42.5", None), "uint32", "x", false);
        assert_eq!(h, ["the same bits read as float32 give 42.5: the tag's dtype (uint32) may be wrong"]);
        let h = hints(&json!(425), &exp("42.5", None), "int16", "x", false);
        assert_eq!(h.len(), 1);
        assert!(
            h[0].starts_with("the value read is 10 times the expected one") && h[0].contains("1 implied decimal"),
            "{h:?}"
        );
        let h = hints(&json!(4.25), &exp("4250", None), "float32", "x", false);
        assert!(h[0].starts_with("the value read is the expected one divided by 1000"), "{h:?}");
        // the tolerance of the row is the tolerance of the hint
        assert!(hints(&json!(430), &exp("42.5", None), "int16", "x", false).is_empty());
        assert_eq!(hints(&json!(430), &exp("42.5", Some(Tolerance::Absolute(1.0))), "int16", "x", false).len(), 1);
    }

    #[test]
    fn a_float_that_reads_zero_can_be_a_denormal_the_driver_zeroed() {
        // 42.5 is 0x422A0000: with its words swapped, or all its bytes reversed, a denormal, which Modbus reports as 0
        let h = hints(&json!(0.0), &exp("42.5", None), "float32", "modbus_tcp", false);
        assert_eq!(
            h,
            ["the value read is 0, and 42.5 with its two 16-bit words swapped, or with its four bytes in reverse order is a denormal or not-a-number float, which this driver reports as 0 unless the param `nonnormal_float` is `unmodified`: check the word and byte order of the device (params `first_word_low`, `byte_order_big`, `first_dword_low`)"]
        );
        assert_eq!(hints(&json!(0.0), &exp("42.5", None), "float32", "s7", false).len(), 1);
        assert_eq!(hints(&json!(0.0), &exp("-2", None), "float64", "melsec_mc", false).len(), 1);
        // a value whose other orders are ordinary floats would not have been zeroed
        assert!(hints(&json!(0.0), &exp("123.456", None), "float32", "modbus_tcp", false).is_empty());
        // a driver without the rule, a scaled tag, an integer, an expected 0, a value that is not 0
        assert!(hints(&json!(0.0), &exp("42.5", None), "float32", "ab_logix", false).is_empty());
        assert!(hints(&json!(0.0), &exp("42.5", None), "float32", "modbus_tcp", true).is_empty());
        assert!(hints(&json!(0), &exp("42", None), "int32", "modbus_tcp", false).is_empty());
        // 1.0 with its words swapped is a denormal next to 0: not offered as the explanation of an expected 0
        assert!(hints(&json!(1.0), &exp("0", None), "float32", "modbus_tcp", false).is_empty());
        assert!(hints(&json!(16256), &exp("0", None), "int32", "modbus_tcp", false).is_empty(), "nor read as float32");
        assert!(hints(&json!(0.5), &exp("42.5", None), "float32", "modbus_tcp", false).is_empty());
    }

    #[test]
    fn no_hint_is_made_up() {
        // nothing fits: no hint
        assert!(hints(&json!(17), &exp("42.5", None), "int16", "modbus_tcp", false).is_empty());
        // a scaled tag: its raw bits are unknown, so no bit-level hint, even when the bits would fit
        let read = json!(word_swapped_f32(42.5));
        assert!(hints(&read, &exp("42.5", None), "float32", "modbus_tcp", true).is_empty());
        // a dtype this module does not know, a value outside its dtype, a boolean, a zero
        assert!(hints(&json!(0x3412), &exp("4660", None), "bcd", "x", false).is_empty());
        assert!(hints(&json!(70000), &exp("1", None), "int16", "x", false).is_empty());
        assert!(hints(&json!(true), &exp("false", None), "bool", "x", false).is_empty());
        assert!(hints(&json!(0), &exp("5", None), "int16", "x", false).is_empty());
        assert!(hints(&json!(5), &exp("abc", None), "int16", "x", false).is_empty());
        // strings
        assert_eq!(
            hints(&json!("Pump A "), &exp("Pump A", None), "string", "x", false),
            ["the text differs only by leading or trailing spaces"]
        );
        assert_eq!(
            hints(&json!("PUMP a"), &exp("Pump A", None), "string", "x", false),
            ["the text differs only by upper and lower case"]
        );
        assert!(hints(&json!("Pump B"), &exp("Pump A", None), "string", "x", false).is_empty());
    }

    #[test]
    fn modbus_neighbours_of_a_plain_address_only() {
        assert_eq!(modbus_neighbours("400010"), (Some("400009".into()), Some("400011".into())));
        assert_eq!(modbus_neighbours("40010"), (Some("40009".into()), Some("40011".into())));
        assert_eq!(modbus_neighbours(" 300001 "), (None, Some("300002".into())), "reference 0 does not exist");
        assert_eq!(modbus_neighbours("49999"), (Some("49998".into()), None));
        assert_eq!(modbus_neighbours("465536"), (Some("465535".into()), None));
        assert_eq!(modbus_neighbours("000002"), (Some("000001".into()), Some("000003".into())));
        for other in ["400010.3", "400010.10H", "400010[4]", "DB1,REAL0", "4001", "4000100", ""] {
            assert_eq!(modbus_neighbours(other), (None, None), "{other:?}");
        }
    }

    #[test]
    fn numbers_survive_the_trip_through_json() {
        assert_eq!(Num::of_json(&json!(5)), Some(Num::Int(5)));
        assert_eq!(Num::of_json(&json!(u64::MAX)), Some(Num::Int(u64::MAX as i128)));
        assert_eq!(Num::of_json(&json!(2.5)), Some(Num::Float(2.5)));
        assert_eq!(Num::of_json(&json!("5")), None);
        assert_eq!(Num::Int(-3).to_json(), json!(-3));
        assert_eq!(Num::Int(u64::MAX as i128).to_json(), json!(u64::MAX));
        assert_eq!(Num::Float(f64::NAN).to_json(), Json::Null);
    }
}
