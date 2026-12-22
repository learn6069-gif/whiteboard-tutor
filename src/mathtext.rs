//! Lays out linear maths notation as positioned text and strokes. Pure geometry, no UI types.
//! Coordinates are relative to the left end of the main baseline, y down.

#[derive(Debug, Clone)]
pub enum Item {
    Text { x: f32, base: f32, size: f32, text: String },
    Line(Vec<[f32; 2]>),
}

/// A laid-out piece: width, height above and below the baseline, and what to draw.
#[derive(Debug, Clone, Default)]
pub struct Bx {
    pub w: f32,
    pub asc: f32,
    pub desc: f32,
    pub items: Vec<Item>,
}

fn text(s: &str, size: f32) -> Bx {
    Bx {
        w: s.chars().count() as f32 * size * 0.55,
        asc: size * 0.85,
        desc: size * 0.4,
        items: vec![Item::Text { x: 0.0, base: 0.0, size, text: s.into() }],
    }
}

impl Bx {
    /// Draw `o` with its baseline start at (x, y), growing this box to hold it.
    fn put(&mut self, o: Bx, x: f32, y: f32) {
        self.w = self.w.max(x + o.w);
        self.asc = self.asc.max(o.asc - y);
        self.desc = self.desc.max(o.desc + y);
        for mut it in o.items {
            match &mut it {
                Item::Text { x: tx, base, .. } => {
                    *tx += x;
                    *base += y;
                }
                Item::Line(p) => p.iter_mut().for_each(|p| *p = [p[0] + x, p[1] + y]),
            }
            // Join neighbouring words so the font spaces them, not our width estimate.
            if let (Item::Text { x: nx, base: nb, size: ns, text: nt }, Some(Item::Text { x: lx, base: lb, size: ls, text: lt })) =
                (&it, self.items.last_mut())
            {
                let end = *lx + lt.chars().count() as f32 * *ls * 0.55;
                if (*nb - *lb).abs() < 0.1 && (*ns - *ls).abs() < 0.1 && (*nx - end).abs() < 0.5 {
                    lt.push_str(nt);
                    continue;
                }
            }
            self.items.push(it);
        }
    }
    fn push(&mut self, o: Bx) {
        let x = self.w;
        self.put(o, x, 0.0);
    }
    fn line(&mut self, p: &[(f32, f32)]) {
        self.items.push(Item::Line(p.iter().map(|&(x, y)| [x, y]).collect()));
    }
}

const SYMBOLS: &[(&str, &str)] = &[
    ("alpha", "α"), ("beta", "β"), ("gamma", "γ"), ("delta", "δ"), ("Delta", "Δ"), ("epsilon", "ε"),
    ("theta", "θ"), ("lambda", "λ"), ("mu", "μ"), ("pi", "π"), ("rho", "ρ"), ("sigma", "σ"),
    ("Sigma", "Σ"), ("tau", "τ"), ("phi", "φ"), ("omega", "ω"), ("Omega", "Ω"), ("inf", "∞"),
    ("partial", "∂"), ("nabla", "∇"), ("pm", "±"), ("times", "×"), ("cdot", "·"), ("approx", "≈"),
    ("in", "∈"), ("forall", "∀"), ("exists", "∃"),
];

struct Parser {
    c: Vec<char>,
    i: usize,
    depth: u8,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }
    fn eat(&mut self, ch: char) -> Result<(), String> {
        if self.peek() != Some(ch) {
            return Err(format!("expected '{ch}' at position {}", self.i + 1));
        }
        self.i += 1;
        Ok(())
    }

    fn seq(&mut self, size: f32, stops: &[char]) -> Result<Bx, String> {
        self.depth += 1;
        if self.depth > 16 {
            return Err("expression is nested too deeply".into());
        }
        let mut out = Bx { asc: size * 0.85, desc: size * 0.4, ..Default::default() };
        while let Some(ch) = self.peek() {
            if stops.contains(&ch) {
                break;
            }
            let atom = self.atom(size)?;
            let atom = self.scripts(atom, size)?;
            out.push(atom);
        }
        self.depth -= 1;
        Ok(out)
    }

    /// Comma or semicolon separated arguments up to ')'. Returns rows of cells.
    fn args(&mut self, size: f32) -> Result<Vec<Vec<Bx>>, String> {
        self.eat('(')?;
        let mut rows = vec![vec![]];
        loop {
            let cell = self.seq(size, &[',', ';', ')'])?;
            if let Some(row) = rows.last_mut() {
                row.push(cell);
            }
            match self.peek() {
                Some(',') => {}
                Some(';') => rows.push(vec![]),
                _ => break,
            }
            self.i += 1;
        }
        self.eat(')')?;
        Ok(rows)
    }

    fn atom(&mut self, size: f32) -> Result<Bx, String> {
        let ch = self.peek().ok_or("unexpected end")?;
        for (from, to) in [("<=", "≤"), (">=", "≥"), ("!=", "≠"), ("->", "→"), ("=>", "⇒")] {
            if self.c[self.i..].iter().take(2).collect::<String>() == from {
                self.i += 2;
                return Ok(text(to, size));
            }
        }
        if ch == '{' {
            self.i += 1;
            let inner = self.seq(size, &['}'])?;
            self.eat('}')?;
            return Ok(inner);
        }
        if ch == '(' {
            self.i += 1;
            let inner = self.seq(size, &[')'])?;
            self.eat(')')?;
            return Ok(fence(inner, size, '(', ')'));
        }
        if ch.is_ascii_alphabetic() {
            let start = self.i;
            while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
                self.i += 1;
            }
            let word: String = self.c[start..self.i].iter().collect();
            if self.peek() == Some('(') && ["sqrt", "root", "frac", "sum", "prod", "int", "lim", "matrix", "det", "cases", "vec", "bar", "hat"].contains(&word.as_str()) {
                let rows = self.args(if word == "lim" { size * 0.65 } else { size })?;
                return call(&word, rows, size);
            }
            let s = SYMBOLS.iter().find(|(n, _)| *n == word).map_or(word.as_str(), |s| s.1);
            return Ok(text(s, size));
        }
        self.i += 1;
        Ok(text(&ch.to_string(), size))
    }

    fn script(&mut self, size: f32) -> Result<Bx, String> {
        match self.peek() {
            Some('{') => self.atom(size),
            Some('(') => {
                self.i += 1;
                let inner = self.seq(size, &[')'])?;
                self.eat(')')?;
                Ok(inner)
            }
            Some('-') => {
                self.i += 1;
                let mut b = text("−", size);
                b.push(self.script(size)?);
                Ok(b)
            }
            Some(c) if c.is_ascii_digit() => {
                let start = self.i;
                while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                    self.i += 1;
                }
                Ok(text(&self.c[start..self.i].iter().collect::<String>(), size))
            }
            _ => self.atom(size),
        }
    }

    fn scripts(&mut self, mut base: Bx, size: f32) -> Result<Bx, String> {
        let (mut up, mut down) = (None, None);
        loop {
            let slot = match self.peek() {
                Some('^') if up.is_none() => &mut up,
                Some('_') if down.is_none() => &mut down,
                _ => break,
            };
            self.i += 1;
            *slot = Some(self.script((size * 0.65).max(9.0))?);
        }
        let x = base.w;
        let (asc, desc) = (base.asc, base.desc);
        if let Some(u) = up {
            let y = -(asc - size * 0.35).max(size * 0.4);
            base.put(u, x, y);
        }
        if let Some(d) = down {
            let y = (desc - size * 0.15).max(size * 0.25);
            base.put(d, x, y);
        }
        Ok(base)
    }
}

/// Brackets as strokes so they stretch with their contents.
fn fence(inner: Bx, size: f32, open: char, close: char) -> Bx {
    let (top, bot, side) = (-inner.asc, inner.desc, size * 0.3);
    let mid = (top + bot) / 2.0;
    let mut out = Bx::default();
    let right = side + inner.w;
    out.put(inner, side, 0.0);
    out.w = right + side;
    for (ch, x, dir) in [(open, side * 0.8, -1.0), (close, right + side * 0.2, 1.0)] {
        let far = x + dir * side * 0.6;
        match ch {
            '(' | ')' => out.line(&[(x, top), (far, (top + mid) / 2.0), (far, (mid + bot) / 2.0), (x, bot)]),
            '[' | ']' => out.line(&[(x, top), (far, top), (far, bot), (x, bot)]),
            '|' => out.line(&[(x, top), (x, bot)]),
            '{' => out.line(&[(x, top), ((x + far) / 2.0, top), ((x + far) / 2.0, mid), (far, mid), ((x + far) / 2.0, mid), ((x + far) / 2.0, bot), (x, bot)]),
            _ => {}
        }
    }
    out
}

/// Cells in rows and columns, centred on the maths axis.
fn grid(rows: Vec<Vec<Bx>>, size: f32, left: bool) -> Bx {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<f32> = (0..cols).map(|c| rows.iter().filter_map(|r| r.get(c)).map(|b| b.w).fold(0.0, f32::max)).collect();
    let heights: Vec<(f32, f32)> = rows.iter().map(|r| r.iter().fold((0.0f32, 0.0f32), |a, b| (a.0.max(b.asc), a.1.max(b.desc)))).collect();
    let gap = size * 0.2;
    let total: f32 = heights.iter().map(|h| h.0 + h.1 + gap).sum::<f32>() - gap;
    let mut y = -size * 0.3 - total / 2.0;
    let mut out = Bx::default();
    for (row, (asc, desc)) in rows.into_iter().zip(heights) {
        let mut x = 0.0;
        for (c, cell) in row.into_iter().enumerate() {
            let pad = if left { 0.0 } else { (widths[c] - cell.w) / 2.0 };
            out.put(cell, x + pad, y + asc);
            x += widths[c] + size * 0.7;
        }
        y += asc + desc + gap;
    }
    out
}

fn call(name: &str, rows: Vec<Vec<Bx>>, size: f32) -> Result<Bx, String> {
    if name == "matrix" || name == "det" {
        let (l, r) = if name == "det" { ('|', '|') } else { ('[', ']') };
        return Ok(fence(grid(rows, size, false), size, l, r));
    }
    if name == "cases" {
        // one case per ';'
        return Ok(fence(grid(rows, size, true), size, '{', ' '));
    }
    let mut a: Vec<Bx> = rows.into_iter().flatten().collect();
    let want = match name {
        "frac" | "root" | "sum" | "prod" | "int" => 2,
        _ => 1,
    };
    if a.len() != want {
        return Err(format!("{name} needs {want} argument(s), got {}", a.len()));
    }
    let second = if want == 2 { a.pop() } else { None };
    let first = a.pop().unwrap_or_default();
    let mut out = Bx::default();
    match (name, second) {
        ("frac", Some(den)) => {
            let w = first.w.max(den.w) + size * 0.3;
            let axis = -size * 0.3;
            let (ny, dy) = (axis - first.desc - 3.0, axis + den.asc + 3.0);
            let (nx, dx) = ((w - first.w) / 2.0, (w - den.w) / 2.0);
            out.put(first, nx, ny);
            out.put(den, dx, dy);
            out.line(&[(0.0, axis), (w, axis)]);
            out.w = w + size * 0.15;
        }
        ("sqrt", None) => radical(&mut out, first, None, size),
        ("root", Some(body)) => radical(&mut out, body, Some(shrink(first, 0.55)), size),
        ("sum" | "prod" | "int", Some(hi)) => {
            let big = text(match name { "sum" => "∑", "prod" => "∏", _ => "∫" }, size * 1.6);
            let w = big.w.max(first.w * 0.65).max(hi.w * 0.65);
            let (lo, hi) = (shrink(first, 0.65), shrink(hi, 0.65));
            let (bx, lx, hx) = ((w - big.w) / 2.0, (w - lo.w) / 2.0, (w - hi.w) / 2.0);
            let (ly, hy) = (big.desc + lo.asc, -big.asc - hi.desc);
            out.put(big, bx, 0.0);
            out.put(lo, lx, ly);
            out.put(hi, hx, hy);
            out.w = w + size * 0.2;
        }
        ("lim", None) => {
            let word = text("lim", size);
            let w = word.w.max(first.w);
            let (wx, ux, uy) = ((w - word.w) / 2.0, (w - first.w) / 2.0, word.desc + first.asc);
            out.put(word, wx, 0.0);
            out.put(first, ux, uy);
            out.w = w + size * 0.3;
        }
        ("vec" | "bar" | "hat", None) => {
            let (w, y) = (first.w, -first.asc);
            out.put(first, 0.0, 0.0);
            match name {
                "vec" => {
                    out.line(&[(0.0, y), (w, y)]);
                    out.line(&[(w - 5.0, y - 4.0), (w, y), (w - 5.0, y + 4.0)]);
                }
                "hat" => out.line(&[(w * 0.2, y + 2.0), (w * 0.5, y - 4.0), (w * 0.8, y + 2.0)]),
                _ => out.line(&[(0.0, y), (w, y)]),
            }
            out.asc += 5.0;
        }
        _ => return Err(format!("cannot draw {name}")),
    }
    Ok(out)
}

fn radical(out: &mut Bx, body: Bx, index: Option<Bx>, size: f32) {
    let lead = index.as_ref().map_or(0.0, |i| (i.w - size * 0.2).max(0.0));
    let (top, bot, w) = (-body.asc - 4.0, body.desc, body.w);
    let x = lead + size * 0.6;
    out.put(body, x, 0.0);
    out.line(&[(lead, -size * 0.25), (lead + size * 0.15, -size * 0.35), (lead + size * 0.35, bot), (x, top), (x + w + 2.0, top)]);
    if let Some(i) = index {
        out.put(i, 0.0, -size * 0.55);
    }
    out.asc = out.asc.max(-top);
    out.w = x + w + size * 0.2;
}

fn shrink(mut b: Bx, k: f32) -> Bx {
    (b.w, b.asc, b.desc) = (b.w * k, b.asc * k, b.desc * k);
    for it in &mut b.items {
        match it {
            Item::Text { x, base, size, .. } => (*x, *base, *size) = (*x * k, *base * k, *size * k),
            Item::Line(p) => p.iter_mut().for_each(|p| *p = [p[0] * k, p[1] * k]),
        }
    }
    b
}

pub fn layout(src: &str, size: f32) -> Result<Bx, String> {
    if src.chars().count() > 500 {
        return Err("expression is too long".into());
    }
    let mut p = Parser { c: src.chars().collect(), i: 0, depth: 0 };
    p.seq(size, &[])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_equations_lay_out() {
        for e in [
            "x = frac(-b pm sqrt(b^2 - 4ac), 2a)",
            "root(3, x+1)",
            "sum(i=1, n) i^2",
            "int(0, inf) e^{-x} dx = 1",
            "lim(x->0) frac(sin x, x)",
            "A = matrix(1, 2; 3, 4), det(a, b; c, d)",
            "f(x) = cases(x, x >= 0; -x, x < 0)",
            "vec(F) = m vec(a), sigma_x + hat(n)",
        ] {
            let b = layout(e, 28.0).unwrap_or_else(|err| panic!("{e}: {err}"));
            assert!(b.w > 0.0 && b.w.is_finite() && !b.items.is_empty(), "{e}");
        }
    }

    #[test]
    fn bad_input_is_an_error() {
        for e in ["sqrt(x", "frac(1)", "{a", &"(".repeat(100)] {
            assert!(layout(e, 28.0).is_err(), "{e}");
        }
    }
}
