//! A tiny, forgiving math expression evaluator. The AI writes `"x^2 - 3x + 2"` or `"sin(2x)/x"`
//! and the app evaluates it, so curves are exact instead of being hand-computed by the model.
//!
//! Variables: `x`, `t`, `y`. Constants: `pi`, `e`, `tau`. Operators: `+ - * / ^` (also `**`).
//! Implicit multiplication works (`2x`, `3(x+1)`, `(x+1)(x-1)`, `x sin x`).
//! Functions: sin cos tan asin acos atan atan2 sinh cosh tanh sqrt cbrt abs ln log (base 10)
//! log2 exp floor ceil round sign min max pow mod.

#[derive(Debug, Clone)]
enum Node {
    Num(f64),
    Var(usize), // 0 = x, 1 = t, 2 = y
    Neg(Box<Node>),
    Bin(char, Box<Node>, Box<Node>),
    Call(&'static str, Vec<Node>),
}

#[derive(Debug, Clone)]
pub struct Expr {
    node: Node,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Id(String),
    Op(char),
    LP,
    RP,
    Comma,
}

fn normalise(src: &str) -> String {
    let mut s = String::with_capacity(src.len() + 8);
    for c in src.chars() {
        match c {
            '²' => s.push_str("^2"),
            '³' => s.push_str("^3"),
            '·' | '×' | '⋅' => s.push('*'),
            '÷' => s.push('/'),
            '−' | '–' => s.push('-'),
            'π' => s.push_str(" pi "),
            '√' => s.push_str(" sqrt "),
            '[' | '{' => s.push('('),
            ']' | '}' => s.push(')'),
            _ => s.push(c),
        }
    }
    // `y = x^2` / `f(x) = ...` : keep only the right-hand side.
    if let Some(i) = s.rfind('=') {
        s = s[i + 1..].to_string();
    }
    s.replace("**", "^")
}

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let cs: Vec<char> = normalise(src).chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || c == '.' {
            let st = i;
            while i < cs.len() && (cs[i].is_ascii_digit() || cs[i] == '.') {
                i += 1;
            }
            // exponent such as 1e-3 (only when digits really follow, so `2e` stays 2*e)
            if i < cs.len() && (cs[i] == 'e' || cs[i] == 'E') {
                let mut j = i + 1;
                if j < cs.len() && (cs[j] == '-' || cs[j] == '+') {
                    j += 1;
                }
                if j < cs.len() && cs[j].is_ascii_digit() {
                    while j < cs.len() && cs[j].is_ascii_digit() {
                        j += 1;
                    }
                    i = j;
                }
            }
            let t: String = cs[st..i].iter().collect();
            out.push(Tok::Num(t.parse::<f64>().map_err(|_| format!("bad number '{t}'"))?));
        } else if c.is_alphabetic() {
            let st = i;
            while i < cs.len() && (cs[i].is_alphanumeric() && !(cs[i].is_ascii_digit() && !is_func_like(&cs[st..i]))) {
                i += 1;
            }
            let id = cs[st..i].iter().collect::<String>().to_lowercase();
            match (is_known(&id), split_ident(&id)) {
                (false, Some(parts)) => out.extend(parts.into_iter().map(Tok::Id)),
                _ => out.push(Tok::Id(id)),
            }
        } else {
            i += 1;
            out.push(match c {
                '+' | '-' | '*' | '/' | '^' => Tok::Op(c),
                '(' => Tok::LP,
                ')' => Tok::RP,
                ',' => Tok::Comma,
                _ => return Err(format!("unexpected character '{c}'")),
            });
        }
    }
    Ok(out)
}

fn is_known(id: &str) -> bool {
    matches!(id, "x" | "t" | "y" | "pi" | "e" | "tau") || canon_func(id).is_some()
}

/// Split run-together names such as `sinx` or `xy` into known pieces.
fn split_ident(id: &str) -> Option<Vec<String>> {
    if id.is_empty() {
        return Some(vec![]);
    }
    let mut names: Vec<&str> = FUNCS.iter().map(|(f, _)| *f).collect();
    names.extend(["arcsin", "arccos", "arctan", "pi", "tau", "x", "t", "y", "e"]);
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    for n in names {
        if let Some(rest) = id.strip_prefix(n) {
            if let Some(mut tail) = split_ident(rest) {
                let mut v = vec![n.to_string()];
                v.append(&mut tail);
                return Some(v);
            }
        }
    }
    None
}

/// `log2`, `atan2` and friends keep their trailing digit; a variable followed by a digit (`x2`) does not.
fn is_func_like(prefix: &[char]) -> bool {
    let s: String = prefix.iter().collect::<String>().to_lowercase();
    matches!(s.as_str(), "log" | "atan" | "arctan")
}

struct P {
    t: Vec<Tok>,
    i: usize,
}

const FUNCS: &[(&str, usize)] = &[
    ("sin", 1), ("cos", 1), ("tan", 1), ("asin", 1), ("acos", 1), ("atan", 1), ("atan2", 2),
    ("sinh", 1), ("cosh", 1), ("tanh", 1), ("sqrt", 1), ("cbrt", 1), ("abs", 1), ("ln", 1),
    ("log", 1), ("log2", 1), ("exp", 1), ("floor", 1), ("ceil", 1), ("round", 1), ("sign", 1),
    ("min", 2), ("max", 2), ("pow", 2), ("mod", 2),
];

fn canon_func(name: &str) -> Option<(&'static str, usize)> {
    let n = match name {
        "arcsin" => "asin",
        "arccos" => "acos",
        "arctan" => "atan",
        "sgn" => "sign",
        "fabs" | "mod_" => "abs",
        "lg" => "log",
        other => other,
    };
    FUNCS.iter().find(|(f, _)| *f == n).map(|(f, a)| (*f, *a))
}

impl P {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn expr(&mut self) -> Result<Node, String> {
        let mut l = self.term()?;
        while let Some(Tok::Op(c)) = self.peek().cloned() {
            if c == '+' || c == '-' {
                self.i += 1;
                let r = self.term()?;
                l = Node::Bin(c, Box::new(l), Box::new(r));
            } else {
                break;
            }
        }
        Ok(l)
    }
    fn starts_operand(&self) -> bool {
        matches!(self.peek(), Some(Tok::Num(_)) | Some(Tok::Id(_)) | Some(Tok::LP))
    }
    fn term(&mut self) -> Result<Node, String> {
        let mut l = self.unary()?;
        loop {
            match self.peek().cloned() {
                Some(Tok::Op(c)) if c == '*' || c == '/' => {
                    self.i += 1;
                    let r = self.unary()?;
                    l = Node::Bin(c, Box::new(l), Box::new(r));
                }
                _ if self.starts_operand() => {
                    let r = self.unary()?; // implicit multiplication
                    l = Node::Bin('*', Box::new(l), Box::new(r));
                }
                _ => break,
            }
        }
        Ok(l)
    }
    fn unary(&mut self) -> Result<Node, String> {
        match self.peek() {
            Some(Tok::Op('-')) => {
                self.i += 1;
                Ok(Node::Neg(Box::new(self.unary()?)))
            }
            Some(Tok::Op('+')) => {
                self.i += 1;
                self.unary()
            }
            _ => self.power(),
        }
    }
    fn power(&mut self) -> Result<Node, String> {
        let base = self.primary()?;
        if let Some(Tok::Op('^')) = self.peek() {
            self.i += 1;
            let ex = self.unary()?; // right associative, allows 2^-x
            return Ok(Node::Bin('^', Box::new(base), Box::new(ex)));
        }
        Ok(base)
    }
    fn primary(&mut self) -> Result<Node, String> {
        match self.t.get(self.i).cloned() {
            Some(Tok::Num(v)) => {
                self.i += 1;
                Ok(Node::Num(v))
            }
            Some(Tok::LP) => {
                self.i += 1;
                let e = self.expr()?;
                match self.peek() {
                    Some(Tok::RP) => self.i += 1,
                    _ => return Err("missing ')'".into()),
                }
                Ok(e)
            }
            Some(Tok::Id(name)) => {
                self.i += 1;
                match name.as_str() {
                    "x" => return Ok(Node::Var(0)),
                    "t" => return Ok(Node::Var(1)),
                    "y" => return Ok(Node::Var(2)),
                    "pi" => return Ok(Node::Num(std::f64::consts::PI)),
                    "e" => return Ok(Node::Num(std::f64::consts::E)),
                    "tau" => return Ok(Node::Num(std::f64::consts::TAU)),
                    _ => {}
                }
                let (f, arity) = canon_func(&name).ok_or_else(|| format!("unknown name '{name}'"))?;
                let mut args = Vec::new();
                if let Some(Tok::LP) = self.peek() {
                    self.i += 1;
                    loop {
                        args.push(self.expr()?);
                        match self.peek() {
                            Some(Tok::Comma) => self.i += 1,
                            Some(Tok::RP) => {
                                self.i += 1;
                                break;
                            }
                            _ => return Err(format!("missing ')' after {f}(")),
                        }
                    }
                } else {
                    // "sin x": the argument is the next factor
                    args.push(self.unary()?);
                }
                if f == "log" && args.len() == 2 {
                    // log(x, base)
                    let b = args.pop().unwrap();
                    let x = args.pop().unwrap();
                    return Ok(Node::Bin('/', Box::new(Node::Call("ln", vec![x])), Box::new(Node::Call("ln", vec![b]))));
                }
                if args.len() != arity {
                    return Err(format!("{f} needs {arity} argument(s)"));
                }
                Ok(Node::Call(f, args))
            }
            other => Err(match other {
                Some(t) => format!("unexpected {t:?}"),
                None => "the expression ends too early".into(),
            }),
        }
    }
}

impl Expr {
    pub fn parse(src: &str) -> Result<Expr, String> {
        let t = lex(src)?;
        if t.is_empty() {
            return Err("empty expression".into());
        }
        let mut p = P { t, i: 0 };
        let node = p.expr()?;
        if p.i < p.t.len() {
            return Err(format!("unexpected {:?}", p.t[p.i]));
        }
        Ok(Expr { node })
    }

    pub fn eval(&self, x: f64) -> f64 {
        eval(&self.node, &[x, x, 0.0])
    }
    /// Evaluate with `x`, `t` and `y` set independently.
    pub fn eval3(&self, x: f64, t: f64, y: f64) -> f64 {
        eval(&self.node, &[x, t, y])
    }
}

fn eval(n: &Node, v: &[f64; 3]) -> f64 {
    match n {
        Node::Num(x) => *x,
        Node::Var(i) => v[*i],
        Node::Neg(a) => -eval(a, v),
        Node::Bin(op, a, b) => {
            let (a, b) = (eval(a, v), eval(b, v));
            match op {
                '+' => a + b,
                '-' => a - b,
                '*' => a * b,
                '/' => a / b,
                _ => {
                    // Real cube roots of negatives etc. are not attempted: x^(1/3) of x<0 is NaN,
                    // but integer powers of negatives work.
                    if b.fract() == 0.0 && b.abs() < 1e6 {
                        a.powi(b as i32)
                    } else {
                        a.powf(b)
                    }
                }
            }
        }
        Node::Call(f, args) => {
            let a = eval(&args[0], v);
            let b = args.get(1).map(|n| eval(n, v)).unwrap_or(0.0);
            match *f {
                "sin" => a.sin(),
                "cos" => a.cos(),
                "tan" => a.tan(),
                "asin" => a.asin(),
                "acos" => a.acos(),
                "atan" => a.atan(),
                "atan2" => a.atan2(b),
                "sinh" => a.sinh(),
                "cosh" => a.cosh(),
                "tanh" => a.tanh(),
                "sqrt" => a.sqrt(),
                "cbrt" => a.cbrt(),
                "abs" => a.abs(),
                "ln" => a.ln(),
                "log" => a.log10(),
                "log2" => a.log2(),
                "exp" => a.exp(),
                "floor" => a.floor(),
                "ceil" => a.ceil(),
                "round" => a.round(),
                "sign" => {
                    if a == 0.0 {
                        0.0
                    } else {
                        a.signum()
                    }
                }
                "min" => a.min(b),
                "max" => a.max(b),
                "pow" => a.powf(b),
                "mod" => a.rem_euclid(b),
                _ => f64::NAN,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(s: &str, x: f64) -> f64 {
        Expr::parse(s).unwrap().eval(x)
    }

    #[test]
    fn basics() {
        assert_eq!(ev("x^2 - 3x + 2", 0.0), 2.0);
        assert_eq!(ev("x^2 - 3x + 2", 3.0), 2.0);
        assert_eq!(ev("-x^2", 3.0), -9.0);
        assert_eq!(ev("2^3^2", 0.0), 512.0);
        assert_eq!(ev("2^-1", 0.0), 0.5);
        assert!((ev("sin(pi/2)", 0.0) - 1.0).abs() < 1e-12);
        assert!((ev("y = 3x + 1", 2.0) - 7.0).abs() < 1e-12);
        assert!((ev("f(x) = x²", 4.0) - 16.0).abs() < 1e-12);
    }

    #[test]
    fn implicit_multiplication() {
        assert_eq!(ev("2x", 5.0), 10.0);
        assert_eq!(ev("3(x+1)", 1.0), 6.0);
        assert_eq!(ev("(x+1)(x-1)", 3.0), 8.0);
        assert!((ev("2sin(x)cos(x)", 0.5) - (1.0f64).sin()).abs() < 1e-12);
        assert!((ev("sin x", 1.0) - 1f64.sin()).abs() < 1e-12);
        assert_eq!(ev("x(x+1)", 2.0), 6.0);
        assert!((ev("sinx", 1.0) - 1f64.sin()).abs() < 1e-12);
        assert_eq!(ev("xy", 3.0), 0.0);
    }

    #[test]
    fn functions_and_constants() {
        assert_eq!(ev("sqrt(x)", 9.0), 3.0);
        assert!(ev("sqrt(1-x^2)", 2.0).is_nan());
        assert!((ev("ln(e)", 0.0) - 1.0).abs() < 1e-12);
        assert!((ev("log(100)", 0.0) - 2.0).abs() < 1e-12);
        assert!((ev("log(8, 2)", 0.0) - 3.0).abs() < 1e-9);
        assert_eq!(ev("abs(x)", -4.0), 4.0);
        assert_eq!(ev("max(x, 3)", 1.0), 3.0);
        assert!((ev("2π", 0.0) - std::f64::consts::TAU).abs() < 1e-12);
        assert_eq!(ev("1e2 + 1", 0.0), 101.0);
        assert!((ev("2e", 0.0) - 2.0 * std::f64::consts::E).abs() < 1e-12);
    }

    #[test]
    fn parametric_vars() {
        let e = Expr::parse("3cos(t)").unwrap();
        assert!((e.eval3(0.0, 0.0, 0.0) - 3.0).abs() < 1e-12);
    }

    #[test]
    fn errors() {
        assert!(Expr::parse("").is_err());
        assert!(Expr::parse("2 +").is_err());
        assert!(Expr::parse("foo(x)").is_err());
        assert!(Expr::parse("(x+1").is_err());
        assert!(Expr::parse("x $ 2").is_err());
    }
}