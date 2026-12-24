//! Compiler from the AI's high-level drawing instructions to the primitives the board renders.
//!
//! `{"type":"plot","expr":"x^2-4"}` becomes a clipped polyline computed here, not by the model;
//! `{"type":"triangle","sides":[3,4,5]}` becomes a correctly shaped, labelled triangle; and so on.
//! Everything the AI draws ends up as a [`Op::Group`] carrying an id (given by the AI, or an
//! automatic one like `s2.1`) so later edit ops can address it.

use crate::expr::Expr;
use crate::geom::{self, catmull_rom, centroid, clip_polyline, dist, fmt_num, nice_step, unit, P2};
use crate::lesson::*;
use std::collections::HashMap;

#[path = "engineering.rs"]
mod engineering;

const INK_HEX: &str = "#222";
const GRID_HEX: &str = "#dde3ec";
const FRAME_HEX: &str = "#aab2c0";
const TICK_HEX: &str = "#444";
const PALETTE: [&str; 10] = ["#4e79a7", "#f28e2b", "#e15759", "#76b7b2", "#59a14f", "#edc948", "#b07aa1", "#ff9da7", "#9c755f", "#bab0ac"];

#[derive(Clone, Copy, Debug)]
struct Frame {
    px: f32,
    py: f32,
    w: f32,
    h: f32,
    xmin: f64,
    xmax: f64,
    ymin: f64,
    ymax: f64,
    xlog: bool,
    ylog: bool,
}

/// Axis value -> axis position: itself, or its logarithm. Values a log axis cannot show
/// (zero and below) sit on its lower end.
fn axis_pos(v: f64, min: f64, log: bool) -> f64 {
    match log {
        true if v > 0.0 => v.log10(),
        true => min.log10(),
        false => v,
    }
}

impl Frame {
    fn sx(&self, x: f64) -> f32 {
        let (lo, hi) = (axis_pos(self.xmin, self.xmin, self.xlog), axis_pos(self.xmax, self.xmin, self.xlog));
        self.px + ((axis_pos(x, self.xmin, self.xlog) - lo) / (hi - lo)) as f32 * self.w
    }
    fn sy(&self, y: f64) -> f32 {
        let (lo, hi) = (axis_pos(self.ymin, self.ymin, self.ylog), axis_pos(self.ymax, self.ymin, self.ylog));
        self.py + self.h - ((axis_pos(y, self.ymin, self.ylog) - lo) / (hi - lo)) as f32 * self.h
    }
    fn pt(&self, x: f64, y: f64) -> P2 {
        [self.sx(x), self.sy(y)]
    }
    /// The window in axis positions (what curves are clipped against).
    fn win(&self) -> (f64, f64, f64, f64) {
        let x = |v| axis_pos(v, self.xmin, self.xlog);
        let y = |v| axis_pos(v, self.ymin, self.ylog);
        (x(self.xmin), x(self.xmax), y(self.ymin), y(self.ymax))
    }
    /// A data point in axis positions; `None` when a log axis cannot show it.
    fn to_axis(&self, p: (f64, f64)) -> Option<(f64, f64)> {
        if (self.xlog && p.0 <= 0.0) || (self.ylog && p.1 <= 0.0) {
            return None;
        }
        Some((axis_pos(p.0, self.xmin, self.xlog), axis_pos(p.1, self.ymin, self.ylog)))
    }
    fn from_axis(&self, p: (f64, f64)) -> P2 {
        let (x0, x1, y0, y1) = self.win();
        [self.px + ((p.0 - x0) / (x1 - x0)) as f32 * self.w, self.py + self.h - ((p.1 - y0) / (y1 - y0)) as f32 * self.h]
    }
    /// The i-th of n+1 sample positions from a to b: evenly spaced on the x axis as drawn.
    fn sample_x(&self, a: f64, b: f64, i: usize, n: usize) -> f64 {
        let f = i as f64 / n as f64;
        if self.xlog {
            let (a, b) = (a.max(self.xmin), b.max(self.xmin));
            a * (b / a).powf(f)
        } else {
            a + (b - a) * f
        }
    }
    /// Board pixels per graph unit (x, y). Linear axes only.
    fn scale(&self) -> (f32, f32) {
        (self.w / (self.xmax - self.xmin) as f32, self.h / (self.ymax - self.ymin) as f32)
    }
}

/// Limits usable on a log axis (positive and at least a little apart).
fn log_limits(lo: f64, hi: f64) -> (f64, f64) {
    let hi = if hi > 0.0 { hi } else { 1000.0 };
    let lo = if lo > 0.0 && lo < hi { lo } else { hi / 1000.0 };
    (lo, hi)
}

fn power_label(k: i32) -> String {
    if k.abs() <= 4 {
        return fmt_num(10f64.powi(k));
    }
    let sup = |c: char| match c {
        '-' => '⁻',
        d => ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'][d.to_digit(10).unwrap_or(0) as usize],
    };
    format!("10{}", k.to_string().chars().map(sup).collect::<String>())
}

/// (labelled ticks, extra grid lines) of a log axis.
fn log_ticks(lo: f64, hi: f64) -> (Vec<(f64, String)>, Vec<f64>) {
    let (a, b) = (lo.log10().floor() as i32, hi.log10().ceil() as i32);
    let few = hi / lo < 30.0; // under about 1.5 decades: label 2 and 5 as well
    let every = ((b - a) / 9).max(1);
    let (mut major, mut minor) = (Vec::new(), Vec::new());
    for k in a..b.min(a + 40) + 1 {
        for m in 1..10 {
            let v = m as f64 * 10f64.powi(k);
            if v < lo * (1.0 - 1e-9) || v > hi * (1.0 + 1e-9) {
                continue;
            }
            if m == 1 && (k - a) % every == 0 {
                major.push((v, power_label(k)));
            } else if few && (m == 2 || m == 5) {
                major.push((v, fmt_num(v)));
            } else if b - a <= 7 {
                minor.push(v);
            }
        }
    }
    (major, minor)
}

#[derive(Clone, Debug)]
struct NodeBox {
    shape: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

#[derive(Default)]
struct Ctx {
    frames: HashMap<String, Frame>,
    last: Option<String>,
    nodes: HashMap<String, NodeBox>,
    warnings: Vec<String>,
    step: usize,
    graph_counter: usize,
    /// Calculated variables. They last for the whole lesson, across cleared boards.
    env: crate::calc::Env,
}

// ---------------------------------------------------------------------------------- svg

fn svg_paths(group: &usvg::Group, origin: P2, k: f32, out: &mut Vec<Op>) {
    use usvg::tiny_skia_path::{PathSegment as S, Point};
    let hex = |p: &usvg::Paint, a: f32| match p {
        usvg::Paint::Color(c) => Some(format!("#{:02x}{:02x}{:02x}@{:.0}", c.red, c.green, c.blue, a * 100.0)),
        _ => None, // gradients and patterns are skipped
    };
    for node in group.children() {
        if out.len() >= 300 {
            return;
        }
        match node {
            usvg::Node::Group(g) => svg_paths(g, origin, k, out),
            usvg::Node::Path(p) if p.is_visible() => {
                let t = p.abs_transform();
                let map = |q: Point| [origin[0] + k * (t.sx * q.x + t.kx * q.y + t.tx), origin[1] + k * (t.ky * q.x + t.sy * q.y + t.ty)];
                let fill = p.fill().and_then(|f| hex(f.paint(), f.opacity().get()));
                let stroke = p.stroke().and_then(|s| Some((hex(s.paint(), s.opacity().get())?, s.width().get() * k * t.sx.hypot(t.ky))));
                let (color, width) = stroke.unwrap_or_else(|| ("#000000@0".into(), 0.0));
                let mut pts: Vec<P2> = Vec::new();
                let mut flush = |pts: &mut Vec<P2>, closed: bool| {
                    if pts.len() > 1 {
                        out.push(Op::Path { points: std::mem::take(pts), color: Some(color.clone()), width, closed, fill: fill.clone(), dashed: false, smooth: false });
                    }
                    pts.clear();
                };
                for seg in p.data().segments() {
                    match seg {
                        S::MoveTo(a) => {
                            flush(&mut pts, fill.is_some());
                            pts.push(map(a));
                        }
                        S::LineTo(a) => pts.push(map(a)),
                        S::QuadTo(..) | S::CubicTo(..) => {
                            let Some(&p0) = pts.last() else { continue };
                            let (c1, c2, p3) = match seg {
                                S::CubicTo(a, b, c) => (map(a), map(b), map(c)),
                                S::QuadTo(a, b) => {
                                    let (q, e) = (map(a), map(b));
                                    let lift = |p: P2| [p[0] + (q[0] - p[0]) * 2.0 / 3.0, p[1] + (q[1] - p[1]) * 2.0 / 3.0];
                                    (lift(p0), lift(e), e)
                                }
                                _ => continue,
                            };
                            for i in 1..=12 {
                                let s = i as f32 / 12.0;
                                let r = 1.0 - s;
                                let f = |j: usize| r * r * r * p0[j] + 3.0 * r * r * s * c1[j] + 3.0 * r * s * s * c2[j] + s * s * s * p3[j];
                                pts.push([f(0), f(1)]);
                            }
                        }
                        S::Close => flush(&mut pts, true),
                    }
                }
                flush(&mut pts, fill.is_some());
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------------- builders

/// Turn a laid-out box whose top-left corner is (x, y) into drawing ops.
fn emit(b: crate::mathtext::Bx, x: f32, y: f32, c: &str) -> Vec<Op> {
    let base = y + b.asc;
    b.items
        .into_iter()
        .map(|it| match it {
            crate::mathtext::Item::Text { x: tx, base: tb, size, text } => text_c(x + tx, base + tb - size * 0.3, &text, size, c, "left", false),
            crate::mathtext::Item::Line(p) => polyline(p.iter().map(|p| [x + p[0], base + p[1]]).collect(), c, 2.0, false),
        })
        .collect()
}

fn some(s: &str) -> Option<String> {
    Some(s.to_string())
}

fn text_c(x: f32, y: f32, text: &str, size: f32, color: &str, align: &str, bold: bool) -> Op {
    // `y` is the vertical centre of the text; ops store the top.
    Op::Text { x: Some(x), y: Some(y - size * 0.62), text: text.to_string(), size, color: some(color), bold, align: some(align) }
}

fn line(a: P2, b: P2, color: &str, width: f32) -> Op {
    Op::Line { x1: a[0], y1: a[1], x2: b[0], y2: b[1], color: some(color), width, dashed: false }
}

fn dot(c: P2, r: f32, color: &str, open: bool) -> Op {
    Op::Ellipse {
        cx: c[0],
        cy: c[1],
        rx: r,
        ry: r,
        color: some(color),
        width: 2.5,
        fill: if open { some("white@100") } else { Some(format!("{color}@100")) },
        dashed: false,
    }
}

fn polyline(points: Vec<P2>, color: &str, width: f32, dashed: bool) -> Op {
    Op::Path { points, color: some(color), width, closed: false, fill: None, dashed, smooth: false }
}

fn col(c: &Option<String>, default: &str) -> String {
    c.clone().filter(|s| parse_color_alpha(s).is_some()).unwrap_or_else(|| default.to_string())
}

fn palette(i: usize, given: &[String]) -> String {
    given.get(i).filter(|s| parse_color_alpha(s).is_some()).cloned().unwrap_or_else(|| PALETTE[i % PALETTE.len()].to_string())
}

fn deg(a: f32) -> f32 {
    a.to_radians()
}

/// Board point at `angle` degrees (0 = right, 90 = up) and distance `r` from `c`.
fn polar(c: P2, r: f32, angle: f32) -> P2 {
    [c[0] + r * deg(angle).cos(), c[1] - r * deg(angle).sin()]
}

/// Math angle in degrees (0 = right, 90 = up) of the direction a -> b on the board.
fn angle_of(a: P2, b: P2) -> f32 {
    (-(b[1] - a[1])).atan2(b[0] - a[0]).to_degrees()
}

fn align_for(dx: f32) -> &'static str {
    if dx > 0.25 {
        "left"
    } else if dx < -0.25 {
        "right"
    } else {
        "center"
    }
}

fn arc_points(c: P2, r: f32, a0: f32, a1: f32) -> Vec<P2> {
    let span = (a1 - a0).rem_euclid(360.0);
    let n = ((span / 4.0).ceil() as usize).max(2);
    (0..=n).map(|i| polar(c, r, a0 + span * i as f32 / n as f32)).collect()
}

fn target_secs(kind: &str) -> Option<f32> {
    match kind {
        "graph" | "number_line" => Some(1.4),
        "table" | "bar" | "pie" | "polygon" | "regular_polygon" | "triangle" => Some(1.6),
        "beam" | "bode" => Some(4.0),
        "forces" | "mohr" | "timing" => Some(2.5),
        "hatch" => Some(1.2),
        "circle" | "angle" | "node" | "connect" | "dimension" | "point" | "segment" | "label" => Some(1.0),
        _ => None,
    }
}

impl Ctx {
    fn warn(&mut self, msg: impl Into<String>) {
        let m = format!("step {}: {}", self.step, msg.into());
        if !self.warnings.contains(&m) {
            self.warnings.push(m);
        }
    }

    /// Frame for ops that need a graph: the named one, else the most recent.
    fn frame_req(&mut self, graph: &Option<String>, what: &str) -> Option<Frame> {
        let key = graph.clone().or_else(|| self.last.clone());
        match key.as_ref().and_then(|k| self.frames.get(k)) {
            Some(f) => Some(*f),
            None => {
                match graph {
                    Some(g) => self.warn(format!("{what} refers to graph \"{g}\", which does not exist (draw a graph with that id first; a cleared board forgets its graphs)")),
                    None => self.warn(format!("{what} needs a graph first (add a {{\"type\":\"graph\"}} op)")),
                }
                None
            }
        }
    }

    /// Frame for ops that work in board coordinates unless a graph is named.
    fn frame_opt(&mut self, graph: &Option<String>, what: &str) -> Option<Frame> {
        match graph {
            None => None,
            Some(g) => match self.frames.get(g) {
                Some(f) => Some(*f),
                None => {
                    self.warn(format!("{what} refers to graph \"{g}\", which does not exist; it was drawn in board coordinates"));
                    None
                }
            },
        }
    }

    fn expr(&mut self, src: &str, what: &str) -> Option<Expr> {
        match Expr::parse(src) {
            Ok(e) => Some(e),
            Err(m) => {
                self.warn(format!("{what} \"{src}\" could not be read ({m}); write it like x^2 - 3*x + 2 or sin(x)"));
                None
            }
        }
    }

    // ------------------------------------------------------------------ calculations

    /// Run `calc` ops and fill in `{=name}` everywhere else, in the order the ops are written.
    fn resolve(&mut self, op: &Op) -> Op {
        match op {
            Op::Group { id, kind, ops, speed } => {
                let ops: Vec<Op> = ops.iter().map(|o| self.resolve(o)).collect();
                let calc = matches!(ops.as_slice(), [Op::Group { kind: Some(k), .. }] if k == "calc");
                let kind = if calc { Some("calc".to_string()) } else { kind.clone() };
                Op::Group { id: id.clone(), kind, ops, speed: *speed }
            }
            Op::Calc { x, y, code, show, size, color, seed, units } => {
                if let Some(seed) = seed {
                    self.env.seed(*seed);
                }
                let (lines, error) = self.env.run(code);
                if let Some(e) = error {
                    self.warn(format!("calc {e}"));
                }
                let (x, mut y) = (x.unwrap_or(40.0), y.unwrap_or(36.0));
                let mut out = Vec::new();
                if *show {
                    for l in &lines {
                        let value = l.value.show(6);
                        let unit = units.get(&l.name).map(|u| format!(" {u}")).unwrap_or_default();
                        let source = l.source.replace(" * ", " · ").replace('*', "·");
                        let text = if l.source == value { format!("{} = {value}{unit}", l.name) } else { format!("{} = {source} = {value}{unit}", l.name) };
                        out.push(Op::Text { x: Some(x), y: Some(y), text, size: *size, color: color.clone(), bold: false, align: None });
                        y += size * 1.5;
                    }
                }
                Op::Group { id: None, kind: Some("calc".into()), ops: out, speed: 1.0 }
            }
            other => self.fill(other),
        }
    }

    fn fill_text(&mut self, text: &str) -> String {
        let mut problems = Vec::new();
        let out = crate::calc::substitute(text, &self.env, &mut problems);
        problems.into_iter().for_each(|p| self.warn(p));
        out
    }

    /// Fill `{=name}` in every string of an op.
    fn fill(&mut self, op: &Op) -> Op {
        let Ok(mut v) = serde_json::to_value(op) else { return op.clone() };
        if !v.to_string().contains("{=") {
            return op.clone();
        }
        self.fill_value(&mut v, matches!(op, Op::Plot { .. } | Op::Area { .. } | Op::Param { .. }), false);
        serde_json::from_value(v).unwrap_or_else(|_| op.clone())
    }

    fn fill_value(&mut self, v: &mut serde_json::Value, curve: bool, formula: bool) {
        use serde_json::Value;
        match v {
            Value::String(s) if s.contains("{=") => {
                // inside a formula, keep the sign together with the number: (-2)^2, not -2^2
                let src = if formula { s.replace("{=", "({=").replace('}', "})") } else { s.clone() };
                *s = self.fill_text(&src);
            }
            Value::Array(a) => a.iter_mut().for_each(|x| self.fill_value(x, curve, formula)),
            Value::Object(o) => {
                for (k, x) in o.iter_mut() {
                    let formula = curve && matches!(k.as_str(), "expr" | "expr2" | "x" | "y");
                    self.fill_value(x, curve, formula);
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------ top level

    fn top(&mut self, op: &Op, auto_id: String) -> Op {
        if op.is_edit() {
            return op.clone();
        }
        match op {
            Op::Group { id, kind, ops, speed } => {
                if ops.len() == 1 && ops[0].is_edit() {
                    return op.clone(); // an edit that was given its own id (e.g. a mark)
                }
                let mut inner = Vec::new();
                for c in ops {
                    inner.extend(self.expand(c, id.as_deref()));
                }
                let single = if ops.len() == 1 { Some(ops[0].kind()) } else { None };
                let kind = kind.clone().or(single.map(str::to_string));
                let speed = match single.and_then(target_secs) {
                    Some(t) if ops[0].is_high_level() => (inner.iter().map(Op::duration).sum::<f32>() / t).max(1.0),
                    _ => *speed,
                };
                Op::Group { id: Some(id.clone().unwrap_or(auto_id)), kind, ops: inner, speed }
            }
            other => {
                let inner = self.expand(other, None);
                let kind = other.kind();
                let speed = match target_secs(kind) {
                    Some(t) if other.is_high_level() => (inner.iter().map(Op::duration).sum::<f32>() / t).max(1.0),
                    _ => 1.0,
                };
                Op::Group { id: Some(auto_id), kind: some(kind), ops: inner, speed }
            }
        }
    }

    fn expand(&mut self, op: &Op, id: Option<&str>) -> Vec<Op> {
        match op {
            Op::Group { id: gid, kind, ops, speed } => {
                let mut inner = Vec::new();
                for c in ops {
                    inner.extend(self.expand(c, gid.as_deref().or(id)));
                }
                vec![Op::Group { id: gid.clone(), kind: kind.clone(), ops: inner, speed: *speed }]
            }
            Op::Path { points, color, width, closed, fill, dashed, smooth: true } => {
                let pts = catmull_rom(points, *closed, 8);
                vec![Op::Path { points: pts, color: color.clone(), width: *width, closed: *closed, fill: fill.clone(), dashed: *dashed, smooth: false }]
            }
            Op::Graph { .. } => self.graph(id, op),
            Op::Math { .. } => self.math(op),
            Op::Mech { x, y, spec } => self.figure(crate::mech::draw(spec), *x, *y),
            Op::Kmap { x, y, vars, ones, dontcare } => self.figure(crate::ece::kmap(vars, ones, dontcare, 24.0), *x, *y),
            Op::Smith { x, y, r, xl, z0 } => {
                let z0 = z0.filter(|z| *z > 0.0).unwrap_or(50.0);
                self.figure(crate::ece::smith(r / z0, xl / z0, 200.0), *x, *y)
            }
            Op::Plot { .. } => self.plot(op),
            Op::Param { .. } => self.param(op),
            Op::Area { .. } => self.area(op),
            Op::Point { .. } => self.point(op),
            Op::Segment { .. } => self.segment(op),
            Op::Label { .. } => self.label(op),
            Op::Polygon { .. } => self.polygon(op),
            Op::RegularPolygon { .. } => self.regular_polygon(op),
            Op::Triangle { .. } => self.triangle(op),
            Op::Circle { .. } => self.circle(op),
            Op::Angle { .. } => self.angle(op),
            Op::NumberLine { .. } => self.number_line(op),
            Op::Table { .. } => self.table(op),
            Op::Venn { .. } => self.venn(op),
            Op::Component { .. } => self.component(op),
            Op::Device { .. } => self.device(op),
            Op::Model3d { .. } => self.model3d(op),
            Op::Solid { .. } => self.solid(op),
            Op::Shape { .. } => self.shape(op),
            Op::Svg { .. } => self.svg(op),
            Op::Timeline { .. } => self.timeline(op),
            Op::Bar { .. } => self.bar(op),
            Op::Pie { .. } => self.pie(op),
            Op::Node { .. } => self.node(id, op),
            Op::Connect { .. } => self.connect(op),
            Op::Dimension { .. } => self.dimension(op),
            Op::Beam { .. } => self.beam(op),
            Op::Forces { .. } => self.forces(op),
            Op::Mohr { .. } => self.mohr(op),
            Op::Bode { .. } => self.bode(op),
            Op::Timing { .. } => self.timing(op),
            Op::Hatch { .. } => self.hatch(op),
            other => vec![other.clone()],
        }
    }

    // ------------------------------------------------------------------ graph

    fn graph(&mut self, id: Option<&str>, op: &Op) -> Vec<Op> {
        let Op::Graph { x, y, w, h, xmin, xmax, ymin, ymax, xstep, ystep, grid, axes, ticks, xlabel, ylabel, title, xlog, ylog } = op else { return vec![] };
        let (w, h) = (w.unwrap_or(GRAPH_W).clamp(80.0, BOARD_W), h.unwrap_or(GRAPH_H).clamp(60.0, BOARD_H));
        let (px, py) = (x.unwrap_or((BOARD_W - w) / 2.0), y.unwrap_or(70.0));
        let (mut x0, mut x1, mut y0, mut y1) = (*xmin, *xmax, *ymin, *ymax);
        if x0 > x1 {
            std::mem::swap(&mut x0, &mut x1);
        }
        if y0 > y1 {
            std::mem::swap(&mut y0, &mut y1);
        }
        if (x1 - x0).abs() < 1e-9 {
            self.warn("graph has xmin = xmax; widened it");
            x0 -= 1.0;
            x1 += 1.0;
        }
        if (y1 - y0).abs() < 1e-9 {
            self.warn("graph has ymin = ymax; widened it");
            y0 -= 1.0;
            y1 += 1.0;
        }
        let (xlog, ylog) = (*xlog, *ylog);
        for (log, lo, hi, axis) in [(xlog, &mut x0, &mut x1, "x"), (ylog, &mut y0, &mut y1, "y")] {
            if log && (*lo <= 0.0 || *hi <= 0.0) {
                self.warn(format!("a log {axis} axis needs {axis}min and {axis}max above zero; adjusted them"));
                (*lo, *hi) = log_limits(*lo, *hi);
            }
        }
        let f = Frame { px, py, w, h, xmin: x0, xmax: x1, ymin: y0, ymax: y1, xlog, ylog };
        let key = match id {
            Some(i) => i.to_string(),
            None => {
                self.graph_counter += 1;
                format!("_graph{}", self.graph_counter)
            }
        };
        self.frames.insert(key.clone(), f);
        self.last = Some(key);

        let xs = xstep.filter(|s| *s > 0.0).unwrap_or_else(|| nice_step(x1 - x0, (w / 70.0) as usize));
        let ys = ystep.filter(|s| *s > 0.0).unwrap_or_else(|| nice_step(y1 - y0, (h / 55.0) as usize));
        let tick_vals = |lo: f64, hi: f64, step: f64| -> Vec<f64> {
            let mut v = Vec::new();
            let mut k = (lo / step).ceil();
            while k * step <= hi + step * 1e-9 && v.len() < 60 {
                v.push((k * step * 1e9).round() / 1e9);
                k += 1.0;
            }
            v
        };
        let ticks_of = |lo: f64, hi: f64, step: f64, log: bool| -> (Vec<(f64, String)>, Vec<f64>) {
            if log {
                log_ticks(lo, hi)
            } else {
                (tick_vals(lo, hi, step).into_iter().map(|v| (v, fmt_num(v))).collect(), vec![])
            }
        };
        let (xt, x_minor) = ticks_of(x0, x1, xs, xlog);
        let (yt, y_minor) = ticks_of(y0, y1, ys, ylog);
        let mut out = Vec::new();

        if *grid {
            for v in xt.iter().map(|t| t.0).chain(x_minor) {
                out.push(line([f.sx(v), py], [f.sx(v), py + h], GRID_HEX, 1.0));
            }
            for v in yt.iter().map(|t| t.0).chain(y_minor) {
                out.push(line([px, f.sy(v)], [px + w, f.sy(v)], GRID_HEX, 1.0));
            }
        }
        out.push(Op::Rect { x: px, y: py, w, h, color: some(FRAME_HEX), width: 1.5, fill: None, dashed: false });

        // With a log axis the labels stay on the frame, out of the way of the curves.
        let framed = xlog || ylog;
        let ax = if !framed && x0 <= 0.0 && 0.0 <= x1 { f.sx(0.0) } else { px };
        let ay = if !framed && y0 <= 0.0 && 0.0 <= y1 { f.sy(0.0) } else { py + h };
        if *axes {
            out.push(Op::Arrow { x1: px, y1: ay, x2: px + w, y2: ay, color: some("black"), width: 2.5, dashed: false });
            out.push(Op::Arrow { x1: ax, y1: py + h, x2: ax, y2: py, color: some("black"), width: 2.5, dashed: false });
        }
        if *ticks {
            let origin_cross = !framed && (ax - f.sx(0.0)).abs() < 0.5 && (ay - f.sy(0.0)).abs() < 0.5;
            for (v, text) in &xt {
                if v.abs() < 1e-9 && origin_cross {
                    continue;
                }
                out.push(line([f.sx(*v), ay - 5.0], [f.sx(*v), ay + 5.0], "black", 2.0));
                out.push(text_c(f.sx(*v), ay + 19.0, text, 16.0, TICK_HEX, "center", false));
            }
            for (v, text) in &yt {
                if v.abs() < 1e-9 && origin_cross {
                    continue;
                }
                out.push(line([ax - 5.0, f.sy(*v)], [ax + 5.0, f.sy(*v)], "black", 2.0));
                out.push(text_c(ax - 9.0, f.sy(*v), text, 16.0, TICK_HEX, "right", false));
            }
            if origin_cross && xt.iter().any(|t| t.0.abs() < 1e-9) {
                out.push(text_c(ax - 9.0, ay + 17.0, "0", 16.0, TICK_HEX, "right", false));
            }
        }
        if let Some(t) = title {
            let ty = if ylabel.is_some() { py - 40.0 } else { py - 20.0 };
            out.push(text_c(px + w / 2.0, ty, t, 24.0, INK_HEX, "center", true));
        }
        if let Some(l) = xlabel {
            out.push(text_c((px + w + 8.0).min(BOARD_W - 60.0), ay.min(py + h - 6.0), l, 20.0, INK_HEX, "left", false));
        }
        if let Some(l) = ylabel {
            out.push(text_c(ax, py - 18.0, l, 20.0, INK_HEX, "center", false));
        }
        out
    }

    // ------------------------------------------------------------------ curves

    fn curve_ops(&mut self, f: &Frame, pts: Vec<Option<(f64, f64)>>, color: &str, width: f32, dashed: bool, label: &Option<String>, what: &str) -> Vec<Op> {
        let pts: Vec<Option<(f64, f64)>> = pts.into_iter().map(|p| p.and_then(|p| f.to_axis(p))).collect();
        let lines = clip_polyline(&pts, f.win());
        if lines.is_empty() {
            self.warn(format!("{what} is not visible inside the graph window (check the expression, domain and axis ranges)"));
            return vec![];
        }
        let mut out = Vec::new();
        for l in &lines {
            out.push(polyline(l.iter().map(|p| f.from_axis(*p)).collect(), color, width, dashed));
        }
        if let Some(text) = label {
            if let Some(last) = lines.last().and_then(|l| l.last()) {
                let p = f.from_axis(*last);
                let near_right = p[0] > f.px + f.w - 90.0;
                let (dx, align) = if near_right { (-6.0, "right") } else { (8.0, "left") };
                let dy = if p[1] < f.py + 24.0 { 16.0 } else { -16.0 };
                out.push(text_c(p[0] + dx, p[1] + dy, text, 20.0, color, align, true));
            }
        }
        out
    }

    fn plot(&mut self, op: &Op) -> Vec<Op> {
        let Op::Plot { graph, expr, domain, color, width, dashed, label, samples } = op else { return vec![] };
        let Some(f) = self.frame_req(graph, "plot") else { return vec![] };
        let Some(e) = self.expr(expr, "plot expression") else { return vec![] };
        let [mut a, mut b] = domain.unwrap_or([f.xmin, f.xmax]);
        if a > b {
            std::mem::swap(&mut a, &mut b);
        }
        let n = samples.unwrap_or(500).clamp(20, 3000);
        let mut pts: Vec<Option<(f64, f64)>> = Vec::with_capacity(n + 8);
        let mut prev: Option<(f64, f64)> = None;
        for i in 0..=n {
            let x = f.sample_x(a, b, i, n);
            let y = e.eval(x);
            if !y.is_finite() {
                pts.push(None);
                prev = None;
                continue;
            }
            // A jump from far above the window to far below (tan, 1/x ...) is an asymptote: break the curve.
            if let Some(p) = prev {
                if (p.1 > f.ymax && y < f.ymin) || (p.1 < f.ymin && y > f.ymax) {
                    pts.push(None);
                }
            }
            pts.push(Some((x, y)));
            prev = Some((x, y));
        }
        let color = col(color, "blue");
        self.curve_ops(&f, pts, &color, *width, *dashed, label, &format!("plot \"{expr}\""))
    }

    fn param(&mut self, op: &Op) -> Vec<Op> {
        let Op::Param { graph, x, y, t, color, width, dashed, label, samples } = op else { return vec![] };
        let Some(f) = self.frame_req(graph, "param") else { return vec![] };
        let Some(ex) = self.expr(x, "param x(t)") else { return vec![] };
        let Some(ey) = self.expr(y, "param y(t)") else { return vec![] };
        let [a, b] = t.unwrap_or([0.0, std::f64::consts::TAU]);
        let n = samples.unwrap_or(400).clamp(20, 3000);
        let pts: Vec<Option<(f64, f64)>> = (0..=n)
            .map(|i| {
                let tv = a + (b - a) * i as f64 / n as f64;
                let (px, py) = (ex.eval3(tv, tv, 0.0), ey.eval3(tv, tv, 0.0));
                (px.is_finite() && py.is_finite()).then_some((px, py))
            })
            .collect();
        let color = col(color, "blue");
        self.curve_ops(&f, pts, &color, *width, *dashed, label, "param curve")
    }

    fn area(&mut self, op: &Op) -> Vec<Op> {
        let Op::Area { graph, expr, expr2, from, to, color } = op else { return vec![] };
        let Some(f) = self.frame_req(graph, "area") else { return vec![] };
        let Some(e1) = self.expr(expr, "area expression") else { return vec![] };
        let e2 = match expr2 {
            Some(s) => match self.expr(s, "area second expression") {
                Some(e) => e,
                None => return vec![],
            },
            None => Expr::parse("0").unwrap(),
        };
        let (mut a, mut b) = (from.unwrap_or(f.xmin), to.unwrap_or(f.xmax));
        if a > b {
            std::mem::swap(&mut a, &mut b);
        }
        let n = 160;
        let clamp = |y: f64| y.clamp(f.ymin, f.ymax);
        let mut top = Vec::new();
        let mut bot = Vec::new();
        for i in 0..=n {
            let x = f.sample_x(a, b, i, n);
            let (y1, y2) = (e1.eval(x), e2.eval(x));
            if y1.is_finite() && y2.is_finite() {
                top.push(f.pt(x, clamp(y1)));
                bot.push(f.pt(x, clamp(y2)));
            }
        }
        if top.len() < 3 {
            self.warn("area has no finite values between from and to");
            return vec![];
        }
        bot.reverse();
        top.extend(bot);
        let c = col(color, "blue");
        vec![Op::Path { points: top, color: some(&c), width: 1.0, closed: true, fill: some(&c), dashed: false, smooth: false }]
    }

    // ------------------------------------------------------------------ points, segments, labels

    fn map(&mut self, graph: &Option<String>, what: &str, x: f64, y: f64) -> P2 {
        match self.frame_opt(graph, what) {
            Some(f) => {
                if f.to_axis((x, y)).is_none() {
                    self.warn(format!("{what} at ({}, {}) is not positive, so it cannot be placed on a log axis", fmt_num(x), fmt_num(y)));
                }
                f.pt(x, y)
            }
            None => [x as f32, y as f32],
        }
    }

    fn point(&mut self, op: &Op) -> Vec<Op> {
        let Op::Point { graph, x, y, label, coords, color, open, size, pos } = op else { return vec![] };
        let p = self.map(graph, "point", *x, *y);
        let c = col(color, "red");
        let r = size.clamp(2.0, 20.0);
        let mut out = vec![dot(p, r, &c, *open)];
        let text = label.clone().or_else(|| coords.then(|| format!("({}, {})", fmt_num(*x), fmt_num(*y))));
        if let Some(t) = text.filter(|t| !t.is_empty()) {
            let (dx, dy): (f32, f32) = match pos.as_deref().unwrap_or("ne").to_ascii_lowercase().as_str() {
                "n" => (0.0, -1.0),
                "s" => (0.0, 1.0),
                "e" => (1.0, 0.0),
                "w" => (-1.0, 0.0),
                "se" => (0.7, 0.7),
                "sw" => (-0.7, 0.7),
                "nw" => (-0.7, -0.7),
                _ => (0.7, -0.7),
            };
            let d = r + 10.0;
            out.push(text_c(p[0] + dx * d, p[1] + dy * (d + 2.0), &t, 19.0, &c, align_for(dx), false));
        }
        out
    }

    fn segment(&mut self, op: &Op) -> Vec<Op> {
        let Op::Segment { graph, x1, y1, x2, y2, color, width, dashed, arrow, label } = op else { return vec![] };
        let a = self.map(graph, "segment", *x1, *y1);
        let b = self.map(graph, "segment", *x2, *y2);
        let c = col(color, "black");
        let mut out = vec![if *arrow {
            Op::Arrow { x1: a[0], y1: a[1], x2: b[0], y2: b[1], color: some(&c), width: *width, dashed: *dashed }
        } else {
            Op::Line { x1: a[0], y1: a[1], x2: b[0], y2: b[1], color: some(&c), width: *width, dashed: *dashed }
        }];
        if let Some(t) = label.as_ref().filter(|t| !t.is_empty()) {
            let (mx, my) = ((a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0);
            let u = unit(a, b);
            let mut n = [-u[1], u[0]];
            if n[1] > 0.0 {
                n = [-n[0], -n[1]];
            }
            out.push(text_c(mx + n[0] * 18.0, my + n[1] * 18.0, t, 20.0, &c, "center", false));
        }
        out
    }

    fn label(&mut self, op: &Op) -> Vec<Op> {
        let Op::Label { graph, x, y, text, size, color, align, bold } = op else { return vec![] };
        let p = self.map(graph, "label", *x, *y);
        let c = col(color, INK_HEX);
        vec![text_c(p[0], p[1], text, size.clamp(8.0, 80.0), &c, align.as_deref().unwrap_or("left"), *bold)]
    }

    // ------------------------------------------------------------------ polygons

    #[allow(clippy::too_many_arguments)]
    fn decorate(
        &mut self,
        pts: &[P2],
        labels: &[String],
        side_labels: &[String],
        angle_labels: &[String],
        right_angles: &[usize],
        equal_sides: &[Vec<usize>],
        fill: &Option<String>,
        color: &str,
        width: f32,
        size: f32,
        dashed: bool,
    ) -> Vec<Op> {
        let n = pts.len();
        if n < 3 {
            self.warn("a polygon needs at least 3 points");
            return vec![];
        }
        let mut out = vec![Op::Path { points: pts.to_vec(), color: some(color), width, closed: true, fill: fill.clone(), dashed, smooth: false }];
        let c = centroid(pts);
        let size = size.clamp(10.0, 60.0);
        let shortest = (0..n).map(|i| dist(pts[i], pts[(i + 1) % n])).fold(f32::MAX, f32::min);

        for (i, l) in labels.iter().enumerate().take(n) {
            if l.is_empty() {
                continue;
            }
            let u = unit(c, pts[i]);
            out.push(text_c(pts[i][0] + u[0] * size * 0.95, pts[i][1] + u[1] * size * 0.95, l, size, INK_HEX, "center", true));
        }
        for (i, l) in side_labels.iter().enumerate().take(n) {
            if l.is_empty() {
                continue;
            }
            let (p, q) = (pts[i], pts[(i + 1) % n]);
            let mid = [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0];
            let t = unit(p, q);
            let mut nrm = [t[1], -t[0]];
            if nrm[0] * (mid[0] - c[0]) + nrm[1] * (mid[1] - c[1]) < 0.0 {
                nrm = [-nrm[0], -nrm[1]];
            }
            let off = size * 0.9 + (l.chars().count() as f32 * size * 0.12) * nrm[0].abs();
            out.push(text_c(mid[0] + nrm[0] * off, mid[1] + nrm[1] * off, l, size * 0.9, color, "center", false));
        }
        for (i, l) in angle_labels.iter().enumerate().take(n) {
            if l.is_empty() {
                continue;
            }
            let (prev, v, next) = (pts[(i + n - 1) % n], pts[i], pts[(i + 1) % n]);
            let (an, ap) = (angle_of(v, next), angle_of(v, prev));
            let diff = (ap - an).rem_euclid(360.0);
            let (s, e, span) = if diff <= 180.0 { (an, ap, diff) } else { (ap, an, 360.0 - diff) };
            let r = (shortest * 0.35).clamp(14.0, 30.0);
            out.push(Op::Arc { cx: v[0], cy: v[1], r, start: s, end: e, color: some(color), width: 2.0 });
            let mid = polar(v, r + size * 0.8, s + span / 2.0);
            out.push(text_c(mid[0], mid[1], l, size * 0.8, color, "center", false));
        }
        for &i in right_angles {
            if i >= n {
                continue;
            }
            let (prev, v, next) = (pts[(i + n - 1) % n], pts[i], pts[(i + 1) % n]);
            let (u1, u2) = (unit(v, prev), unit(v, next));
            let s = (shortest * 0.3).clamp(10.0, 18.0);
            let a = [v[0] + u1[0] * s, v[1] + u1[1] * s];
            let b = [a[0] + u2[0] * s, a[1] + u2[1] * s];
            let c2 = [v[0] + u2[0] * s, v[1] + u2[1] * s];
            out.push(polyline(vec![a, b, c2], color, 2.0, false));
        }
        for (k, group) in equal_sides.iter().enumerate() {
            let ticks = (k + 1).min(4);
            for &i in group {
                if i >= n {
                    continue;
                }
                let (p, q) = (pts[i], pts[(i + 1) % n]);
                let mid = [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0];
                let t = unit(p, q);
                let nrm = [-t[1], t[0]];
                for j in 0..ticks {
                    let off = (j as f32 - (ticks as f32 - 1.0) / 2.0) * 7.0;
                    let m = [mid[0] + t[0] * off, mid[1] + t[1] * off];
                    out.push(line([m[0] - nrm[0] * 7.0, m[1] - nrm[1] * 7.0], [m[0] + nrm[0] * 7.0, m[1] + nrm[1] * 7.0], color, 2.0));
                }
            }
        }
        out
    }

    fn polygon(&mut self, op: &Op) -> Vec<Op> {
        let Op::Polygon { graph, points, labels, side_labels, angle_labels, right_angles, equal_sides, fill, color, width, size, dashed } = op else { return vec![] };
        let pts: Vec<P2> = points.iter().map(|p| self.map(graph, "polygon", p[0], p[1])).collect();
        let c = col(color, "blue");
        self.decorate(&pts, labels, side_labels, angle_labels, right_angles, equal_sides, fill, &c, *width, *size, *dashed)
    }

    fn regular_polygon(&mut self, op: &Op) -> Vec<Op> {
        let Op::RegularPolygon { cx, cy, r, n, rotation, labels, side_labels, fill, color, width, size } = op else { return vec![] };
        let n = (*n).clamp(3, 24);
        let pts: Vec<P2> = (0..n).map(|i| polar([*cx, *cy], *r, *rotation + 360.0 * i as f32 / n as f32)).collect();
        let c = col(color, "blue");
        self.decorate(&pts, labels, side_labels, &[], &[], &[], fill, &c, *width, *size, false)
    }

    fn triangle(&mut self, op: &Op) -> Vec<Op> {
        let Op::Triangle { sides, x, y, w, h, labels, side_labels, show_sides, angle_labels, fill, color, width, size } = op else { return vec![] };
        if sides.len() != 3 || sides.iter().any(|s| !s.is_finite() || *s <= 0.0) {
            self.warn("triangle needs \"sides\": [a, b, c] with three positive numbers");
            return vec![];
        }
        let (a, b, c) = (sides[0], sides[1], sides[2]);
        if a + b <= c * (1.0 + 1e-9) || a + c <= b * (1.0 + 1e-9) || b + c <= a * (1.0 + 1e-9) {
            self.warn(format!("triangle sides {a}, {b}, {c} cannot form a triangle (the two shorter sides must add up to more than the longest)"));
            return vec![];
        }
        // A = (0,0), B = (c,0), C above the base. a = BC, b = CA, c = AB.
        let cx = (b * b + c * c - a * a) / (2.0 * c);
        let cy = (b * b - cx * cx).max(0.0).sqrt();
        let raw = [[0.0f64, 0.0], [c, 0.0], [cx, cy]];
        let (minx, maxx) = (raw.iter().map(|p| p[0]).fold(f64::MAX, f64::min), raw.iter().map(|p| p[0]).fold(f64::MIN, f64::max));
        let (bw, bh) = (w.unwrap_or(400.0), h.unwrap_or(300.0));
        let (bx, by) = (x.unwrap_or((BOARD_W - bw) / 2.0), y.unwrap_or(150.0));
        let m = size * 1.8;
        let s = (((bw - 2.0 * m) as f64) / (maxx - minx)).min(((bh - 2.0 * m) as f64) / cy.max(1e-9)).max(1.0);
        let ox = bx as f64 + bw as f64 / 2.0 - (minx + maxx) / 2.0 * s;
        let oy = by as f64 + bh as f64 / 2.0 + cy / 2.0 * s;
        let pts: Vec<P2> = raw.iter().map(|p| [(ox + p[0] * s) as f32, (oy - p[1] * s) as f32]).collect();

        let names: Vec<String> = if labels.is_empty() { vec!["A".into(), "B".into(), "C".into()] } else { labels.clone() };
        // side i of the polygon runs from vertex i to i+1: AB = c, BC = a, CA = b.
        let mut sl = vec![String::new(); 3];
        if *show_sides || !side_labels.is_empty() {
            let given = |i: usize, default: f64| side_labels.get(i).cloned().unwrap_or_else(|| fmt_num(default));
            sl = vec![given(2, c), given(0, a), given(1, b)];
            if !*show_sides && side_labels.is_empty() {
                sl = vec![String::new(); 3];
            }
        }
        let tol = 1e-6 * a.max(b).max(c).powi(2);
        let mut right = Vec::new();
        if (a * a + b * b - c * c).abs() < tol {
            right.push(2);
        }
        if (b * b + c * c - a * a).abs() < tol {
            right.push(0);
        }
        if (a * a + c * c - b * b).abs() < tol {
            right.push(1);
        }
        // Right-angle squares replace an arc label at that vertex.
        let mut al = angle_labels.clone();
        for &i in &right {
            if i < al.len() && al[i].trim() == "90°" {
                al[i] = String::new();
            }
        }
        let col_s = col(color, "blue");
        self.decorate(&pts, &names, &sl, &al, &right, &[], fill, &col_s, *width, *size, false)
    }

    // ------------------------------------------------------------------ circles and angles

    fn circle(&mut self, op: &Op) -> Vec<Op> {
        let Op::Circle { graph, cx, cy, r, fill, color, width, label, show_center, radius_label, radius_angle, size } = op else { return vec![] };
        let f = self.frame_opt(graph, "circle");
        if f.is_some_and(|f| f.xlog || f.ylog) {
            self.warn("circle cannot be drawn on a graph with a log axis");
            return vec![];
        }
        let c = f.map_or([*cx as f32, *cy as f32], |f| f.pt(*cx, *cy));
        let (sx, sy) = f.map_or((1.0, 1.0), |f| f.scale());
        let (rx, ry) = ((*r as f32 * sx).abs(), (*r as f32 * sy).abs());
        if rx < 1.0 || ry < 1.0 {
            self.warn("circle radius is too small to draw");
            return vec![];
        }
        let colr = col(color, "blue");
        let mut out = vec![Op::Ellipse { cx: c[0], cy: c[1], rx, ry, color: some(&colr), width: *width, fill: fill.clone(), dashed: false }];
        if *show_center || label.is_some() || radius_label.is_some() {
            out.push(dot(c, 4.0, &colr, false));
        }
        if let Some(l) = label.as_ref().filter(|l| !l.is_empty()) {
            out.push(text_c(c[0] - 10.0, c[1] + 14.0, l, *size, INK_HEX, "right", true));
        }
        if let Some(rl) = radius_label {
            let a = *radius_angle;
            let end = [c[0] + rx * deg(a).cos(), c[1] - ry * deg(a).sin()];
            out.push(line(c, end, &colr, 2.5));
            if !rl.is_empty() {
                let mid = [(c[0] + end[0]) / 2.0, (c[1] + end[1]) / 2.0];
                out.push(text_c(mid[0] + 6.0, mid[1] - *size * 0.9, rl, *size, &colr, "left", false));
            }
        }
        out
    }

    fn angle(&mut self, op: &Op) -> Vec<Op> {
        let Op::Angle { x, y, start, end, r, label, color, width, size } = op else { return vec![] };
        let c = col(color, "red");
        let v = [*x, *y];
        let mut out = vec![Op::Arc { cx: *x, cy: *y, r: *r, start: *start, end: *end, color: some(&c), width: *width }];
        if let Some(l) = label.as_ref().filter(|l| !l.is_empty()) {
            let span = (*end - *start).rem_euclid(360.0);
            let p = polar(v, *r + size * 0.9, *start + span / 2.0);
            out.push(text_c(p[0], p[1], l, *size, &c, "center", false));
        }
        out
    }

    // ------------------------------------------------------------------ number line

    fn number_line(&mut self, op: &Op) -> Vec<Op> {
        let Op::NumberLine { x, y, w, min, max, step, marks, ranges, size } = op else { return vec![] };
        let (mut lo, mut hi) = (*min, *max);
        if lo > hi {
            std::mem::swap(&mut lo, &mut hi);
        }
        if (hi - lo).abs() < 1e-9 {
            hi = lo + 1.0;
        }
        let w = w.clamp(100.0, BOARD_W - 20.0);
        let (x0, y0) = (x.unwrap_or((BOARD_W - w) / 2.0), y.unwrap_or(200.0));
        let sx = |v: f64| x0 + ((v - lo) / (hi - lo)) as f32 * w;
        let st = step.filter(|s| *s > 0.0).unwrap_or_else(|| nice_step(hi - lo, 10));
        let mut out = vec![line([x0, y0], [x0 + w, y0], "black", 3.0)];
        out.push(Op::Arrow { x1: x0 + 3.0, y1: y0, x2: x0, y2: y0, color: some("black"), width: 3.0, dashed: false });
        out.push(Op::Arrow { x1: x0 + w - 3.0, y1: y0, x2: x0 + w, y2: y0, color: some("black"), width: 3.0, dashed: false });
        let mut k = (lo / st).ceil();
        let mut count = 0;
        while k * st <= hi + st * 1e-9 && count < 60 {
            let v = k * st;
            out.push(line([sx(v), y0 - 8.0], [sx(v), y0 + 8.0], "black", 2.0));
            out.push(text_c(sx(v), y0 + 28.0, &fmt_num((v * 1e9).round() / 1e9), *size, TICK_HEX, "center", false));
            k += 1.0;
            count += 1;
        }
        for r in ranges {
            let c = col(&r.color, "blue");
            let xa = r.from.map_or(x0, |v| sx(v.clamp(lo, hi)));
            let xb = r.to.map_or(x0 + w, |v| sx(v.clamp(lo, hi)));
            out.push(line([xa, y0], [xb, y0], &c, 7.0));
            if r.from.is_none() {
                out.push(Op::Arrow { x1: x0 + 16.0, y1: y0, x2: x0 - 2.0, y2: y0, color: some(&c), width: 4.0, dashed: false });
            } else {
                out.push(dot([xa, y0], 8.0, &c, r.open_from));
            }
            if r.to.is_none() {
                out.push(Op::Arrow { x1: x0 + w - 16.0, y1: y0, x2: x0 + w + 2.0, y2: y0, color: some(&c), width: 4.0, dashed: false });
            } else {
                out.push(dot([xb, y0], 8.0, &c, r.open_to));
            }
        }
        for m in marks {
            let c = col(&m.color, "red");
            let p = [sx(m.at.clamp(lo, hi)), y0];
            out.push(dot(p, 8.0, &c, m.open));
            let l = m.label.clone().unwrap_or_else(|| fmt_num(m.at));
            if !l.is_empty() {
                out.push(text_c(p[0], y0 - 30.0, &l, *size, &c, "center", true));
            }
        }
        out
    }

    // ------------------------------------------------------------------ table

    fn table(&mut self, op: &Op) -> Vec<Op> {
        let Op::Table { x, y, rows, col_w, row_h, header, size, color, highlight_rows } = op else { return vec![] };
        let cols = rows.iter().map(Vec::len).max().unwrap_or(0).min(8);
        let nrows = rows.len().min(14);
        if cols == 0 || nrows == 0 {
            self.warn("table has no cells");
            return vec![];
        }
        let size = size.clamp(10.0, 40.0);
        let c = col(color, INK_HEX);
        let rh = row_h.unwrap_or(size * 1.7);
        let widths: Vec<f32> = (0..cols)
            .map(|j| col_w.unwrap_or_else(|| (rows.iter().take(nrows).map(|r| r.get(j).map_or(0, |s| s.chars().count())).max().unwrap_or(1) as f32 * size * 0.6 + 28.0).max(60.0)))
            .collect();
        let total_w: f32 = widths.iter().sum();
        let (x0, y0) = (x.unwrap_or(MARGIN_X), y.unwrap_or(MARGIN_Y));
        let mut out = vec![Op::Rect { x: x0, y: y0, w: total_w, h: rh * nrows as f32, color: some(&c), width: 2.0, fill: None, dashed: false }];
        for i in 0..nrows {
            let tint = if highlight_rows.contains(&i) { "yellow@45" } else if *header && i == 0 { "lightblue@50" } else { continue };
            out.insert(0, Op::Rect { x: x0, y: y0 + rh * i as f32, w: total_w, h: rh, color: some("#00000000"), width: 0.0, fill: some(tint), dashed: false });
        }
        for i in 1..nrows {
            let yy = y0 + rh * i as f32;
            let thick = *header && i == 1;
            out.push(line([x0, yy], [x0 + total_w, yy], &c, if thick { 3.5 } else { 1.5 }));
        }
        let mut xx = x0;
        for (j, wj) in widths.iter().enumerate() {
            if j > 0 {
                out.push(line([xx, y0], [xx, y0 + rh * nrows as f32], &c, 1.5));
            }
            for (i, row) in rows.iter().take(nrows).enumerate() {
                if let Some(cell) = row.get(j).filter(|s| !s.is_empty()) {
                    out.push(text_c(xx + wj / 2.0, y0 + rh * (i as f32 + 0.5), cell, size, &c, "center", *header && i == 0));
                }
            }
            xx += wj;
        }
        out
    }

    /// SVG shapes become ordinary paths, so they animate, zoom, move and recolour like the rest.
    fn svg(&mut self, op: &Op) -> Vec<Op> {
        let Op::Svg { x, y, w, svg } = op else { return vec![] };
        if svg.len() > 20_000 {
            self.warn("svg is too long");
            return vec![];
        }
        let tree = match usvg::Tree::from_str(svg, &usvg::Options::default()) {
            Ok(t) => t,
            Err(e) => {
                self.warn(format!("bad svg: {e}"));
                return vec![];
            }
        };
        let k = w.unwrap_or(400.0).clamp(40.0, 940.0) / tree.size().width();
        let origin = [x.unwrap_or(MARGIN_X), y.unwrap_or(MARGIN_Y)];
        let mut out = Vec::new();
        svg_paths(tree.root(), origin, k, &mut out);
        if out.is_empty() {
            self.warn("svg has no drawable shapes (xmlns is required; <text> is not supported)");
        }
        out
    }

    /// Two-terminal circuit symbol between two points ("ground" and "junction" need only one).
    fn component(&mut self, op: &Op) -> Vec<Op> {
        let Op::Component { kind, x1, y1, x2, y2, label } = op else { return vec![] };
        let a = [*x1, *y1];
        let b = [x2.unwrap_or(*x1), y2.unwrap_or(*y1)];
        let k = kind.to_ascii_lowercase();
        if k == "junction" {
            return vec![dot(a, 5.0, INK_HEX, false)];
        }
        if k == "ground" {
            let mut out = vec![line(a, [a[0], a[1] + 16.0], INK_HEX, 2.5)];
            for (i, w) in [18.0, 12.0, 6.0].iter().enumerate() {
                let y = a[1] + 16.0 + 6.0 * i as f32;
                out.push(line([a[0] - w, y], [a[0] + w, y], INK_HEX, 2.5));
            }
            return out;
        }
        let u = unit(a, b);
        let body = dist(a, b).min(60.0);
        let m = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
        // s runs along the component, t across it
        let p = |s: f32, t: f32| [m[0] + u[0] * s - u[1] * t, m[1] + u[1] * s + u[0] * t];
        let h = body / 2.0;
        let path = |v: &[(f32, f32)]| polyline(v.iter().map(|&(s, t)| p(s, t)).collect(), INK_HEX, 2.5, false);
        let round = |r: f32| Op::Ellipse { cx: m[0], cy: m[1], rx: r, ry: r, color: some(INK_HEX), width: 2.5, fill: None, dashed: false };
        let gap = match k.as_str() { "capacitor" => 6.0, "battery" => 5.0, "crystal" => 12.0, _ => h };
        let mut out = vec![line(a, p(-gap, 0.0), INK_HEX, 2.5), line(p(gap, 0.0), b, INK_HEX, 2.5)];
        match k.as_str() {
            "resistor" => {
                let mut v = vec![(-h, 0.0)];
                v.extend((0..6).map(|i| (-h + body * (i as f32 + 0.5) / 6.0, if i % 2 == 0 { -10.0 } else { 10.0 })));
                v.push((h, 0.0));
                out.push(path(&v));
            }
            "inductor" => {
                let v: Vec<(f32, f32)> = (0..=48).map(|i| {
                    let f = i as f32 / 48.0;
                    (-h + body * f, -10.0 * (f * 4.0 * std::f32::consts::PI).sin().abs())
                }).collect();
                out.push(path(&v));
            }
            "capacitor" => out.extend([path(&[(-6.0, -16.0), (-6.0, 16.0)]), path(&[(6.0, -16.0), (6.0, 16.0)])]),
            // first terminal is positive (long plate)
            "battery" => out.extend([path(&[(-5.0, -18.0), (-5.0, 18.0)]), path(&[(5.0, -9.0), (5.0, 9.0)])]),
            "diode" | "led" | "zener" | "schottky" | "photodiode" | "varactor" => {
                out.push(path(&[(-h, 0.0), (-10.0, 0.0), (-10.0, -12.0), (10.0, 0.0), (-10.0, 12.0), (-10.0, 0.0)]));
                out.push(path(&[(10.0, 0.0), (h, 0.0)]));
                out.push(if k == "schottky" { path(&[(15.0, -7.0), (15.0, -12.0), (10.0, -12.0), (10.0, 12.0), (5.0, 12.0), (5.0, 7.0)]) } else if k == "zener" { path(&[(15.0, -16.0), (10.0, -12.0), (10.0, 12.0), (5.0, 16.0)]) } else { path(&[(10.0, -12.0), (10.0, 12.0)]) });
                if k == "varactor" {
                    out.push(path(&[(16.0, -12.0), (16.0, 12.0)]));
                }
                if k == "photodiode" {
                    // light arriving
                    for x in [-2.0, 10.0] {
                        out.push(path(&[(x + 10.0, -28.0), (x, -16.0)]));
                        out.push(path(&[(x, -23.0), (x, -16.0), (x + 7.0, -17.0)]));
                    }
                }
                if k == "led" {
                    out.extend([path(&[(-2.0, -14.0), (8.0, -26.0)]), path(&[(8.0, -14.0), (18.0, -26.0)])]);
                }
            }
            "potentiometer" => {
                let mut v = vec![(-h, 0.0)];
                v.extend((0..6).map(|i| (-h + body * (i as f32 + 0.5) / 6.0, if i % 2 == 0 { -10.0 } else { 10.0 })));
                v.push((h, 0.0));
                out.extend([path(&v), path(&[(0.0, 36.0), (0.0, 13.0)]), path(&[(-5.0, 20.0), (0.0, 13.0), (5.0, 20.0)])]);
            }
            "crystal" => out.extend([
                path(&[(-12.0, -12.0), (-12.0, 12.0)]),
                path(&[(12.0, -12.0), (12.0, 12.0)]),
                path(&[(-6.0, -16.0), (6.0, -16.0), (6.0, 16.0), (-6.0, 16.0), (-6.0, -16.0)]),
            ]),
            "switch" => out.push(path(&[(-h, 0.0), (h * 0.8, -20.0)])),
            "lamp" => out.extend([round(h), path(&[(-h * 0.7, -h * 0.7), (h * 0.7, h * 0.7)]), path(&[(-h * 0.7, h * 0.7), (h * 0.7, -h * 0.7)])]),
            "vsource" => {
                let (plus, minus) = (p(-h * 0.5, 0.0), p(h * 0.5, 0.0));
                out.extend([round(h), text_c(plus[0], plus[1], "+", 20.0, INK_HEX, "center", true), text_c(minus[0], minus[1], "−", 20.0, INK_HEX, "center", true)]);
            }
            // arrow points from the first terminal to the second
            "isource" => out.extend([round(h), path(&[(-h * 0.6, 0.0), (h * 0.6, 0.0), (h * 0.2, -7.0), (h * 0.6, 0.0), (h * 0.2, 7.0)])]),
            "acsource" => {
                let v: Vec<(f32, f32)> = (0..=24).map(|i| {
                    let f = i as f32 / 24.0;
                    (-h * 0.6 + h * 1.2 * f, -9.0 * (f * std::f32::consts::TAU).sin())
                }).collect();
                out.extend([round(h), path(&v)]);
            }
            _ => self.warn(format!("unknown component \"{kind}\"")),
        }
        if !label.is_empty() {
            // to the right of vertical parts, above horizontal ones
            if u[1].abs() > u[0].abs() {
                out.push(text_c(m[0] + 38.0, m[1], label, 22.0, INK_HEX, "left", false));
            } else {
                out.push(text_c(m[0], m[1] - 40.0, label, 22.0, INK_HEX, "center", false));
            }
        }
        out
    }

    /// Transistors, op-amp and logic gates, drawn about a centre with fixed pin positions.
    fn device(&mut self, op: &Op) -> Vec<Op> {
        let Op::Device { kind, x, y, label } = op else { return vec![] };
        let k = kind.to_ascii_lowercase();
        let p = |dx: f32, dy: f32| [x + dx, y + dy];
        let path = |v: &[(f32, f32)]| polyline(v.iter().map(|&(a, b)| p(a, b)).collect(), INK_HEX, 2.5, false);
        let mut out = Vec::new();
        match k.as_str() {
            "npn" | "pnp" => {
                out.extend([path(&[(-40.0, 0.0), (-10.0, 0.0)]), path(&[(-10.0, -22.0), (-10.0, 22.0)])]);
                out.extend([path(&[(-10.0, -8.0), (20.0, -28.0), (20.0, -40.0)]), path(&[(-10.0, 8.0), (20.0, 28.0), (20.0, 40.0)])]);
                out.push(if k == "npn" { path(&[(8.0, 27.0), (16.0, 25.0), (13.0, 16.0)]) } else { path(&[(2.0, 9.0), (-4.0, 12.0), (0.0, 20.0)]) });
            }
            "nmos" | "pmos" => {
                out.extend([path(&[(-40.0, 0.0), (-14.0, 0.0)]), path(&[(-14.0, -20.0), (-14.0, 20.0)]), path(&[(-6.0, -24.0), (-6.0, 24.0)])]);
                out.extend([path(&[(-6.0, -18.0), (20.0, -18.0), (20.0, -40.0)]), path(&[(-6.0, 18.0), (20.0, 18.0), (20.0, 40.0)])]);
                out.push(if k == "nmos" { path(&[(10.0, 13.0), (18.0, 18.0), (10.0, 23.0)]) } else { path(&[(4.0, 13.0), (-4.0, 18.0), (4.0, 23.0)]) });
            }
            "opamp" => {
                out.push(path(&[(-30.0, -36.0), (30.0, 0.0), (-30.0, 36.0), (-30.0, -36.0)]));
                out.extend([path(&[(-50.0, -18.0), (-30.0, -18.0)]), path(&[(-50.0, 18.0), (-30.0, 18.0)]), path(&[(30.0, 0.0), (50.0, 0.0)])]);
                out.extend([text_c(x - 20.0, y - 18.0, "−", 20.0, INK_HEX, "center", true), text_c(x - 20.0, y + 18.0, "+", 20.0, INK_HEX, "center", true)]);
            }
            "and" | "nand" | "or" | "nor" | "xor" | "xnor" | "not" | "buffer" => {
                let mut tip = 24.0;
                if k == "not" || k == "buffer" {
                    out.extend([path(&[(-24.0, -22.0), (tip, 0.0), (-24.0, 22.0), (-24.0, -22.0)]), path(&[(-50.0, 0.0), (-24.0, 0.0)])]);
                } else {
                    if k.ends_with("and") {
                        let mut v = vec![(0.0, 26.0), (-26.0, 26.0), (-26.0, -26.0), (0.0, -26.0)];
                        v.extend((0..=16).map(|i| {
                            let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / 16.0;
                            (tip * a.cos(), 26.0 * a.sin())
                        }));
                        out.push(path(&v));
                    } else {
                        out.push(path(&[(-28.0, -26.0), (-4.0, -24.0), (12.0, -14.0), (tip, 0.0), (12.0, 14.0), (-4.0, 24.0), (-28.0, 26.0), (-20.0, 12.0), (-18.0, 0.0), (-20.0, -12.0), (-28.0, -26.0)]));
                        if k == "xor" || k == "xnor" {
                            out.push(path(&[(-35.0, -26.0), (-27.0, -12.0), (-25.0, 0.0), (-27.0, 12.0), (-35.0, 26.0)]));
                        }
                    }
                    let edge = if k.ends_with("and") { -26.0 } else { -21.0 };
                    out.extend([path(&[(-50.0, -15.0), (edge, -15.0)]), path(&[(-50.0, 15.0), (edge, 15.0)])]);
                }
                if matches!(k.as_str(), "not" | "nand" | "nor" | "xnor") {
                    out.push(dot(p(tip + 5.0, 0.0), 5.0, INK_HEX, true));
                    tip += 10.0;
                }
                out.push(path(&[(tip, 0.0), (50.0, 0.0)]));
            }
            _ => self.warn(format!("unknown device \"{kind}\"")),
        }
        if !label.is_empty() {
            out.push(text_c(*x, y + 54.0, label, 22.0, INK_HEX, "center", false));
        }
        out
    }

    /// Wireframe in 3D (y is up), turned a little so that depth shows.
    fn model3d(&mut self, op: &Op) -> Vec<Op> {
        let Op::Model3d { x, y, scale, points, edges, hidden, dots, labels } = op else { return vec![] };
        let (sa, ca) = 25f32.to_radians().sin_cos();
        let (sb, cb) = 18f32.to_radians().sin_cos();
        let pts: Vec<P2> = points.iter().take(200).map(|q| {
            let (rx, rz) = (q[0] * ca + q[2] * sa, q[2] * ca - q[0] * sa);
            [x + scale * rx, y - scale * (q[1] * cb + rz * sb)]
        }).collect();
        let mut out = Vec::new();
        for (list, dashed) in [(hidden, true), (edges, false)] {
            for e in list.iter().take(400) {
                if let (Some(a), Some(b)) = (pts.get(e[0]), pts.get(e[1])) {
                    out.push(polyline(vec![*a, *b], INK_HEX, 2.0, dashed));
                }
            }
        }
        out.extend(dots.iter().filter_map(|&i| pts.get(i)).map(|p| dot(*p, 9.0, PALETTE[0], false)));
        for (p, l) in pts.iter().zip(labels).filter(|(_, l)| !l.is_empty()) {
            out.push(text_c(p[0] + 14.0, p[1] - 12.0, l, 20.0, INK_HEX, "left", false));
        }
        out
    }

    /// An equation; (x, y) is its top-left corner.
    fn math(&mut self, op: &Op) -> Vec<Op> {
        let Op::Math { x, y, expr, size, color } = op else { return vec![] };
        let (x, y, size) = (x.unwrap_or(40.0), y.unwrap_or(36.0), size.clamp(10.0, 80.0));
        let c = col(color, INK_HEX);
        let b = match crate::mathtext::layout(expr, size) {
            Ok(b) => b,
            Err(e) => {
                self.warn(format!("math \"{expr}\": {e}"));
                return vec![];
            }
        };
        emit(b, x, y, &c)
    }

    fn figure(&mut self, b: Result<crate::mathtext::Bx, String>, x: Option<f32>, y: Option<f32>) -> Vec<Op> {
        match b {
            Ok(b) => emit(b, x.unwrap_or(40.0), y.unwrap_or(36.0), INK_HEX),
            Err(e) => {
                self.warn(e);
                vec![]
            }
        }
    }

    fn shape(&mut self, op: &Op) -> Vec<Op> {
        let Op::Shape { kind, x, y, w, h, label, color } = op else { return vec![] };
        let w = if *w > 0.0 { *w } else { 120.0 };
        let h = if *h > 0.0 { *h } else { w };
        let c = col(color, INK_HEX);
        let Some(d) = crate::symbols::draw(&kind.to_ascii_lowercase(), *x, *y, w, h) else {
            self.warn(format!("unknown shape \"{kind}\""));
            return vec![];
        };
        let mut out: Vec<Op> = d.lines.into_iter().map(|(p, dashed)| polyline(p, &c, 2.5, dashed)).collect();
        out.extend(d.texts.iter().map(|(p, t)| text_c(p[0], p[1], t, 24.0, &c, "center", true)));
        if !label.is_empty() {
            out.push(text_c(*x, y + h / 2.0 + 28.0, label, 22.0, &c, "center", false));
        }
        out
    }

    /// Cylinder, cone or sphere centred at (x, y).
    fn solid(&mut self, op: &Op) -> Vec<Op> {
        let Op::Solid { kind, x, y, r, h, label } = op else { return vec![] };
        let (x, y, r) = (*x, *y, r.abs());
        let h = if *h > 0.0 { *h } else { 2.0 * r };
        let (top, bottom) = (y - h / 2.0, y + h / 2.0);
        let ring = |cy: f32, rx: f32, ry: f32, dashed: bool| Op::Ellipse { cx: x, cy, rx, ry, color: some(INK_HEX), width: 2.5, fill: None, dashed };
        let mut out = match kind.to_ascii_lowercase().as_str() {
            "cylinder" => vec![ring(top, r, r * 0.3, false), ring(bottom, r, r * 0.3, false), line([x - r, top], [x - r, bottom], INK_HEX, 2.5), line([x + r, top], [x + r, bottom], INK_HEX, 2.5)],
            "cone" => vec![ring(bottom, r, r * 0.3, false), line([x - r, bottom], [x, top], INK_HEX, 2.5), line([x, top], [x + r, bottom], INK_HEX, 2.5)],
            "sphere" => vec![ring(y, r, r, false), ring(y, r, r * 0.3, true), ring(y, r * 0.3, r, true)],
            _ => {
                self.warn(format!("unknown solid \"{kind}\""));
                vec![]
            }
        };
        if !label.is_empty() {
            let low = if kind.eq_ignore_ascii_case("sphere") { y + r } else { bottom + r * 0.3 };
            out.push(text_c(x, low + 24.0, label, 22.0, INK_HEX, "center", false));
        }
        out
    }

    fn venn(&mut self, op: &Op) -> Vec<Op> {
        let Op::Venn { x, y, labels, items, both } = op else { return vec![] };
        let n = labels.len().min(3);
        if n < 2 {
            self.warn("venn needs 2 or 3 labels");
            return vec![];
        }
        let (x0, y0) = (x.unwrap_or(200.0), y.unwrap_or(80.0));
        // circle centres, then where each label and each set's own items go
        let spots: [(P2, P2, P2); 3] = [
            ([210.0, 180.0], [120.0, 20.0], [130.0, 180.0]),
            ([390.0, 180.0], [480.0, 20.0], [470.0, 180.0]),
            ([300.0, 320.0], [300.0, 490.0], [300.0, 380.0]),
        ];
        let at = |p: P2| [x0 + p[0], y0 + p[1]];
        let mut out = Vec::new();
        for (i, (c, l, t)) in spots.iter().take(n).enumerate() {
            let c = at(*c);
            out.push(Op::Ellipse { cx: c[0], cy: c[1], rx: 150.0, ry: 150.0, color: some(PALETTE[i]), width: 3.0, fill: Some(format!("{}@20", PALETTE[i])), dashed: false });
            let l = at(*l);
            out.push(text_c(l[0], l[1], &labels[i], 26.0, PALETTE[i], "center", true));
            if let Some(item) = items.get(i) {
                let t = at(*t);
                out.push(text_c(t[0], t[1], item, 20.0, INK_HEX, "center", false));
            }
        }
        let mid = at([300.0, if n == 3 { 225.0 } else { 180.0 }]);
        out.push(text_c(mid[0], mid[1], both, 20.0, INK_HEX, "center", true));
        out
    }

    fn timeline(&mut self, op: &Op) -> Vec<Op> {
        let Op::Timeline { x, y, events, times } = op else { return vec![] };
        if events.is_empty() {
            self.warn("timeline has no events");
            return vec![];
        }
        // Vertical, so long descriptions never collide.
        let (x0, y0) = (x.unwrap_or(180.0), y.unwrap_or(80.0));
        let n = events.len().min(12);
        let mut out = vec![line([x0, y0], [x0, y0 + 60.0 * n as f32], INK_HEX, 3.0)];
        for (i, e) in events.iter().take(n).enumerate() {
            let yy = y0 + 30.0 + 60.0 * i as f32;
            out.push(dot([x0, yy], 8.0, PALETTE[i % PALETTE.len()], false));
            if let Some(t) = times.get(i) {
                out.push(text_c(x0 - 20.0, yy, t, 22.0, INK_HEX, "right", true));
            }
            out.push(text_c(x0 + 24.0, yy, e, 24.0, INK_HEX, "left", false));
        }
        out
    }

    // ------------------------------------------------------------------ charts

    fn bar(&mut self, op: &Op) -> Vec<Op> {
        let Op::Bar { x, y, w, h, labels, values, colors, title, ymax, show_values, size } = op else { return vec![] };
        let vals: Vec<f64> = values.iter().take(14).map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 }).collect();
        if vals.is_empty() {
            self.warn("bar chart has no values");
            return vec![];
        }
        let (w, h) = (w.unwrap_or(700.0).clamp(120.0, 940.0), h.unwrap_or(380.0).clamp(100.0, 520.0));
        let (x0, y0) = (x.unwrap_or((BOARD_W - w) / 2.0), y.unwrap_or(110.0));
        let top = ymax.unwrap_or_else(|| vals.iter().cloned().fold(0.0, f64::max) * 1.1).max(1e-9);
        let step = nice_step(top, 5);
        let top = (top / step).ceil() * step;
        let sy = |v: f64| y0 + h - (v / top) as f32 * h;
        let mut out = Vec::new();
        let mut v = 0.0;
        while v <= top + step * 1e-9 {
            out.push(line([x0, sy(v)], [x0 + w, sy(v)], GRID_HEX, 1.0));
            out.push(text_c(x0 - 8.0, sy(v), &fmt_num(v), 16.0, TICK_HEX, "right", false));
            v += step;
        }
        out.push(line([x0, y0], [x0, y0 + h], "black", 2.5));
        out.push(line([x0, y0 + h], [x0 + w, y0 + h], "black", 2.5));
        let slot = w / vals.len() as f32;
        for (i, val) in vals.iter().enumerate() {
            let c = palette(i, colors);
            let bw = slot * 0.6;
            let bx = x0 + slot * i as f32 + (slot - bw) / 2.0;
            out.push(Op::Rect { x: bx, y: sy(*val), w: bw, h: y0 + h - sy(*val), color: some(&c), width: 1.5, fill: Some(format!("{c}@100")), dashed: false });
            if *show_values {
                out.push(text_c(bx + bw / 2.0, sy(*val) - 14.0, &fmt_num(*val), *size * 0.85, INK_HEX, "center", true));
            }
            if let Some(l) = labels.get(i) {
                out.push(text_c(bx + bw / 2.0, y0 + h + 22.0, l, *size * 0.85, INK_HEX, "center", false));
            }
        }
        if let Some(t) = title {
            out.push(text_c(x0 + w / 2.0, y0 - 30.0, t, 24.0, INK_HEX, "center", true));
        }
        out
    }

    fn pie(&mut self, op: &Op) -> Vec<Op> {
        let Op::Pie { cx, cy, r, labels, values, colors, title, percent, size } = op else { return vec![] };
        let vals: Vec<f64> = values.iter().take(12).map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 }).collect();
        let total: f64 = vals.iter().sum();
        if total <= 0.0 {
            self.warn("pie chart needs positive values");
            return vec![];
        }
        let (c, r) = ([cx.unwrap_or(500.0), cy.unwrap_or(340.0)], r.unwrap_or(190.0).clamp(30.0, 300.0));
        let mut out = Vec::new();
        let mut a0 = 90.0f32;
        for (i, v) in vals.iter().enumerate() {
            if *v <= 0.0 {
                continue;
            }
            let span = (v / total * 360.0) as f32;
            let (s, e) = (a0 - span, a0); // clockwise from the top
            let mut pts = vec![c];
            pts.extend(arc_points(c, r, s, e));
            let col_i = palette(i, colors);
            out.push(Op::Path { points: pts, color: some("white"), width: 2.5, closed: true, fill: Some(format!("{col_i}@100")), dashed: false, smooth: false });
            let mid = a0 - span / 2.0;
            let p = polar(c, r * 1.16, mid);
            let pct = fmt_num((v / total * 1000.0).round() / 10.0);
            let text = match (labels.get(i).filter(|l| !l.is_empty()), *percent) {
                (Some(l), true) => format!("{l} {pct}%"),
                (Some(l), false) => l.clone(),
                (None, true) => format!("{pct}%"),
                (None, false) => String::new(),
            };
            if !text.is_empty() {
                let dx = deg(mid).cos();
                out.push(text_c(p[0], p[1], &text, *size, INK_HEX, align_for(dx), false));
            }
            a0 -= span;
        }
        if let Some(t) = title {
            out.push(text_c(c[0], c[1] - r - 44.0, t, 24.0, INK_HEX, "center", true));
        }
        out
    }

    // ------------------------------------------------------------------ diagram nodes

    fn node(&mut self, id: Option<&str>, op: &Op) -> Vec<Op> {
        let Op::Node { x, y, w, h, text, shape, color, fill, size } = op else { return vec![] };
        let size = size.clamp(10.0, 48.0);
        let lines: Vec<&str> = text.split('\n').collect();
        let longest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1) as f32;
        let shape_s = shape.clone().unwrap_or_else(|| "rect".into()).to_ascii_lowercase();
        // a summing junction is a small circle, a branch point just a dot
        let (auto_w, auto_h) = match shape_s.as_str() {
            "sum" => (46.0, 46.0),
            "dot" => (10.0, 10.0),
            _ => ((longest * size * 0.58 + 36.0).max(110.0), (lines.len() as f32 * size * 1.3 + 22.0).max(54.0)),
        };
        let (w, h) = (w.unwrap_or(auto_w), h.unwrap_or(auto_h));
        let c = col(color, "blue");
        let fill = fill.clone().unwrap_or_else(|| "lightblue@40".into());
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let mut out = Vec::new();
        match shape_s.as_str() {
            "ellipse" | "oval" | "circle" => out.push(Op::Ellipse { cx, cy, rx: w / 2.0, ry: h / 2.0, color: some(&c), width: 2.5, fill: Some(fill), dashed: false }),
            "diamond" | "decision" => out.push(Op::Path {
                points: vec![[cx, *y], [x + w, cy], [cx, y + h], [*x, cy]],
                color: some(&c),
                width: 2.5,
                closed: true,
                fill: Some(fill),
                dashed: false,
                smooth: false,
            }),
            "sum" => out.push(Op::Ellipse { cx, cy, rx: w / 2.0, ry: h / 2.0, color: some(&c), width: 2.5, fill: Some(fill), dashed: false }),
            "dot" => out.push(dot([cx, cy], w / 2.0, &c, false)),
            "parallelogram" | "io" => out.push(Op::Path {
                points: vec![[x + 18.0, *y], [x + w, *y], [x + w - 18.0, y + h], [*x, y + h]],
                color: some(&c),
                width: 2.5,
                closed: true,
                fill: Some(fill),
                dashed: false,
                smooth: false,
            }),
            "terminator" | "pill" => {
                let r = (h / 2.0).min(w / 2.0);
                let mut points = arc_points([x + w - r, cy], r, 270.0, 90.0);
                points.extend(arc_points([x + r, cy], r, 90.0, 270.0));
                out.push(Op::Path { points, color: some(&c), width: 2.5, closed: true, fill: Some(fill), dashed: false, smooth: false });
            }
            _ => out.push(Op::Rect { x: *x, y: *y, w, h, color: some(&c), width: 2.5, fill: Some(fill), dashed: false }),
        }
        let lh = size * 1.25;
        let top = cy - lh * lines.len() as f32 / 2.0 + lh / 2.0;
        for (i, l) in lines.iter().enumerate().filter(|_| shape_s != "dot") {
            out.push(text_c(cx, top + lh * i as f32, l, size, INK_HEX, "center", false));
        }
        if let Some(id) = id {
            let shape_norm = match shape_s.as_str() {
                "ellipse" | "oval" | "circle" | "sum" | "dot" => "ellipse",
                "diamond" | "decision" => "diamond",
                _ => "rect",
            };
            self.nodes.insert(id.to_string(), NodeBox { shape: shape_norm.into(), x: *x, y: *y, w, h });
        } else {
            self.warn("a node without an \"id\" cannot be connected; give it an id");
        }
        out
    }

    fn connect(&mut self, op: &Op) -> Vec<Op> {
        let Op::Connect { from, to, label, color, width, dashed, arrow, route } = op else { return vec![] };
        let (Some(a), Some(b)) = (self.nodes.get(from).cloned(), self.nodes.get(to).cloned()) else {
            self.warn(format!("connect \"{from}\" -> \"{to}\": both ends must be nodes drawn earlier (with those ids)"));
            return vec![];
        };
        let (ca, cb) = ([a.x + a.w / 2.0, a.y + a.h / 2.0], [b.x + b.w / 2.0, b.y + b.h / 2.0]);
        let edge = |n: &NodeBox, c: P2, toward: P2| -> P2 {
            let (dx, dy) = (toward[0] - c[0], toward[1] - c[1]);
            let (hw, hh) = (n.w / 2.0, n.h / 2.0);
            let t = match n.shape.as_str() {
                "ellipse" => 1.0 / ((dx / hw).powi(2) + (dy / hh).powi(2)).sqrt().max(1e-6),
                "diamond" => 1.0 / (dx.abs() / hw + dy.abs() / hh).max(1e-6),
                _ => (hw / dx.abs().max(1e-6)).min(hh / dy.abs().max(1e-6)),
            };
            [c[0] + dx * t.min(1.0), c[1] + dy * t.min(1.0)]
        };
        let route = route.as_deref().unwrap_or("straight").to_ascii_lowercase();
        let side = |from: f32, to: f32| if to >= from { 1.0 } else { -1.0 };
        let level = match route.as_str() {
            "below" => Some((a.y + a.h).max(b.y + b.h) + 45.0),
            "above" => Some((a.y.min(b.y) - 45.0).max(30.0)),
            _ => None,
        };
        let pts: Vec<P2> = if let Some(y) = level {
            let below = route == "below";
            let edge_y = |n: &NodeBox| if below { n.y + n.h } else { n.y };
            vec![[ca[0], edge_y(&a)], [ca[0], y], [cb[0], y], [cb[0], edge_y(&b)]]
        } else if route == "elbow" && (ca[0] - cb[0]).abs() > 1.0 && (ca[1] - cb[1]).abs() > 1.0 {
            // sideways out of `a` then into the top or bottom of `b`, or the other way round
            let across = vec![[ca[0] + side(ca[0], cb[0]) * a.w / 2.0, ca[1]], [cb[0], ca[1]], [cb[0], cb[1] - side(ca[1], cb[1]) * b.h / 2.0]];
            let down = vec![[ca[0], ca[1] + side(ca[1], cb[1]) * a.h / 2.0], [ca[0], cb[1]], [cb[0] - side(ca[0], cb[0]) * b.w / 2.0, cb[1]]];
            // the one which runs through fewer other boxes
            let hits = |path: &[P2]| {
                let others = self.nodes.iter().filter(|(id, _)| *id != from && *id != to);
                others
                    .filter(|(_, n)| {
                        path.windows(2).any(|w| {
                            let (p, q) = (w[0], w[1]);
                            p[0].min(q[0]) < n.x + n.w && p[0].max(q[0]) > n.x && p[1].min(q[1]) < n.y + n.h && p[1].max(q[1]) > n.y
                        })
                    })
                    .count()
            };
            let (first, second) = if (cb[0] - ca[0]).abs() > a.w / 2.0 { (across, down) } else { (down, across) };
            if hits(&second) < hits(&first) { second } else { first }
        } else {
            vec![edge(&a, ca, cb), edge(&b, cb, ca)]
        };
        let c = col(color, "black");
        let mut out = Vec::new();
        if pts.len() > 2 {
            out.push(polyline(pts[..pts.len() - 1].to_vec(), &c, *width, *dashed));
        }
        let (p, q) = (pts[pts.len() - 2], pts[pts.len() - 1]);
        out.push(if *arrow {
            Op::Arrow { x1: p[0], y1: p[1], x2: q[0], y2: q[1], color: some(&c), width: *width, dashed: *dashed }
        } else {
            Op::Line { x1: p[0], y1: p[1], x2: q[0], y2: q[1], color: some(&c), width: *width, dashed: *dashed }
        });
        if let Some(l) = label.as_ref().filter(|l| !l.is_empty()) {
            // on the longest stretch
            let (p, q) = pts.windows(2).map(|w| (w[0], w[1])).max_by(|a, b| dist(a.0, a.1).total_cmp(&dist(b.0, b.1))).unwrap_or((p, q));
            let mid = [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0];
            out.push(text_c(mid[0], mid[1] - 16.0, l, 20.0, &c, "center", false));
        }
        out
    }

    fn dimension(&mut self, op: &Op) -> Vec<Op> {
        let Op::Dimension { x1, y1, x2, y2, text, offset, color, size } = op else { return vec![] };
        let (p, q) = ([*x1, *y1], [*x2, *y2]);
        let t = unit(p, q);
        let n = [t[1], -t[0]];
        let (p, q) = ([p[0] + n[0] * offset, p[1] + n[1] * offset], [q[0] + n[0] * offset, q[1] + n[1] * offset]);
        let c = col(color, "#555");
        let mut out = vec![line(p, q, &c, 2.0)];
        for e in [p, q] {
            out.push(line([e[0] - n[0] * 7.0, e[1] - n[1] * 7.0], [e[0] + n[0] * 7.0, e[1] + n[1] * 7.0], &c, 2.0));
        }
        let mid = [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0];
        let d = size * 0.95;
        out.push(text_c(mid[0] + n[0] * d, mid[1] + n[1] * d, text, *size, &c, "center", false));
        out
    }
}

/// "name = value" for everything the lesson has calculated.
pub fn variables(lesson: &Lesson) -> Vec<String> {
    let mut ctx = Ctx::default();
    for op in lesson.steps.iter().flat_map(|s| &s.ops) {
        ctx.resolve(op);
    }
    ctx.env.names().iter().filter_map(|n| ctx.env.get(n).map(|v| format!("{n} = {}", v.show(6)))).collect()
}

/// Compile `lesson.steps` into `lesson.built`. Returns warnings about things the AI got wrong.
pub fn build(lesson: &mut Lesson) -> Vec<String> {
    let mut ctx = Ctx::default();
    let mut built = Vec::with_capacity(lesson.steps.len());
    for (si, step) in lesson.steps.iter().enumerate() {
        ctx.step = si + 1;
        if step.clear {
            ctx.frames.clear();
            ctx.nodes.clear();
            ctx.last = None;
        }
        let ops = step
            .ops
            .iter()
            .enumerate()
            .map(|(oi, op)| {
                let op = ctx.resolve(op);
                ctx.top(&op, format!("s{}.{}", si + 1, oi + 1))
            })
            .collect();
        // after the ops, so narration can quote a result calculated in this step
        let narration = ctx.fill_text(&step.narration);
        built.push(Step { narration, clear: step.clear, place: step.place.clone(), ops, page: step.page });
    }
    lesson.built = built;
    let _ = geom::signed_area; // keep the module's helpers linked for tests
    ctx.warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lesson(ops: &str) -> Lesson {
        let raw = format!(r#"{{"title":"t","steps":[{{"narration":"n","ops":{ops}}}]}}"#);
        parse_lesson(&raw).unwrap().lesson
    }

    fn prims(l: &Lesson) -> Vec<Op> {
        fn flat(op: &Op, out: &mut Vec<Op>) {
            match op {
                Op::Group { ops, .. } => ops.iter().for_each(|o| flat(o, out)),
                o => out.push(o.clone()),
            }
        }
        let mut out = vec![];
        for s in &l.built {
            for o in &s.ops {
                flat(o, &mut out);
            }
        }
        out
    }

    fn warnings(ops: &str) -> Vec<String> {
        let raw = format!(r#"{{"title":"t","steps":[{{"narration":"n","ops":{ops}}}]}}"#);
        parse_lesson(&raw).unwrap().warnings
    }

    #[test]
    fn calc_results_carry_into_later_steps() {
        let raw = r#"{"title":"t","steps":[
          {"narration":"Set up.","ops":[{"type":"calc","id":"c","code":"V = 12; R = 470; I = V / R","units":{"I":"A"}}]},
          {"narration":"Power is {=P:3} watts.","clear":true,"ops":[
             {"type":"calc","code":"P = V * I","show":false},
             {"type":"text","id":"ans","text":"I = {=I:3} A"},
             {"type":"graph","id":"g"},{"type":"plot","graph":"g","expr":"{=I}*x"}]}]}"#;
        let p = parse_lesson(raw).unwrap();
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
        let texts: Vec<String> = prims(&p.lesson).into_iter().filter_map(|o| match o { Op::Text { text, .. } => Some(text), _ => None }).collect();
        assert!(texts.iter().any(|t| t == "I = V / R = 0.0255319 A"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "I = 0.0255 A"), "{texts:?}");
        assert_eq!(p.lesson.narration(1), "Power is 0.306 watts.");
        assert_eq!(variables(&p.lesson).len(), 4);
        assert!(p.lesson.steps[1].narration.contains("{=P:3}"), "the saved lesson keeps the reference");
    }

    #[test]
    fn calc_errors_are_reported_not_guessed() {
        let w = warnings(r#"[{"type":"calc","code":"a = 1/0"},{"type":"text","text":"{=a}"}]"#);
        assert!(w.iter().any(|m| m.contains("division by zero")), "{w:?}");
        assert!(w.iter().any(|m| m.contains("has no value")), "{w:?}");
    }

    #[test]
    fn graph_and_plot_produce_a_clipped_parabola() {
        let l = lesson(r#"[{"type":"graph","id":"g","xmin":-5,"xmax":5,"ymin":-2,"ymax":10},{"type":"plot","graph":"g","expr":"x^2"}]"#);
        let paths: Vec<_> = prims(&l).into_iter().filter(|o| matches!(o, Op::Path { color: Some(c), .. } if c == "blue")).collect();
        assert_eq!(paths.len(), 1);
        if let Op::Path { points, .. } = &paths[0] {
            assert!(points.len() > 50);
            // everything stays inside the plot rectangle
            for p in points {
                assert!(p[0] >= 219.0 && p[0] <= 781.0 && p[1] >= 69.0, "{p:?}");
            }
        }
        // the graph's group has an id the AI can edit later
        let ids: Vec<_> = l.built[0].ops.iter().filter_map(|o| if let Op::Group { id, .. } = o { id.clone() } else { None }).collect();
        assert_eq!(ids[0], "g");
        assert_eq!(ids[1], "s1.2");
    }

    #[test]
    fn plot_breaks_at_asymptotes() {
        let l = lesson(r#"[{"type":"graph","xmin":-3,"xmax":3,"ymin":-5,"ymax":5},{"type":"plot","expr":"tan(x)"}]"#);
        let n = prims(&l).iter().filter(|o| matches!(o, Op::Path { color: Some(c), .. } if c == "blue")).count();
        assert!(n >= 3, "tan should be drawn as several branches, got {n}");
    }

    #[test]
    fn bad_expression_and_unknown_graph_are_reported() {
        let w = warnings(r#"[{"type":"graph","id":"a"},{"type":"plot","expr":"2 +"},{"type":"plot","graph":"zzz","expr":"x"}]"#);
        assert!(w.iter().any(|m| m.contains("could not be read")), "{w:?}");
        assert!(w.iter().any(|m| m.contains("zzz")), "{w:?}");
        let w = warnings(r#"[{"type":"graph"},{"type":"plot","expr":"x+100"}]"#);
        assert!(w.iter().any(|m| m.contains("not visible")), "{w:?}");
        let w = warnings(r#"[{"type":"plot","expr":"x"}]"#);
        assert!(w.iter().any(|m| m.contains("needs a graph")), "{w:?}");
    }

    #[test]
    fn triangle_3_4_5_gets_a_right_angle_and_labels() {
        let l = lesson(r#"[{"type":"triangle","sides":[3,4,5]}]"#);
        let p = prims(&l);
        let texts: Vec<String> = p.iter().filter_map(|o| if let Op::Text { text, .. } = o { Some(text.clone()) } else { None }).collect();
        for want in ["A", "B", "C", "3", "4", "5"] {
            assert!(texts.contains(&want.to_string()), "{texts:?}");
        }
        // right angle square at C (a=3, b=4, c=5): an open 3-point path
        assert!(p.iter().any(|o| matches!(o, Op::Path { points, closed: false, .. } if points.len() == 3)));
        let w = warnings(r#"[{"type":"triangle","sides":[1,2,10]}]"#);
        assert!(w.iter().any(|m| m.contains("cannot form")), "{w:?}");
    }

    #[test]
    fn triangle_shape_has_the_right_side_lengths() {
        let l = lesson(r#"[{"type":"triangle","sides":[3,4,5],"w":400,"h":300}]"#);
        let tri = prims(&l).into_iter().find_map(|o| if let Op::Path { points, closed: true, .. } = o { Some(points) } else { None }).unwrap();
        let (ab, bc, ca) = (dist(tri[0], tri[1]), dist(tri[1], tri[2]), dist(tri[2], tri[0]));
        assert!((bc / ab - 3.0 / 5.0).abs() < 1e-3 && (ca / ab - 4.0 / 5.0).abs() < 1e-3, "{ab} {bc} {ca}");
    }

    #[test]
    fn polygon_decorations() {
        let l = lesson(r#"[{"type":"polygon","points":[[300,300],[500,300],[500,150],[300,150]],"labels":["A","B","C","D"],"side_labels":["8","6","8","6"],"right_angles":[0,1,2,3],"equal_sides":[[0,2],[1,3]],"fill":"yellow"}]"#);
        let p = prims(&l);
        assert_eq!(p.iter().filter(|o| matches!(o, Op::Path { closed: false, .. })).count(), 4);
        // 2 + 4 tick marks for the equal sides (1 tick on sides 0,2; 2 ticks on sides 1,3)
        assert!(p.iter().filter(|o| matches!(o, Op::Line { .. })).count() >= 6);
        assert!(p.iter().any(|o| matches!(o, Op::Path { closed: true, fill: Some(_), .. })));
    }

    #[test]
    fn regular_polygon_has_n_vertices() {
        let l = lesson(r#"[{"type":"regular_polygon","cx":500,"cy":300,"r":100,"n":6}]"#);
        if let Some(Op::Path { points, .. }) = prims(&l).into_iter().find(|o| matches!(o, Op::Path { closed: true, .. })) {
            assert_eq!(points.len(), 6);
            assert!((points[0][1] - 200.0).abs() < 1e-3); // first vertex straight up
        } else {
            panic!("no polygon");
        }
    }

    #[test]
    fn pie_and_bar_and_table_and_number_line() {
        let l = lesson(r#"[{"type":"pie","labels":["a","b","c"],"values":[50,30,20]},{"type":"bar","labels":["x","y"],"values":[3,7]},{"type":"table","rows":[["x","y"],[1,2],[2,4]]},{"type":"number_line","min":-3,"max":5,"marks":[{"at":2,"open":true}],"ranges":[{"from":2,"open_from":true}]}]"#);
        let p = prims(&l);
        assert_eq!(p.iter().filter(|o| matches!(o, Op::Path { closed: true, fill: Some(_), .. })).count(), 3);
        assert!(p.iter().any(|o| matches!(o, Op::Text { text, .. } if text == "50%" || text == "a 50%")));
        assert!(p.iter().filter(|o| matches!(o, Op::Rect { fill: Some(_), .. })).count() >= 2);
    }

    #[test]
    fn nodes_and_connectors() {
        let l = lesson(r#"[{"type":"node","id":"a","x":100,"y":100,"text":"Start"},{"type":"node","id":"b","x":400,"y":100,"text":"End","shape":"ellipse"},{"type":"connect","from":"a","to":"b","label":"go"}]"#);
        let p = prims(&l);
        let arrow = p.iter().find_map(|o| if let Op::Arrow { x1, x2, .. } = o { Some((*x1, *x2)) } else { None }).unwrap();
        assert!(arrow.0 > 100.0 && arrow.1 < 400.0 + 1.0 && arrow.1 > arrow.0);
        let w = warnings(r#"[{"type":"connect","from":"p","to":"q"}]"#);
        assert!(w.iter().any(|m| m.contains("must be nodes")), "{w:?}");
    }

    #[test]
    fn area_and_param_and_circle() {
        let l = lesson(r#"[{"type":"graph","id":"g"},{"type":"area","graph":"g","expr":"x^2","from":0,"to":2},{"type":"param","graph":"g","x":"3cos(t)","y":"3sin(t)"},{"type":"circle","graph":"g","cx":0,"cy":0,"r":2,"radius_label":"r = 2"}]"#);
        let p = prims(&l);
        assert!(p.iter().any(|o| matches!(o, Op::Path { closed: true, fill: Some(_), .. })));
        assert!(p.iter().any(|o| matches!(o, Op::Ellipse { .. })));
        assert!(p.iter().filter(|o| matches!(o, Op::Path { closed: false, .. })).count() >= 1);
    }

    #[test]
    fn smooth_paths_are_expanded() {
        let l = lesson(r#"[{"type":"path","smooth":true,"points":[[0,0],[100,100],[200,0],[300,100]]}]"#);
        if let Some(Op::Path { points, smooth, .. }) = prims(&l).into_iter().next() {
            assert!(points.len() > 10 && !smooth);
        } else {
            panic!();
        }
    }

    #[test]
    fn registries_reset_on_clear_and_every_op_gets_an_id() {
        let raw = r#"{"title":"t","steps":[
          {"narration":"a","ops":[{"type":"graph","id":"g"}]},
          {"narration":"b","clear":true,"ops":[{"type":"plot","graph":"g","expr":"x"}]}]}"#;
        let p = parse_lesson(raw).unwrap();
        assert!(p.warnings.iter().any(|m| m.contains("\"g\"")), "{:?}", p.warnings);
        for s in &p.lesson.built {
            for o in &s.ops {
                assert!(matches!(o, Op::Group { id: Some(_), .. }));
            }
        }
    }

    #[test]
    fn nothing_panics_on_degenerate_input() {
        // zero sizes, reversed ranges, empty lists, NaN-ish expressions
        let l = lesson(
            r#"[{"type":"graph","xmin":3,"xmax":3,"ymin":5,"ymax":-5,"w":0,"h":0},
               {"type":"plot","expr":"1/0"},{"type":"plot","expr":"ln(x)"},{"type":"polygon","points":[]},
               {"type":"polygon","points":[[1,1],[1,1],[1,1]]},{"type":"pie","values":[0,0]},{"type":"bar","values":[]},
               {"type":"table","rows":[]},{"type":"circle","cx":0,"cy":0,"r":0},{"type":"number_line","min":1,"max":1},
               {"type":"regular_polygon","cx":0,"cy":0,"r":0,"n":0},{"type":"dimension","x1":1,"y1":1,"x2":1,"y2":1,"text":"0"},
               {"type":"triangle","sides":[1,1]},{"type":"angle","x":0,"y":0,"start":0,"end":0}]"#,
        );
        assert_eq!(l.built.len(), 1);
    }
}