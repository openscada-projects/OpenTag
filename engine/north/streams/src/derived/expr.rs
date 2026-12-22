//! The plain-expression path of a derived tag (docs/spec/derived-tags.md section 2.1): a small parser and evaluator for
//! the subset of JavaScript that most derived tags need, so they cost a few microseconds and need no script context.
//!
//! [`compile`] is **optimistic**: it returns `None` for anything it does not understand, and the caller then gives the
//! whole expression to the script engine, which is the authority on syntax errors (with line and column). So a typo
//! never produces a wrong answer here, only a slower path that then reports the error. Where both paths accept an
//! expression they must give the same answer: the vectors in `tests/conformance/derived/functions.json` run on both.
//!
//! Values are numbers and booleans (inputs that are strings go to the script engine). A missing value is `NaN`.

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Dv {
    Bool(bool),
    Num(f64),
}

impl Dv {
    pub fn num(self) -> f64 {
        match self {
            Dv::Bool(b) => f64::from(u8::from(b)),
            Dv::Num(n) => n,
        }
    }

    pub fn truthy(self) -> bool {
        match self {
            Dv::Bool(b) => b,
            Dv::Num(n) => n != 0.0 && !n.is_nan(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bin {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    And,
    Or,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Func {
    Avg,
    Min,
    Max,
    Sum,
    Count,
    Abs,
    Sign,
    Sqrt,
    Pow,
    Exp,
    Ln,
    Log10,
    Round,
    Floor,
    Ceil,
    Trunc,
    Clamp,
    Scale,
    Bit,
    Bits,
    Between,
    Good,
}

impl Func {
    /// The name, the allowed argument counts (`max == usize::MAX`: any number from `min`).
    fn table() -> &'static [(&'static str, Func, usize, usize)] {
        use Func::*;
        const N: usize = usize::MAX;
        &[
            ("avg", Avg, 1, N),
            ("min", Min, 1, N),
            ("max", Max, 1, N),
            ("sum", Sum, 0, N),
            ("count", Count, 0, N),
            ("abs", Abs, 1, 1),
            ("sign", Sign, 1, 1),
            ("sqrt", Sqrt, 1, 1),
            ("pow", Pow, 2, 2),
            ("exp", Exp, 1, 1),
            ("ln", Ln, 1, 1),
            ("log10", Log10, 1, 1),
            ("round", Round, 1, 2),
            ("floor", Floor, 1, 1),
            ("ceil", Ceil, 1, 1),
            ("trunc", Trunc, 1, 1),
            ("clamp", Clamp, 3, 3),
            ("scale", Scale, 5, 5),
            ("bit", Bit, 2, 2),
            ("bits", Bits, 3, 3),
            ("between", Between, 3, 3),
            ("good", Good, 1, 1),
        ]
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Ast {
    Num(f64),
    Bool(bool),
    Var(usize),
    Neg(Box<Ast>),
    Plus(Box<Ast>),
    Not(Box<Ast>),
    Bin(Bin, Box<Ast>, Box<Ast>),
    Cond(Box<Ast>, Box<Ast>, Box<Ast>),
    Call(Func, Vec<Ast>),
}

/// A compiled plain expression over a fixed list of input names.
#[derive(Debug, Clone, PartialEq)]
pub struct Plain {
    ast: Ast,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Op(&'static str),
    LParen,
    RParen,
    Comma,
    Question,
    Colon,
}

fn lex(src: &str) -> Option<Vec<Tok>> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        match c {
            b' ' | b'\t' | b'\n' | b'\r' => i += 1,
            b'0'..=b'9' | b'.' if c != b'.' || b.get(i + 1).is_some_and(u8::is_ascii_digit) => {
                let start = i;
                if c == b'0' && matches!(b.get(i + 1), Some(b'x' | b'X')) {
                    i += 2;
                    let h = i;
                    while i < b.len() && b[i].is_ascii_hexdigit() {
                        i += 1;
                    }
                    if i == h {
                        return None;
                    }
                    let v = u64::from_str_radix(&src[h..i], 16).ok()?;
                    out.push(Tok::Num(v as f64));
                } else {
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i < b.len() && b[i] == b'.' {
                        i += 1;
                        while i < b.len() && b[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                    if i < b.len() && matches!(b[i], b'e' | b'E') {
                        let mut j = i + 1;
                        if j < b.len() && matches!(b[j], b'+' | b'-') {
                            j += 1;
                        }
                        let d = j;
                        while j < b.len() && b[j].is_ascii_digit() {
                            j += 1;
                        }
                        if j == d {
                            return None;
                        }
                        i = j;
                    }
                    out.push(Tok::Num(src[start..i].parse().ok()?));
                }
                // `12px`, `1_000`, `0b1`: not a plain number
                if i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$') {
                    return None;
                }
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                if i < b.len() && (b[i] == b'$' || b[i] >= 0x80) {
                    return None;
                }
                out.push(Tok::Ident(src[start..i].to_string()));
            }
            b'(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            b',' => {
                out.push(Tok::Comma);
                i += 1;
            }
            b'?' => {
                // `?.` and `??` are not plain
                if matches!(b.get(i + 1), Some(b'.' | b'?')) {
                    return None;
                }
                out.push(Tok::Question);
                i += 1;
            }
            b':' => {
                out.push(Tok::Colon);
                i += 1;
            }
            _ => {
                let rest = &src[i..];
                let ops: [&'static str; 20] = [
                    "===", "!==", "**", "==", "!=", "<=", ">=", "&&", "||", "+", "-", "*", "/", "%", "<", ">", "!",
                    "~", "&", "|",
                ];
                let op = ops.iter().find(|o| rest.starts_with(**o))?;
                // bitwise operators (and `**=`-like forms) are the script engine's: 32-bit semantics there
                if matches!(*op, "~" | "&" | "|")
                    || matches!(b.get(i + op.len()), Some(b'='))
                        && !matches!(*op, "===" | "!==" | "==" | "!=" | "<=" | ">=")
                {
                    return None;
                }
                out.push(Tok::Op(op));
                i += op.len();
            }
        }
    }
    Some(out)
}

struct Parser<'a> {
    toks: Vec<Tok>,
    at: usize,
    inputs: &'a [String],
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at)
    }

    fn eat(&mut self, t: &Tok) -> bool {
        if self.peek() == Some(t) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn op(&self) -> Option<&'static str> {
        match self.peek() {
            Some(Tok::Op(o)) => Some(o),
            _ => None,
        }
    }

    fn ternary(&mut self, depth: usize) -> Option<Ast> {
        let c = self.binary(0, depth)?;
        if self.eat(&Tok::Question) {
            let a = self.ternary(depth + 1)?;
            if !self.eat(&Tok::Colon) {
                return None;
            }
            let b = self.ternary(depth + 1)?;
            return Some(Ast::Cond(Box::new(c), Box::new(a), Box::new(b)));
        }
        Some(c)
    }

    /// Precedence climbing over the binary operators (all left-associative; `**` is handled in `unary`).
    fn binary(&mut self, min: u8, depth: usize) -> Option<Ast> {
        if depth > 64 {
            return None;
        }
        let mut lhs = self.unary(depth, false)?;
        while let Some(o) = self.op() {
            let (prec, bin) = match o {
                "||" => (1, Bin::Or),
                "&&" => (2, Bin::And),
                "==" => (3, Bin::Eq),
                "!=" => (3, Bin::Ne),
                "===" => (3, Bin::StrictEq),
                "!==" => (3, Bin::StrictNe),
                "<" => (4, Bin::Lt),
                "<=" => (4, Bin::Le),
                ">" => (4, Bin::Gt),
                ">=" => (4, Bin::Ge),
                "+" => (5, Bin::Add),
                "-" => (5, Bin::Sub),
                "*" => (6, Bin::Mul),
                "/" => (6, Bin::Div),
                "%" => (6, Bin::Rem),
                _ => break,
            };
            if prec < min {
                break;
            }
            self.at += 1;
            let rhs = self.binary(prec + 1, depth + 1)?;
            lhs = Ast::Bin(bin, Box::new(lhs), Box::new(rhs));
        }
        Some(lhs)
    }

    /// `prefixed`: the operand of `-`, `+` or `!`. `-a ** b` is a syntax error in JavaScript, so it is not plain
    /// (the engine then says so); `(-a) ** b` and `a ** -b` are fine.
    fn unary(&mut self, depth: usize, prefixed: bool) -> Option<Ast> {
        if depth > 64 {
            return None;
        }
        match self.op() {
            Some("-") => {
                self.at += 1;
                Some(Ast::Neg(Box::new(self.unary(depth + 1, true)?)))
            }
            Some("+") => {
                self.at += 1;
                Some(Ast::Plus(Box::new(self.unary(depth + 1, true)?)))
            }
            Some("!") => {
                self.at += 1;
                Some(Ast::Not(Box::new(self.unary(depth + 1, true)?)))
            }
            _ => {
                let base = self.primary(depth)?;
                if self.op() == Some("**") {
                    if prefixed {
                        return None;
                    }
                    self.at += 1;
                    // right-associative, and its exponent may be a unary expression
                    let exp = self.unary(depth + 1, false)?;
                    return Some(Ast::Bin(Bin::Pow, Box::new(base), Box::new(exp)));
                }
                Some(base)
            }
        }
    }

    fn primary(&mut self, depth: usize) -> Option<Ast> {
        match self.toks.get(self.at)?.clone() {
            Tok::Num(n) => {
                self.at += 1;
                Some(Ast::Num(n))
            }
            Tok::LParen => {
                self.at += 1;
                let e = self.ternary(depth + 1)?;
                self.eat(&Tok::RParen).then_some(e)
            }
            Tok::Ident(name) => {
                self.at += 1;
                match name.as_str() {
                    "true" => return Some(Ast::Bool(true)),
                    "false" => return Some(Ast::Bool(false)),
                    _ => {}
                }
                if self.peek() == Some(&Tok::LParen) {
                    let (_, f, lo, hi) = *Func::table().iter().find(|(n, ..)| *n == name)?;
                    self.at += 1;
                    let mut args = Vec::new();
                    if !self.eat(&Tok::RParen) {
                        loop {
                            args.push(self.ternary(depth + 1)?);
                            if self.eat(&Tok::RParen) {
                                break;
                            }
                            if !self.eat(&Tok::Comma) {
                                return None;
                            }
                        }
                    }
                    if args.len() < lo || args.len() > hi {
                        return None;
                    }
                    if f == Func::Good && !matches!(args[0], Ast::Var(_)) {
                        return None;
                    }
                    return Some(Ast::Call(f, args));
                }
                let i = self.inputs.iter().position(|n| *n == name)?;
                Some(Ast::Var(i))
            }
            _ => None,
        }
    }
}

/// Compile `src` over the input names `inputs` (the order of the values later passed to [`Plain::eval`]).
/// `None` when the expression is not in the plain subset (the script engine takes it).
pub fn compile(src: &str, inputs: &[String]) -> Option<Plain> {
    let toks = lex(src)?;
    if toks.is_empty() {
        return None;
    }
    let mut p = Parser { toks, at: 0, inputs };
    let ast = p.ternary(0)?;
    (p.at == p.toks.len()).then_some(Plain { ast })
}

impl Plain {
    /// Evaluate with the values of the inputs (a missing one is `NaN`).
    pub fn eval(&self, vals: &[Dv]) -> Result<Dv, String> {
        eval(&self.ast, vals)
    }
}

fn eval(a: &Ast, v: &[Dv]) -> Result<Dv, String> {
    Ok(match a {
        Ast::Num(n) => Dv::Num(*n),
        Ast::Bool(b) => Dv::Bool(*b),
        Ast::Var(i) => v[*i],
        Ast::Neg(e) => Dv::Num(-eval(e, v)?.num()),
        Ast::Plus(e) => Dv::Num(eval(e, v)?.num()),
        Ast::Not(e) => Dv::Bool(!eval(e, v)?.truthy()),
        Ast::Cond(c, t, f) => {
            if eval(c, v)?.truthy() {
                eval(t, v)?
            } else {
                eval(f, v)?
            }
        }
        Ast::Bin(Bin::And, l, r) => {
            let l = eval(l, v)?;
            if l.truthy() {
                eval(r, v)?
            } else {
                l
            }
        }
        Ast::Bin(Bin::Or, l, r) => {
            let l = eval(l, v)?;
            if l.truthy() {
                l
            } else {
                eval(r, v)?
            }
        }
        Ast::Bin(op, l, r) => {
            let (l, r) = (eval(l, v)?, eval(r, v)?);
            let (x, y) = (l.num(), r.num());
            match op {
                Bin::Add => Dv::Num(x + y),
                Bin::Sub => Dv::Num(x - y),
                Bin::Mul => Dv::Num(x * y),
                Bin::Div => Dv::Num(x / y),
                Bin::Rem => Dv::Num(x % y),
                Bin::Pow => Dv::Num(pow(x, y)),
                Bin::Lt => Dv::Bool(x < y),
                Bin::Le => Dv::Bool(x <= y),
                Bin::Gt => Dv::Bool(x > y),
                Bin::Ge => Dv::Bool(x >= y),
                Bin::Eq => Dv::Bool(match (l, r) {
                    (Dv::Bool(a), Dv::Bool(b)) => a == b,
                    _ => x == y,
                }),
                Bin::Ne => Dv::Bool(match (l, r) {
                    (Dv::Bool(a), Dv::Bool(b)) => a != b,
                    _ => x != y,
                }),
                Bin::StrictEq => Dv::Bool(strict_eq(l, r)),
                Bin::StrictNe => Dv::Bool(!strict_eq(l, r)),
                Bin::And | Bin::Or => unreachable!("short-circuit forms are matched above"),
            }
        }
        Ast::Call(f, args) => {
            let vals = args.iter().map(|a| eval(a, v)).collect::<Result<Vec<_>, _>>()?;
            call(*f, &vals)?
        }
    })
}

fn strict_eq(l: Dv, r: Dv) -> bool {
    match (l, r) {
        (Dv::Bool(a), Dv::Bool(b)) => a == b,
        (Dv::Num(a), Dv::Num(b)) => a == b,
        _ => false,
    }
}

/// JavaScript's `**`: `1 ** NaN` and `1 ** Infinity` are NaN, `x ** 0` is 1 for every x including NaN.
fn pow(x: f64, y: f64) -> f64 {
    if y == 0.0 {
        1.0
    } else if (x == 1.0 || x == -1.0) && y.is_infinite() {
        f64::NAN
    } else {
        x.powf(y)
    }
}

/// An exact 64-bit integer from `x`: error for NaN, infinity and anything outside `i64`.
fn int64(x: f64, what: &str) -> Result<i64, String> {
    let t = x.trunc();
    if !t.is_finite() || t.abs() >= 9_223_372_036_854_775_808.0 {
        return Err(format!("{what}: {x} is not a 64-bit integer"));
    }
    Ok(t as i64)
}

/// Round half away from zero to `digits` decimals (the function `round` of the spec).
pub fn round_to(x: f64, digits: f64) -> Result<f64, String> {
    if !(0.0..=15.0).contains(&digits) || digits.fract() != 0.0 {
        return Err(format!("round: digits must be an integer from 0 to 15 (got {digits})"));
    }
    let p = 10f64.powi(digits as i32);
    let r = x.signum() * (x.abs() * p).round() / p;
    // `signum` of zero is 1 and of NaN is NaN: keep 0 and NaN as they are
    Ok(if x == 0.0 || x.is_nan() { x } else { r })
}

fn call(f: Func, a: &[Dv]) -> Result<Dv, String> {
    let n = |i: usize| a[i].num();
    let kept = || a.iter().map(|d| d.num()).filter(|x| !x.is_nan());
    Ok(Dv::Num(match f {
        Func::Avg => {
            let v: Vec<f64> = kept().collect();
            if v.is_empty() {
                return Err("avg: no value to average".into());
            }
            v.iter().sum::<f64>() / v.len() as f64
        }
        Func::Min => kept().reduce(f64::min).ok_or("min: no value")?,
        Func::Max => kept().reduce(f64::max).ok_or("max: no value")?,
        Func::Sum => kept().sum(),
        Func::Count => a.iter().filter(|d| d.truthy()).count() as f64,
        Func::Abs => n(0).abs(),
        Func::Sign => {
            let x = n(0);
            if x == 0.0 || x.is_nan() {
                x
            } else {
                x.signum()
            }
        }
        Func::Sqrt => n(0).sqrt(),
        Func::Pow => pow(n(0), n(1)),
        Func::Exp => n(0).exp(),
        Func::Ln => n(0).ln(),
        Func::Log10 => n(0).log10(),
        Func::Round => round_to(n(0), if a.len() > 1 { n(1) } else { 0.0 })?,
        Func::Floor => n(0).floor(),
        Func::Ceil => n(0).ceil(),
        Func::Trunc => n(0).trunc(),
        Func::Clamp => {
            let (x, lo, hi) = (n(0), n(1), n(2));
            if lo > hi {
                return Err(format!("clamp: the lower limit {lo} is above the upper limit {hi}"));
            }
            if x.is_nan() {
                x
            } else {
                x.max(lo).min(hi)
            }
        }
        Func::Scale => {
            let (x, il, ih, ol, oh) = (n(0), n(1), n(2), n(3), n(4));
            if il == ih {
                return Err("scale: the input range is empty".into());
            }
            ol + (x - il) * (oh - ol) / (ih - il)
        }
        Func::Bit => {
            let (x, k) = (int64(n(0), "bit")?, int64(n(1), "bit")?);
            if !(0..=63).contains(&k) {
                return Err(format!("bit: the bit number {k} is outside 0 to 63"));
            }
            return Ok(Dv::Bool((x as u64 >> k) & 1 == 1));
        }
        Func::Bits => {
            let (x, lo, w) = (int64(n(0), "bits")?, int64(n(1), "bits")?, int64(n(2), "bits")?);
            if !(0..=63).contains(&lo) || !(1..=64).contains(&w) || lo + w > 64 {
                return Err(format!("bits: bits {lo}..{} are outside 0 to 63", lo + w - 1));
            }
            let mask = if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
            ((x as u64 >> lo) & mask) as f64
        }
        Func::Between => return Ok(Dv::Bool(n(1) <= n(0) && n(0) <= n(2))),
        Func::Good => return Ok(Dv::Bool(!n(0).is_nan())),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    fn run(src: &str, inputs: &[(&str, f64)]) -> Result<f64, String> {
        let n: Vec<String> = inputs.iter().map(|(k, _)| k.to_string()).collect();
        let vals: Vec<Dv> = inputs.iter().map(|(_, v)| Dv::Num(*v)).collect();
        compile(src, &n).expect("plain").eval(&vals).map(Dv::num)
    }

    #[test]
    fn arithmetic_precedence_and_associativity() {
        assert_eq!(run("1 + 2 * 3", &[]).unwrap(), 7.0);
        assert_eq!(run("(1 + 2) * 3", &[]).unwrap(), 9.0);
        assert_eq!(run("10 - 4 - 3", &[]).unwrap(), 3.0);
        assert_eq!(run("2 ** 3 ** 2", &[]).unwrap(), 512.0, "right associative");
        assert_eq!(run("2 ** -1", &[]).unwrap(), 0.5);
        assert_eq!(run("-3 % 2", &[]).unwrap(), -1.0, "the sign of the dividend, as JavaScript");
        assert_eq!(run("a + b * 2", &[("a", 1.0), ("b", 4.0)]).unwrap(), 9.0);
        assert_eq!(run("0x1F + 1e1 + .5", &[]).unwrap(), 41.5);
        assert_eq!(run("1 / 0", &[]).unwrap(), f64::INFINITY);
        assert!(run("0 / 0", &[]).unwrap().is_nan());
    }

    #[test]
    fn comparison_logic_and_conditional() {
        assert_eq!(run("a > 5 ? a * 2 : 0", &[("a", 6.0)]).unwrap(), 12.0);
        assert_eq!(run("a > 5 ? a * 2 : 0", &[("a", 5.0)]).unwrap(), 0.0);
        assert_eq!(run("a > 5 ? 1 : a > 2 ? 2 : 3", &[("a", 3.0)]).unwrap(), 2.0, "nested, right associative");
        assert_eq!(run("a && b", &[("a", 0.0), ("b", 7.0)]).unwrap(), 0.0, "the operand, as JavaScript");
        assert_eq!(run("a || b", &[("a", 0.0), ("b", 7.0)]).unwrap(), 7.0);
        assert_eq!(run("!a", &[("a", 0.0)]).unwrap(), 1.0);
        assert_eq!(run("1 == true", &[]).unwrap(), 1.0, "loose equality of a number and a boolean");
        assert_eq!(run("1 === true", &[]).unwrap(), 0.0);
        assert_eq!(run("a == a", &[("a", f64::NAN)]).unwrap(), 0.0);
        assert_eq!(run("true + true", &[]).unwrap(), 2.0);
    }

    #[test]
    fn aggregates() {
        assert_eq!(run("avg(a, b, c)", &[("a", 1.0), ("b", 2.0), ("c", 6.0)]).unwrap(), 3.0);
        assert_eq!(run("min(a, b)", &[("a", 4.0), ("b", -1.0)]).unwrap(), -1.0);
        assert_eq!(run("max(a, b, 9)", &[("a", 4.0), ("b", -1.0)]).unwrap(), 9.0);
        assert_eq!(run("sum(a, b, c)", &[("a", 1.0), ("b", 2.0), ("c", 3.0)]).unwrap(), 6.0);
        assert_eq!(run("sum()", &[]).unwrap(), 0.0);
        assert_eq!(run("count(a, b, c)", &[("a", 1.0), ("b", 0.0), ("c", 5.0)]).unwrap(), 2.0);
        // NaN (a missing value) is skipped by the aggregates
        assert_eq!(run("avg(a, b)", &[("a", f64::NAN), ("b", 8.0)]).unwrap(), 8.0);
        assert_eq!(run("sum(a, b)", &[("a", f64::NAN), ("b", 8.0)]).unwrap(), 8.0);
        assert!(run("avg(a)", &[("a", f64::NAN)]).unwrap_err().contains("no value"));
        assert!(run("min(a)", &[("a", f64::NAN)]).is_err());
    }

    #[test]
    fn numeric_functions() {
        assert_eq!(run("abs(-2.5)", &[]).unwrap(), 2.5);
        assert_eq!(run("sign(-9)", &[]).unwrap(), -1.0);
        assert_eq!(run("sqrt(16)", &[]).unwrap(), 4.0);
        assert_eq!(run("pow(2, 10)", &[]).unwrap(), 1024.0);
        assert_eq!(run("round(2.5)", &[]).unwrap(), 3.0);
        assert_eq!(run("round(-2.5)", &[]).unwrap(), -3.0, "half away from zero");
        assert_eq!(run("round(2.71828, 2)", &[]).unwrap(), 2.72);
        assert_eq!(run("floor(-1.5)", &[]).unwrap(), -2.0);
        assert_eq!(run("ceil(1.2)", &[]).unwrap(), 2.0);
        assert_eq!(run("trunc(-1.9)", &[]).unwrap(), -1.0);
        assert_eq!(run("clamp(15, 0, 10)", &[]).unwrap(), 10.0);
        assert_eq!(run("clamp(-5, 0, 10)", &[]).unwrap(), 0.0);
        assert!(run("clamp(1, 10, 0)", &[]).unwrap_err().contains("above the upper"));
        assert_eq!(run("scale(a, 0, 100, 4, 20)", &[("a", 50.0)]).unwrap(), 12.0);
        assert_eq!(run("scale(a, 4, 20, 0, 100)", &[("a", 20.0)]).unwrap(), 100.0);
        assert!(run("scale(1, 5, 5, 0, 1)", &[]).unwrap_err().contains("empty"));
        assert_eq!(run("between(5, 1, 5)", &[]).unwrap(), 1.0);
        assert_eq!(run("between(6, 1, 5)", &[]).unwrap(), 0.0);
        assert!(run("round(1, 16)", &[]).is_err());
    }

    #[test]
    fn bit_extraction() {
        assert_eq!(run("bit(5, 0)", &[]).unwrap(), 1.0);
        assert_eq!(run("bit(5, 1)", &[]).unwrap(), 0.0);
        assert_eq!(run("bit(5, 2)", &[]).unwrap(), 1.0);
        assert_eq!(run("bit(-1, 63)", &[]).unwrap(), 1.0, "two's complement");
        assert_eq!(run("bits(0xABCD, 4, 8)", &[]).unwrap(), f64::from(0xBCu8));
        assert_eq!(run("bits(255, 0, 64)", &[]).unwrap(), 255.0);
        assert!(run("bit(1, 64)", &[]).unwrap_err().contains("outside 0 to 63"));
        assert!(run("bit(a, 1)", &[("a", f64::NAN)]).unwrap_err().contains("not a 64-bit integer"));
        assert!(run("bit(1e30, 1)", &[]).is_err());
        assert!(run("bits(1, 60, 8)", &[]).is_err());
        assert!(run("bits(1, 0, 0)", &[]).is_err());
    }

    #[test]
    fn good_asks_whether_the_input_has_a_value() {
        let n = names(&["a"]);
        let e = compile("good(a) ? a : -1", &n).unwrap();
        assert_eq!(e.eval(&[Dv::Num(5.0)]).unwrap(), Dv::Num(5.0));
        assert_eq!(e.eval(&[Dv::Num(f64::NAN)]).unwrap(), Dv::Num(-1.0));
        assert!(compile("good(a + 1)", &n).is_none(), "good takes an input name");
    }

    #[test]
    fn what_is_not_plain_goes_to_the_script_engine() {
        let n = names(&["a", "b"]);
        for src in [
            "a & b",
            "a | b",
            "~a",
            "a << 1",
            "Math.max(a, b)",
            "a ?? b",
            "a?.b",
            "'x'",
            "a => a",
            "a[0]",
            "foo(a)",
            "unknown + 1",
            "avg()",
            "round(1, 2, 3)",
            "a +",
            "(a",
            "a b",
            "-a ** 2",
            "1_000",
            "a // c",
            "a /* c */",
            "a += 1",
            "",
            "   ",
            "bit(a)",
        ] {
            assert!(compile(src, &n).is_none(), "{src:?} must not be plain");
        }
        // and the plain ones next to them
        for src in ["a + b", "(-a) ** 2", "a ** -b", "  a\n+\tb  ", "true && !false", "1e3", "0XFF"] {
            assert!(compile(src, &n).is_some(), "{src:?} must be plain");
        }
    }

    #[test]
    fn deep_nesting_does_not_overflow_the_stack() {
        let n = names(&["a"]);
        let deep = format!("{}a{}", "(".repeat(200), ")".repeat(200));
        assert!(compile(&deep, &n).is_none());
        let ok = format!("{}a{}", "(".repeat(20), ")".repeat(20));
        assert!(compile(&ok, &n).is_some());
    }

    #[test]
    fn js_pow_edge_cases() {
        assert_eq!(run("1 ** 0", &[]).unwrap(), 1.0);
        assert_eq!(run("a ** 0", &[("a", f64::NAN)]).unwrap(), 1.0);
        assert!(run("a ** b", &[("a", 1.0), ("b", f64::INFINITY)]).unwrap().is_nan());
    }

    #[test]
    fn plain_evaluation_is_fast() {
        // a smoke check of the "a few microseconds" claim; the measurement is in D-262
        let n = names(&["a", "b"]);
        let e = compile("a > 0 ? (a + b) * 2 : avg(a, b)", &n).unwrap();
        let v = [Dv::Num(3.0), Dv::Num(4.0)];
        let t = std::time::Instant::now();
        for _ in 0..100_000 {
            std::hint::black_box(e.eval(std::hint::black_box(&v)).unwrap());
        }
        assert!(t.elapsed() < std::time::Duration::from_secs(2), "{:?} for 100k evaluations", t.elapsed());
    }
}
