//! A small, strict calculation language. The AI writes the working, the app does the arithmetic.
//!
//! ```text
//! V = 12; R = 470        # statements are split by ";" or new lines
//! I = V / R              # every name is defined once, then reused
//! P = V * I
//! ```
//!
//! Strict on purpose: multiplication is always written `*`, unknown names are errors, names cannot
//! be redefined, and a result that is not a finite number is an error. Nothing is guessed.
//! Variables live in [`Env`] for the whole lesson, so later steps use earlier answers, and text
//! quotes them as `{=I}` or `{=I:3}` (3 significant figures).

use std::collections::HashMap;

const MAX_ITEMS: usize = 10_000;
const MAX_DIM: usize = 20;
const MAX_WORK: u64 = 2_000_000;
const MAX_DEPTH: usize = 64;
const MAX_INT: f64 = 9_007_199_254_740_992.0; // 2^53: integers are exact up to here

type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct C {
    pub re: f64,
    pub im: f64,
}

impl C {
    fn real(re: f64) -> C {
        C { re, im: 0.0 }
    }
    fn add(self, o: C) -> C {
        C { re: self.re + o.re, im: self.im + o.im }
    }
    fn sub(self, o: C) -> C {
        C { re: self.re - o.re, im: self.im - o.im }
    }
    fn mul(self, o: C) -> C {
        C { re: self.re * o.re - self.im * o.im, im: self.re * o.im + self.im * o.re }
    }
    fn div(self, o: C) -> R<C> {
        let d = o.re * o.re + o.im * o.im;
        if d == 0.0 {
            return Err("division by zero".into());
        }
        Ok(C { re: (self.re * o.re + self.im * o.im) / d, im: (self.im * o.re - self.re * o.im) / d })
    }
    fn abs(self) -> f64 {
        self.re.hypot(self.im)
    }
    fn arg(self) -> f64 {
        self.im.atan2(self.re)
    }
    fn exp(self) -> C {
        let m = self.re.exp();
        C { re: m * self.im.cos(), im: m * self.im.sin() }.tidy()
    }
    fn ln(self) -> R<C> {
        if self.abs() == 0.0 {
            return Err("logarithm of zero".into());
        }
        Ok(C { re: self.abs().ln(), im: self.arg() })
    }
    /// Drop rounding noise such as the 1e-16 imaginary part of exp(j*pi).
    fn tidy(mut self) -> C {
        let scale = self.abs().max(1.0) * 1e-12;
        if self.im.abs() < scale {
            self.im = 0.0;
        }
        if self.re.abs() < scale && self.im != 0.0 {
            self.re = 0.0;
        }
        self
    }
    fn pow(self, e: C) -> R<C> {
        if self.im == 0.0 && e.im == 0.0 && (self.re >= 0.0 || e.re.fract() == 0.0) {
            if self.re == 0.0 && e.re < 0.0 {
                return Err("division by zero".into());
            }
            return Ok(C::real(self.re.powf(e.re)));
        }
        if e.im == 0.0 && e.re.fract() == 0.0 && e.re.abs() <= 64.0 {
            let mut out = C::real(1.0);
            for _ in 0..e.re.abs() as u32 {
                out = out.mul(self);
            }
            return if e.re < 0.0 { C::real(1.0).div(out) } else { Ok(out.tidy()) };
        }
        if self.abs() == 0.0 {
            return Ok(C::real(0.0));
        }
        Ok(e.mul(self.ln()?).exp())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Num(C),
    Bool(bool),
    List(Vec<Value>),
}

impl Value {
    fn num(x: f64) -> Value {
        Value::Num(C::real(x))
    }
    fn c(&self) -> R<C> {
        match self {
            Value::Num(c) => Ok(*c),
            _ => Err("expected a number".into()),
        }
    }
    fn real(&self) -> R<f64> {
        let c = self.c()?;
        if c.im != 0.0 {
            return Err("expected a real number, got a complex one".into());
        }
        Ok(c.re)
    }
    fn int(&self) -> R<i64> {
        let x = self.real()?;
        if x.fract() != 0.0 || x.abs() > MAX_INT {
            return Err(format!("expected a whole number, got {x}"));
        }
        Ok(x as i64)
    }
    fn truth(&self) -> R<bool> {
        match self {
            Value::Bool(b) => Ok(*b),
            _ => Err("expected a true/false condition".into()),
        }
    }
    fn list(&self) -> R<&[Value]> {
        match self {
            Value::List(v) => Ok(v),
            _ => Err("expected a list".into()),
        }
    }
    fn reals(&self) -> R<Vec<f64>> {
        self.list()?.iter().map(Value::real).collect()
    }
    fn is_matrix(&self) -> bool {
        matches!(self, Value::List(v) if !v.is_empty() && v.iter().all(|r| matches!(r, Value::List(_))))
    }
    fn matrix(&self) -> R<Vec<Vec<C>>> {
        let rows: Vec<Vec<C>> = self.list()?.iter().map(|r| r.list()?.iter().map(Value::c).collect()).collect::<R<_>>()?;
        let n = rows.first().map_or(0, Vec::len);
        if n == 0 || rows.len() > MAX_DIM || n > MAX_DIM || rows.iter().any(|r| r.len() != n) {
            return Err(format!("expected a rectangular matrix of at most {MAX_DIM} x {MAX_DIM}"));
        }
        Ok(rows)
    }
    fn check(self) -> R<Value> {
        match &self {
            Value::Num(c) if !c.re.is_finite() || !c.im.is_finite() => Err("the result is not a finite number".into()),
            _ => Ok(self),
        }
    }

    /// `sig` = significant figures. Whole numbers are written in full.
    pub fn show(&self, sig: usize) -> String {
        match self {
            Value::Bool(b) => b.to_string(),
            Value::List(v) if self.is_matrix() => {
                let rows: Vec<String> = v.iter().map(|r| r.list().map(|r| r.iter().map(|x| x.show(sig)).collect::<Vec<_>>().join(", ")).unwrap_or_default()).collect();
                format!("[{}]", rows.join("; "))
            }
            Value::List(v) => {
                let mut items: Vec<String> = v.iter().take(12).map(|x| x.show(sig)).collect();
                if v.len() > 12 {
                    items.push("…".into());
                }
                format!("[{}]", items.join(", "))
            }
            Value::Num(c) if c.im == 0.0 => fmt(c.re, sig),
            Value::Num(c) if c.re == 0.0 => format!("{}j", fmt(c.im, sig)),
            Value::Num(c) => format!("{} {} {}j", fmt(c.re, sig), if c.im < 0.0 { "−" } else { "+" }, fmt(c.im.abs(), sig)),
        }
    }
}

fn fmt(x: f64, sig: usize) -> String {
    if x == 0.0 {
        return "0".into();
    }
    if x.fract() == 0.0 && x.abs() < 1e15 {
        return format!("{x:.0}").replace('-', "−");
    }
    let sig = sig.clamp(1, 15);
    let sci = format!("{:.*e}", sig - 1, x);
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let trim = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() };
    let out = if !(-4..12).contains(&exp) {
        format!("{}×10^{exp}", trim(mantissa))
    } else {
        let decimals = (sig as i32 - 1 - exp).max(0) as usize;
        let rounded: f64 = sci.parse().unwrap_or(x);
        trim(&format!("{rounded:.decimals$}"))
    };
    out.replace('-', "−")
}

// ------------------------------------------------------------------ lexer

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Id(String),
    Sym(&'static str),
}

fn lex(src: &str) -> R<Vec<Tok>> {
    let cs: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || (c == '.' && cs.get(i + 1).is_some_and(char::is_ascii_digit)) {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_digit() || cs[i] == '.') {
                i += 1;
            }
            if i < cs.len() && matches!(cs[i], 'e' | 'E') {
                let mut j = i + 1;
                if j < cs.len() && matches!(cs[j], '+' | '-') {
                    j += 1;
                }
                if j < cs.len() && cs[j].is_ascii_digit() {
                    while j < cs.len() && cs[j].is_ascii_digit() {
                        j += 1;
                    }
                    i = j;
                }
            }
            let t: String = cs[start..i].iter().collect();
            out.push(Tok::Num(t.parse().map_err(|_| format!("bad number \"{t}\""))?));
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == '_') {
                i += 1;
            }
            out.push(Tok::Id(cs[start..i].iter().collect()));
        } else {
            let two: String = cs[i..(i + 2).min(cs.len())].iter().collect();
            let sym = ["==", "!=", "<=", ">="]
                .into_iter()
                .find(|s| *s == two)
                .or_else(|| ["+", "-", "*", "/", "^", "%", "!", "(", ")", "[", "]", ",", "=", "<", ">"].into_iter().find(|s| s.starts_with(c)))
                .ok_or_else(|| format!("unexpected character '{c}'"))?;
            i += sym.len();
            out.push(Tok::Sym(sym));
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ parser

#[derive(Clone, Debug)]
enum Node {
    Lit(f64),
    Var(String),
    List(Vec<Node>),
    Neg(Box<Node>),
    Not(Box<Node>),
    Fact(Box<Node>),
    Bin(&'static str, Box<Node>, Box<Node>),
    Call(String, Vec<Node>),
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn eat(&mut self, s: &str) -> bool {
        let hit = match self.toks.get(self.pos) {
            Some(Tok::Sym(t)) => *t == s,
            Some(Tok::Id(t)) => t == s,
            _ => false,
        };
        self.pos += hit as usize;
        hit
    }
    fn expect(&mut self, s: &str) -> R<()> {
        if self.eat(s) {
            Ok(())
        } else {
            Err(format!("expected \"{s}\""))
        }
    }
    /// Binary operators from loosest to tightest.
    fn expr(&mut self, level: usize) -> R<Node> {
        const LEVELS: [&[&str]; 5] = [&["or"], &["and"], &["==", "!=", "<=", ">=", "<", ">"], &["+", "-"], &["*", "/", "%"]];
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut left = self.expr(level + 1)?;
        let mut count = 0;
        while let Some(&op) = LEVELS[level].iter().find(|op| self.eat(op)) {
            count += 1;
            if count > 500 {
                return Err("expression is too long".into());
            }
            left = Node::Bin(op, Box::new(left), Box::new(self.expr(level + 1)?));
        }
        Ok(left)
    }
    fn unary(&mut self) -> R<Node> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("expression is nested too deeply".into());
        }
        let node = if self.eat("-") {
            Node::Neg(Box::new(self.unary()?))
        } else if self.eat("not") {
            Node::Not(Box::new(self.unary()?))
        } else {
            // power binds tighter than a leading minus: -2^2 = -4; it is right associative
            let mut base = self.atom()?;
            while self.eat("!") {
                base = Node::Fact(Box::new(base));
            }
            if self.eat("^") {
                Node::Bin("^", Box::new(base), Box::new(self.unary()?))
            } else {
                base
            }
        };
        self.depth -= 1;
        Ok(node)
    }
    fn items(&mut self, close: &str) -> R<Vec<Node>> {
        let mut v = Vec::new();
        if self.eat(close) {
            return Ok(v);
        }
        loop {
            v.push(self.expr(0)?);
            if self.eat(close) {
                return Ok(v);
            }
            self.expect(",")?;
            if v.len() >= MAX_ITEMS {
                return Err("list is too long".into());
            }
        }
    }
    fn atom(&mut self) -> R<Node> {
        let tok = self.toks.get(self.pos).cloned().ok_or("the expression ends too early")?;
        self.pos += 1;
        match tok {
            Tok::Num(n) => Ok(Node::Lit(n)),
            Tok::Id(name) if self.eat("(") => Ok(Node::Call(name, self.items(")")?)),
            Tok::Id(name) => Ok(Node::Var(name)),
            Tok::Sym("(") => {
                let inner = self.expr(0)?;
                self.expect(")")?;
                Ok(inner)
            }
            Tok::Sym("[") => Ok(Node::List(self.items("]")?)),
            Tok::Sym(s) => Err(format!("unexpected \"{s}\"")),
        }
    }
}

// ------------------------------------------------------------------ evaluation

fn constant(name: &str) -> Option<C> {
    let x = match name {
        "i" | "j" => return Some(C { re: 0.0, im: 1.0 }),
        "pi" => std::f64::consts::PI,
        "tau" => std::f64::consts::TAU,
        "e" => std::f64::consts::E,
        "g0" => 9.80665,               // m/s^2
        "c0" => 299_792_458.0,         // m/s
        "h_planck" => 6.626_070_15e-34, // J s
        "k_B" => 1.380_649e-23,        // J/K
        "q_e" => 1.602_176_634e-19,    // C
        "N_A" => 6.022_140_76e23,      // 1/mol
        "R_gas" => 8.314_462_618,      // J/(mol K)
        "G_newton" => 6.674_30e-11,    // N m^2/kg^2
        "eps0" => 8.854_187_8128e-12,  // F/m
        "mu0" => 1.256_637_062_12e-6,  // H/m
        _ => return None,
    };
    Some(C::real(x))
}

/// Variables of a lesson plus the seeded random number generator.
#[derive(Default)]
pub struct Env {
    vars: HashMap<String, Value>,
    order: Vec<String>,
    rng: u64,
    work: u64,
}

/// One executed statement.
#[derive(Debug)]
pub struct Line {
    pub name: String,
    pub source: String,
    pub value: Value,
}

impl Env {
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.vars.get(name)
    }

    pub fn names(&self) -> &[String] {
        &self.order
    }

    pub fn seed(&mut self, seed: u64) {
        self.rng = seed;
    }

    /// Run a program. Stops at the first failing statement; earlier ones stay defined.
    pub fn run(&mut self, code: &str) -> (Vec<Line>, Option<String>) {
        let mut lines = Vec::new();
        if code.len() > 4000 {
            return (lines, Some("the program is too long".into()));
        }
        self.work = 0;
        for stmt in code.lines().flat_map(|l| l.split('#').next().unwrap_or("").split(';')).map(str::trim).filter(|s| !s.is_empty()) {
            match self.statement(stmt) {
                Ok(line) => lines.push(line),
                Err(e) => return (lines, Some(format!("\"{stmt}\": {e}"))),
            }
        }
        (lines, None)
    }

    fn statement(&mut self, stmt: &str) -> R<Line> {
        let toks = lex(stmt)?;
        let (Some(Tok::Id(name)), Some(Tok::Sym("="))) = (toks.first(), toks.get(1)) else {
            return Err("every statement must look like name = expression".into());
        };
        let name = name.clone();
        if constant(&name).is_some() || matches!(name.as_str(), "and" | "or" | "not") {
            return Err(format!("\"{name}\" is a reserved name"));
        }
        if self.vars.contains_key(&name) {
            return Err(format!("\"{name}\" is already defined; use a new name"));
        }
        let mut p = Parser { toks, pos: 2, depth: 0 };
        let node = p.expr(0)?;
        if p.pos < p.toks.len() {
            return Err("unexpected text after the expression (write multiplication as *)".into());
        }
        let value = self.eval(&node, &mut Vec::new())?;
        self.vars.insert(name.clone(), value.clone());
        self.order.push(name.clone());
        let source = stmt.split_once('=').map_or("", |(_, r)| r.trim()).to_string();
        Ok(Line { name, source, value })
    }

    fn next_random(&mut self) -> u64 {
        // SplitMix64: the same seed always gives the same lesson. Not for passwords or keys.
        self.rng = self.rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn charge(&mut self, n: u64) -> R<()> {
        self.work += n;
        if self.work > MAX_WORK {
            return Err("the calculation is too large".into());
        }
        Ok(())
    }

    fn eval(&mut self, n: &Node, locals: &mut Vec<(String, C)>) -> R<Value> {
        self.charge(1)?;
        match n {
            Node::Lit(x) => Value::num(*x).check(),
            Node::Var(name) => {
                if let Some((_, v)) = locals.iter().rev().find(|(n, _)| n == name) {
                    Ok(Value::Num(*v))
                } else if let Some(v) = self.vars.get(name) {
                    let v = v.clone();
                    if let Value::List(l) = &v {
                        self.charge(l.len() as u64)?;
                    }
                    Ok(v)
                } else {
                    constant(name).map(Value::Num).ok_or_else(|| format!("\"{name}\" is not defined"))
                }
            }
            Node::List(items) => {
                let v = items.iter().map(|i| self.eval(i, locals)).collect::<R<Vec<_>>>()?;
                Ok(Value::List(v))
            }
            Node::Neg(a) => {
                let a = self.eval(a, locals)?;
                binary("*", &Value::num(-1.0), &a)
            }
            Node::Not(a) => Ok(Value::Bool(!self.eval(a, locals)?.truth()?)),
            Node::Fact(a) => {
                let k = self.eval(a, locals)?.int()?;
                if !(0..=170).contains(&k) {
                    return Err("factorial needs a whole number from 0 to 170".into());
                }
                Ok(Value::num((1..=k).map(|i| i as f64).product()))
            }
            Node::Bin(op, a, b) => {
                let a = self.eval(a, locals)?;
                let b = self.eval(b, locals)?;
                if let (Value::List(x), Value::List(y)) = (&a, &b) {
                    self.charge((x.len() * y.len()) as u64)?;
                }
                binary(op, &a, &b)
            }
            Node::Call(f, args) => self.call(f, args, locals)?.check(),
        }
    }

    /// Value of `body` with `var` set to `x`.
    fn at(&mut self, body: &Node, var: &str, x: f64, locals: &mut Vec<(String, C)>) -> R<C> {
        locals.push((var.to_string(), C::real(x)));
        let out = self.eval(body, locals).and_then(|v| v.c());
        locals.pop();
        out
    }

    fn real_at(&mut self, body: &Node, var: &str, x: f64, locals: &mut Vec<(String, C)>) -> R<f64> {
        Value::Num(self.at(body, var, x, locals)?).check()?.real()
    }

    fn call(&mut self, f: &str, args: &[Node], locals: &mut Vec<(String, C)>) -> R<Value> {
        let arity = |n: usize| if args.len() == n { Ok(()) } else { Err(format!("{f} needs {n} argument(s), got {}", args.len())) };
        let var_name = |n: &Node| match n {
            Node::Var(v) => Ok(v.clone()),
            _ => Err(format!("{f} needs a variable name here")),
        };
        // forms that bind a variable or choose a branch must not evaluate their arguments early
        match f {
            "if" => {
                arity(3)?;
                let pick = if self.eval(&args[0], locals)?.truth()? { 1 } else { 2 };
                return self.eval(&args[pick], locals);
            }
            // sum(k, 1, 10, k^2)
            "sumof" | "prodof" => {
                arity(4)?;
                let var = var_name(&args[0])?;
                let (a, b) = (self.eval(&args[1], locals)?.int()?, self.eval(&args[2], locals)?.int()?);
                if b.saturating_sub(a) >= MAX_ITEMS as i64 {
                    return Err("too many terms".into());
                }
                let mut acc = C::real(if f == "sumof" { 0.0 } else { 1.0 });
                for k in a..=b {
                    let term = self.at(&args[3], &var, k as f64, locals)?;
                    acc = if f == "sumof" { acc.add(term) } else { acc.mul(term) };
                }
                return Ok(Value::Num(acc));
            }
            // solve(x^2 - 2, x, 0, 2): a root of the expression between the limits
            "solve" => {
                arity(4)?;
                let var = var_name(&args[1])?;
                let (mut a, mut b) = (self.eval(&args[2], locals)?.real()?, self.eval(&args[3], locals)?.real()?);
                let mut fa = self.real_at(&args[0], &var, a, locals)?;
                let fb = self.real_at(&args[0], &var, b, locals)?;
                if fa == 0.0 {
                    return Ok(Value::num(a));
                }
                if fb == 0.0 {
                    return Ok(Value::num(b));
                }
                if fa.signum() == fb.signum() {
                    return Err("solve needs limits where the expression changes sign".into());
                }
                let start = fa.abs().max(fb.abs());
                for _ in 0..100 {
                    let m = (a + b) / 2.0;
                    let fm = self.real_at(&args[0], &var, m, locals)?;
                    if fm == 0.0 {
                        return Ok(Value::num(m));
                    }
                    if fm.signum() == fa.signum() {
                        (a, fa) = (m, fm);
                    } else {
                        b = m;
                    }
                }
                let root = (a + b) / 2.0;
                // a sign change at a jump (such as 1/x at 0) is not a root
                if self.real_at(&args[0], &var, root, locals)?.abs() > 1e-6 * start.max(1.0) {
                    return Err("no root there: the expression jumps across zero".into());
                }
                return Ok(Value::num(root));
            }
            // integrate(x^2, x, 0, 1)
            "integrate" => {
                arity(4)?;
                let var = var_name(&args[1])?;
                let (a, b) = (self.eval(&args[2], locals)?.real()?, self.eval(&args[3], locals)?.real()?);
                let mut previous = None;
                for n in [512u32, 1024, 2048, 4096, 8192] {
                    let h = (b - a) / n as f64;
                    let mut s = C::real(0.0);
                    for k in 0..=n {
                        let w = if k == 0 || k == n { 1.0 } else if k % 2 == 1 { 4.0 } else { 2.0 };
                        let v = self.at(&args[0], &var, a + h * k as f64, locals)?;
                        s = s.add(v.mul(C::real(w)));
                    }
                    let s = s.mul(C::real(h / 3.0));
                    if previous.is_some_and(|p: C| s.sub(p).abs() <= 1e-7 * s.abs().max(1.0)) {
                        return Ok(Value::Num(s));
                    }
                    previous = Some(s);
                }
                return Err("the integral did not converge".into());
            }
            // deriv(x^2, x, 3)
            "deriv" => {
                arity(3)?;
                let var = var_name(&args[1])?;
                let x = self.eval(&args[2], locals)?.real()?;
                let h = 1e-5 * x.abs().max(1.0);
                let hi = self.at(&args[0], &var, x + h, locals)?;
                let lo = self.at(&args[0], &var, x - h, locals)?;
                return Ok(Value::Num(hi.sub(lo).div(C::real(2.0 * h))?));
            }
            _ => {}
        }

        let a = args.iter().map(|n| self.eval(n, locals)).collect::<R<Vec<_>>>()?;
        let num = |x: f64| Ok(Value::num(x));
        let cplx = |c: C| Ok(Value::Num(c.tidy()));
        match f {
            "sqrt" | "cbrt" | "exp" | "ln" | "log10" | "log2" | "abs" | "arg" | "conj" | "re" | "im" => {
                arity(1)?;
                let z = a[0].c()?;
                match f {
                    "sqrt" if z.im == 0.0 && z.re >= 0.0 => num(z.re.sqrt()),
                    "sqrt" if z.im == 0.0 => cplx(C { re: 0.0, im: (-z.re).sqrt() }),
                    "sqrt" => cplx(z.pow(C::real(0.5))?),
                    "cbrt" => num(a[0].real()?.cbrt()),
                    "exp" => cplx(z.exp()),
                    "ln" => cplx(z.ln()?),
                    "log10" => cplx(z.ln()?.div(C::real(std::f64::consts::LN_10))?),
                    "log2" => cplx(z.ln()?.div(C::real(std::f64::consts::LN_2))?),
                    "abs" => num(z.abs()),
                    "arg" => num(z.arg()),
                    "conj" => cplx(C { re: z.re, im: -z.im }),
                    "re" => num(z.re),
                    _ => num(z.im),
                }
            }
            // angles are radians; use rad(30) for degrees
            "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sinh" | "cosh" | "tanh" | "rad" | "deg" | "floor" | "ceil" | "sign" => {
                arity(1)?;
                let x = a[0].real()?;
                if matches!(f, "asin" | "acos") && x.abs() > 1.0 {
                    return Err(format!("{f} needs a value from -1 to 1"));
                }
                let y = match f {
                    "sin" => x.sin(),
                    "cos" => x.cos(),
                    "tan" => x.tan(),
                    "asin" => x.asin(),
                    "acos" => x.acos(),
                    "atan" => x.atan(),
                    "sinh" => x.sinh(),
                    "cosh" => x.cosh(),
                    "tanh" => x.tanh(),
                    "rad" => x.to_radians(),
                    "deg" => x.to_degrees(),
                    "floor" => x.floor(),
                    "ceil" => x.ceil(),
                    _ => if x == 0.0 { 0.0 } else { x.signum() },
                };
                if y.abs() > 1e15 && f == "tan" {
                    return Err("tan is undefined at this angle".into());
                }
                num(if y.abs() < 1e-12 { 0.0 } else { y })
            }
            "atan2" => {
                arity(2)?;
                num(a[0].real()?.atan2(a[1].real()?))
            }
            "round" => {
                if a.len() == 1 {
                    return num(a[0].real()?.round());
                }
                arity(2)?;
                let k = 10f64.powi(a[1].int()?.clamp(0, 12) as i32);
                num((a[0].real()? * k).round() / k)
            }
            // lists and statistics
            "len" => {
                arity(1)?;
                num(a[0].list()?.len() as f64)
            }
            "at" => {
                arity(2)?;
                let k = a[1].int()?;
                a[0].list()?.get((k - 1).max(-1) as usize).cloned().ok_or_else(|| format!("there is no item {k} (items start at 1)"))
            }
            "min" | "max" | "sum" | "mean" | "median" | "var" | "stdev" => {
                let mut v = if a.len() == 1 { a[0].reals()? } else { a.iter().map(Value::real).collect::<R<_>>()? };
                if v.is_empty() {
                    return Err(format!("{f} of an empty list"));
                }
                let n = v.len() as f64;
                let mean = v.iter().sum::<f64>() / n;
                match f {
                    "min" => num(v.iter().copied().fold(f64::INFINITY, f64::min)),
                    "max" => num(v.iter().copied().fold(f64::NEG_INFINITY, f64::max)),
                    "sum" => num(v.iter().sum()),
                    "mean" => num(mean),
                    "median" => {
                        v.sort_by(f64::total_cmp);
                        num((v[(v.len() - 1) / 2] + v[v.len() / 2]) / 2.0)
                    }
                    _ if v.len() < 2 => Err(format!("{f} needs at least two values")),
                    // sample variance (divides by n - 1)
                    _ => {
                        let var = v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0);
                        num(if f == "var" { var } else { var.sqrt() })
                    }
                }
            }
            "linspace" => {
                arity(3)?;
                let (lo, hi, n) = (a[0].real()?, a[1].real()?, a[2].int()?);
                if !(2..=MAX_ITEMS as i64).contains(&n) {
                    return Err("linspace needs 2 to 10000 points".into());
                }
                self.charge(n as u64)?;
                Ok(Value::List((0..n).map(|k| Value::num(lo + (hi - lo) * k as f64 / (n - 1) as f64)).collect()))
            }
            // vectors and matrices
            "dot" => {
                arity(2)?;
                let (x, y) = (a[0].list()?, a[1].list()?);
                if x.len() != y.len() {
                    return Err("dot needs vectors of the same length".into());
                }
                let mut s = C::real(0.0);
                for (p, q) in x.iter().zip(y) {
                    s = s.add(p.c()?.mul(q.c()?));
                }
                cplx(s)
            }
            "cross" => {
                arity(2)?;
                let (x, y) = (a[0].reals()?, a[1].reals()?);
                if x.len() != 3 || y.len() != 3 {
                    return Err("cross needs two vectors of length 3".into());
                }
                Ok(Value::List(vec![Value::num(x[1] * y[2] - x[2] * y[1]), Value::num(x[2] * y[0] - x[0] * y[2]), Value::num(x[0] * y[1] - x[1] * y[0])]))
            }
            "transpose" => {
                arity(1)?;
                let m = a[0].matrix()?;
                Ok(Value::List((0..m[0].len()).map(|c| Value::List(m.iter().map(|r| Value::Num(r[c])).collect())).collect()))
            }
            "det" => {
                arity(1)?;
                let m = a[0].matrix()?;
                if m.len() != m[0].len() {
                    return Err("det needs a square matrix".into());
                }
                cplx(eliminate(m, Vec::new()).0)
            }
            "inv" | "linsolve" => {
                arity(if f == "inv" { 1 } else { 2 })?;
                let m = a[0].matrix()?;
                let n = m.len();
                if n != m[0].len() {
                    return Err(format!("{f} needs a square matrix"));
                }
                let rhs: Vec<Vec<C>> = if f == "inv" {
                    (0..n).map(|r| (0..n).map(|c| C::real((r == c) as u8 as f64)).collect()).collect()
                } else {
                    let b = a[1].list()?;
                    if b.len() != n {
                        return Err("linsolve: the right-hand side has the wrong length".into());
                    }
                    b.iter().map(|x| Ok(vec![x.c()?])).collect::<R<_>>()?
                };
                let (det, x) = eliminate(m, rhs);
                if det.abs() == 0.0 {
                    return Err("the matrix is singular: no unique solution".into());
                }
                Ok(Value::List(if f == "inv" {
                    x.into_iter().map(|r| Value::List(r.into_iter().map(|c| Value::Num(c.tidy())).collect())).collect()
                } else {
                    x.into_iter().map(|r| Value::Num(r[0].tidy())).collect()
                }))
            }
            // number theory
            "gcd" | "lcm" => {
                arity(2)?;
                let (x, y) = (a[0].int()?.unsigned_abs(), a[1].int()?.unsigned_abs());
                let (mut p, mut q) = (x, y);
                while q != 0 {
                    (p, q) = (q, p % q);
                }
                num(if f == "gcd" { p as f64 } else if p == 0 { 0.0 } else { (x / p) as f64 * y as f64 })
            }
            "nCr" | "nPr" => {
                arity(2)?;
                let (n, k) = (a[0].int()?, a[1].int()?);
                if k < 0 || k > n || n > 1000 {
                    return Err(format!("{f}(n, k) needs 0 <= k <= n <= 1000"));
                }
                let v: f64 = (0..k).fold(1.0, |acc, i| if f == "nCr" { acc * (n - i) as f64 / (i + 1) as f64 } else { acc * (n - i) as f64 });
                num(v.round())
            }
            "fib" => {
                arity(1)?;
                let n = a[0].int()?;
                if !(0..=78).contains(&n) {
                    return Err("fib(n) needs n from 0 to 78".into());
                }
                num((0..n).fold((0u64, 1u64), |(x, y), _| (y, x + y)).0 as f64)
            }
            "isprime" => {
                arity(1)?;
                let n = a[0].int()?;
                self.charge(prime_cost(n)?)?;
                Ok(Value::Bool(is_prime(n)))
            }
            "nextprime" => {
                arity(1)?;
                let mut n = a[0].int()?.max(1) + 1;
                loop {
                    self.charge(prime_cost(n)?)?;
                    if is_prime(n) {
                        return num(n as f64);
                    }
                    n += 1;
                }
            }
            "factors" => {
                arity(1)?;
                let mut n = a[0].int()?;
                if n < 2 {
                    return Err("factors needs a whole number of at least 2".into());
                }
                self.charge(prime_cost(n)?)?;
                let mut out = Vec::new();
                let mut d = 2;
                while d * d <= n {
                    while n % d == 0 {
                        out.push(Value::num(d as f64));
                        n /= d;
                    }
                    d += 1;
                }
                if n > 1 {
                    out.push(Value::num(n as f64));
                }
                Ok(Value::List(out))
            }
            // random numbers, repeatable through the "seed" of the calc op
            "rand" => {
                arity(0)?;
                num((self.next_random() >> 11) as f64 / MAX_INT)
            }
            "randint" | "randprime" => {
                arity(2)?;
                let (lo, hi) = (a[0].int()?, a[1].int()?);
                if lo > hi || lo.unsigned_abs() > 1 << 40 || hi.unsigned_abs() > 1 << 40 {
                    return Err(format!("{f}(low, high) needs low <= high"));
                }
                if f == "randint" {
                    return num((lo + (self.next_random() % (hi - lo + 1) as u64) as i64) as f64);
                }
                if hi - lo > 100_000 {
                    return Err("randprime: the range is too wide (at most 100000)".into());
                }
                let mut primes = Vec::new();
                for n in lo..=hi {
                    self.charge(if n % 2 == 0 { 1 } else { prime_cost(n)? / 16 + 1 })?;
                    if is_prime(n) {
                        primes.push(n);
                    }
                }
                if primes.is_empty() {
                    return Err("there is no prime in that range".into());
                }
                num(primes[(self.next_random() % primes.len() as u64) as usize] as f64)
            }
            _ => Err(format!("unknown function \"{f}\"")),
        }
    }
}

fn prime_cost(n: i64) -> R<u64> {
    if n > 1_000_000_000_000 {
        return Err("prime functions work up to 10^12".into());
    }
    Ok((n.max(1) as f64).sqrt() as u64 + 1)
}

fn is_prime(n: i64) -> bool {
    if n < 4 {
        return n >= 2;
    }
    if n % 2 == 0 {
        return false;
    }
    (3..).step_by(2).take_while(|d| d * d <= n).all(|d| n % d != 0)
}

/// Gauss-Jordan with partial pivoting. Returns (determinant, solved right-hand side).
/// A determinant of zero means singular (to within rounding).
fn eliminate(mut m: Vec<Vec<C>>, mut rhs: Vec<Vec<C>>) -> (C, Vec<Vec<C>>) {
    let n = m.len();
    let tiny = m.iter().flatten().map(|c| c.abs()).fold(0.0, f64::max) * 1e-12;
    let mut det = C::real(1.0);
    for col in 0..n {
        let p = (col..n).max_by(|&a, &b| m[a][col].abs().total_cmp(&m[b][col].abs())).unwrap_or(col);
        if m[p][col].abs() <= tiny {
            return (C::real(0.0), rhs);
        }
        if p != col {
            m.swap(p, col);
            if !rhs.is_empty() {
                rhs.swap(p, col);
            }
            det = det.mul(C::real(-1.0));
        }
        let pivot = m[col][col];
        det = det.mul(pivot);
        let inv = C::real(1.0).div(pivot).unwrap_or(C::real(0.0));
        m[col].iter_mut().for_each(|x| *x = x.mul(inv));
        if !rhs.is_empty() {
            rhs[col].iter_mut().for_each(|x| *x = x.mul(inv));
        }
        for row in (0..n).filter(|&r| r != col) {
            let k = m[row][col];
            for c in 0..n {
                m[row][c] = m[row][c].sub(k.mul(m[col][c]));
            }
            if !rhs.is_empty() {
                for c in 0..rhs[row].len() {
                    rhs[row][c] = rhs[row][c].sub(k.mul(rhs[col][c]));
                }
            }
        }
    }
    (det, rhs)
}

fn binary(op: &str, a: &Value, b: &Value) -> R<Value> {
    use Value::{Bool, List, Num};
    match op {
        "and" => return Ok(Bool(a.truth()? && b.truth()?)),
        "or" => return Ok(Bool(a.truth()? || b.truth()?)),
        "==" | "!=" => {
            let (x, y) = (a.c()?, b.c()?);
            let same = x.sub(y).abs() <= 1e-9 * x.abs().max(y.abs());
            return Ok(Bool(same == (op == "==")));
        }
        "<" | "<=" | ">" | ">=" => {
            let (x, y) = (a.real()?, b.real()?);
            return Ok(Bool(match op {
                "<" => x < y,
                "<=" => x <= y,
                ">" => x > y,
                _ => x >= y,
            }));
        }
        _ => {}
    }
    match (a, b) {
        (Num(x), Num(y)) => {
            let (x, y) = (*x, *y);
            Num(match op {
                "+" => x.add(y),
                "-" => x.sub(y),
                "*" => x.mul(y),
                "/" => x.div(y)?,
                "^" => x.pow(y)?,
                "%" => {
                    let (p, q) = (a.real()?, b.real()?);
                    if q == 0.0 {
                        return Err("division by zero".into());
                    }
                    C::real(p.rem_euclid(q))
                }
                _ => return Err(format!("unknown operator {op}")),
            })
            .check()
        }
        // matrix product (a plain list on the right is a column vector)
        (List(_), List(_)) if op == "*" && a.is_matrix() => {
            let m = a.matrix()?;
            let column = !b.is_matrix();
            let other = if column { b.list()?.iter().map(|x| Ok(vec![x.c()?])).collect::<R<Vec<_>>>()? } else { b.matrix()? };
            if m[0].len() != other.len() {
                return Err("matrix sizes do not fit for *".into());
            }
            let mut out = Vec::new();
            for row in &m {
                let cells: Vec<Value> = (0..other[0].len())
                    .map(|c| {
                        let (sum, size) = row.iter().zip(&other).fold((C::real(0.0), 0.0), |(s, size), (x, r)| (s.add(x.mul(r[c])), size + x.mul(r[c]).abs()));
                        // terms that cancel leave rounding noise, not a real value
                        Num(if sum.abs() <= size * 1e-12 { C::real(0.0) } else { sum.tidy() }).check()
                    })
                    .collect::<R<_>>()?;
                out.push(if column { cells[0].clone() } else { List(cells) });
            }
            Ok(List(out))
        }
        (List(x), List(y)) if op == "+" || op == "-" => {
            if x.len() != y.len() {
                return Err("the lists have different lengths".into());
            }
            Ok(List(x.iter().zip(y).map(|(p, q)| binary(op, p, q)).collect::<R<_>>()?))
        }
        (Num(_), List(y)) if op == "*" => Ok(List(y.iter().map(|q| binary(op, a, q)).collect::<R<_>>()?)),
        (List(x), Num(_)) if op == "*" || op == "/" => Ok(List(x.iter().map(|p| binary(op, p, b)).collect::<R<_>>()?)),
        _ => Err(format!("\"{op}\" does not work on these values (use dot, cross or a matrix for lists)")),
    }
}

/// Replace every `{=name}` or `{=name:digits}` with the value. Problems are returned, and the
/// place is left showing "?" so that a guessed number never appears.
pub fn substitute(text: &str, env: &Env, problems: &mut Vec<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("{=") {
        out.push_str(&rest[..start]);
        let Some(len) = rest[start..].find('}') else {
            rest = &rest[start..];
            break;
        };
        let inner = &rest[start + 2..start + len];
        let (name, sig) = match inner.split_once(':') {
            Some((n, s)) => (n.trim(), s.trim().parse().unwrap_or(6)),
            None => (inner.trim(), 6),
        };
        match env.get(name) {
            Some(v) => out.push_str(&v.show(sig)),
            None => {
                problems.push(format!("{{={name}}} has no value: define \"{name}\" in an earlier calc op"));
                out.push('?');
            }
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(code: &str) -> Env {
        let mut env = Env::default();
        let (_, err) = env.run(code);
        assert_eq!(err, None, "{code}");
        env
    }

    fn val(expr: &str) -> String {
        run(&format!("r = {expr}")).get("r").unwrap().show(6)
    }

    fn fails(code: &str) -> String {
        Env::default().run(code).1.unwrap_or_else(|| panic!("should fail: {code}"))
    }

    #[test]
    fn arithmetic_and_reuse() {
        let env = run("V = 12; R = 470  # ohms\nI = V / R\nP = V * I");
        assert_eq!(env.get("I").unwrap().show(4), "0.02553");
        assert_eq!(env.get("P").unwrap().show(4), "0.3064");
        assert_eq!(val("-2^2 + 2^3^2"), "508");
        assert_eq!(val("5! / nCr(5, 2)"), "12");
        assert_eq!(val("if(3 > 2, 10, 1/0)"), "10");
    }

    #[test]
    fn complex_matrices_and_calculus() {
        assert_eq!(val("sqrt(-4)"), "2j");
        assert_eq!(val("(3 + 4*j) * (3 - 4*j)"), "25");
        assert_eq!(val("abs(100 + 2*pi*50*0.1*j)"), "104.819");
        assert_eq!(val("exp(j*pi)"), "−1");
        assert_eq!(val("linsolve([[2,1],[1,3]], [3,5])"), "[0.8, 1.4]");
        assert_eq!(val("det([[1,2],[3,4]])"), "−2");
        assert_eq!(val("[[1,2],[3,4]] * inv([[1,2],[3,4]])"), "[1, 0; 0, 1]");
        assert_eq!(val("integrate(x^2, x, 0, 3)"), "9");
        assert_eq!(val("solve(x^2 - 2, x, 0, 2)"), "1.41421");
        assert_eq!(val("deriv(sin(t), t, 0)"), "1");
        assert_eq!(val("sumof(k, 1, 100, k)"), "5050");
        assert_eq!(val("stdev([2,4,4,4,5,5,7,9])"), "2.13809");
    }

    #[test]
    fn numbers_and_seeded_random() {
        assert_eq!(val("factors(360)"), "[2, 2, 2, 3, 3, 5]");
        assert_eq!(val("nextprime(100)"), "101");
        assert_eq!(val("fib(10)"), "55");
        let roll = |seed| {
            let mut env = Env::default();
            env.seed(seed);
            assert_eq!(env.run("a = randint(1, 1000000); p = randprime(100, 500)").1, None);
            (env.get("a").unwrap().show(6), env.get("p").unwrap().int_value())
        };
        assert_eq!(roll(42), roll(42));
        assert_ne!(roll(42).0, roll(43).0);
        let p = roll(42).1;
        assert!(is_prime(p) && (100..=500).contains(&p));
    }

    #[test]
    fn strict_errors() {
        assert!(fails("a = 2x").contains("multiplication"));
        assert!(fails("a = b + 1").contains("not defined"));
        assert!(fails("a = 1; a = 2").contains("already defined"));
        assert!(fails("pi = 3").contains("reserved"));
        assert!(fails("a = 1/0").contains("division by zero"));
        assert!(fails("a = 10^400").contains("finite"));
        assert!(fails("a = inv([[1,2],[2,4]])").contains("singular"));
        assert!(fails("a = solve(1/x, x, -1, 1.5)").contains("root") || fails("a = solve(1/x, x, -1, 1.5)").contains("zero"));
        assert!(fails("a = sumof(k, 1, 9000, sumof(m, 1, 9000, m))").contains("too large"));
        assert!(!fails(&format!("a = {}1{}", "(".repeat(500), ")".repeat(500))).is_empty());
        assert!(!fails(&format!("a = {}1", "-".repeat(3000))).is_empty());
    }

    #[test]
    fn substitution_never_invents_a_number() {
        let env = run("I = 12 / 470");
        let mut problems = Vec::new();
        assert_eq!(substitute("I = {=I:3} A, x^{n}, {=Q}", &env, &mut problems), "I = 0.0255 A, x^{n}, ?");
        assert_eq!(problems.len(), 1);
    }

    impl Value {
        fn int_value(&self) -> i64 {
            self.int().unwrap()
        }
    }
}
