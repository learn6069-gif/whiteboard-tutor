//! Engineering figures. Like the rest of the compiler, the AI only states the problem (loads,
//! stresses, a transfer function) and the numbers are worked out here.

use super::*;

/// Value for a label: at most two decimals, or three significant figures when small.
fn num(v: f64) -> String {
    if v.abs() >= 0.995 || v == 0.0 {
        fmt_num((v * 100.0).round() / 100.0)
    } else {
        let k = 10f64.powi(2 - v.abs().log10().floor() as i32);
        fmt_num((v * k).round() / k)
    }
}

fn arrow(a: P2, b: P2, color: &str, width: f32, dashed: bool) -> Op {
    Op::Arrow { x1: a[0], y1: a[1], x2: b[0], y2: b[1], color: some(color), width, dashed }
}

fn filled(points: Vec<P2>, color: &str, fill: &str, width: f32) -> Op {
    Op::Path { points, color: some(color), width, closed: true, fill: some(fill), dashed: false, smooth: false }
}

/// Ground line from `x0` to `x1` at `y` with slanted strokes under it.
fn ground(out: &mut Vec<Op>, x0: f32, x1: f32, y: f32) {
    out.push(line([x0, y], [x1, y], INK_HEX, 2.0));
    let n = ((x1 - x0) / 8.0).floor().max(1.0) as usize;
    for i in 1..=n {
        let x = x0 + (x1 - x0) * i as f32 / n as f32;
        out.push(line([x, y], [x - 7.0, y + 8.0], INK_HEX, 1.5));
    }
}

/// Curved arrow showing a couple about `c`.
fn couple(out: &mut Vec<Op>, c: P2, r: f32, ccw: bool, color: &str) {
    let (a0, a1) = (-60.0f32, 200.0f32);
    out.push(Op::Arc { cx: c[0], cy: c[1], r, start: a0, end: a1, color: some(color), width: 2.5 });
    let end = if ccw { a1 } else { a0 };
    let tip = polar(c, r, end);
    let back = polar([0.0, 0.0], 1.0, end + if ccw { 90.0 } else { -90.0 });
    let normal = [-back[1], back[0]];
    for s in [-5.0f32, 5.0] {
        out.push(line(tip, [tip[0] - back[0] * 10.0 + normal[0] * s, tip[1] - back[1] * 10.0 + normal[1] * s], color, 2.5));
    }
}

// ---------------------------------------------------------------------------------- beam statics

/// A transverse load, positive downwards, positions measured from the left end.
enum Act {
    Point { at: f64, p: f64 },
    Spread { from: f64, to: f64, w1: f64, w2: f64 },
    /// Positive counter-clockwise.
    Couple { at: f64, m: f64 },
}

impl Act {
    fn total(&self) -> f64 {
        match self {
            Act::Point { p, .. } => *p,
            Act::Spread { from, to, w1, w2 } => (w1 + w2) / 2.0 * (to - from),
            Act::Couple { .. } => 0.0,
        }
    }

    /// (downward force left of section `x`, clockwise moment of that force about the section)
    fn left_of(&self, x: f64) -> (f64, f64) {
        match self {
            Act::Point { at, p } if *at < x => (*p, p * (x - at)),
            Act::Spread { from, to, w1, w2 } if *from < x => {
                let (u, d) = (x.min(*to) - from, x - from);
                let k = (w2 - w1) / (to - from);
                (w1 * u + k * u * u / 2.0, w1 * (d * u - u * u / 2.0) + k * (d * u * u / 2.0 - u * u * u / 3.0))
            }
            _ => (0.0, 0.0),
        }
    }

    /// Counter-clockwise moment of this load about `x = c`.
    fn moment_about(&self, c: f64, length: f64) -> f64 {
        match self {
            Act::Couple { m, .. } => *m,
            // moment at the right end, carried back to c
            _ => {
                let (f, m_end) = self.left_of(length + 1.0);
                m_end - f * (length + 1.0 - c)
            }
        }
    }
}

/// Reaction forces (up positive) and couples (counter-clockwise) at the supports.
#[derive(Debug, Clone, Copy)]
struct Reaction {
    at: f64,
    force: f64,
    couple: f64,
}

/// `supports` = (position, is fixed). Only statically determinate beams can be solved.
fn solve(length: f64, supports: &[(f64, bool)], loads: &[Act]) -> Option<Vec<Reaction>> {
    let total: f64 = loads.iter().map(Act::total).sum();
    let about = |c: f64| loads.iter().map(|l| l.moment_about(c, length)).sum::<f64>();
    match supports {
        [(c, true)] => Some(vec![Reaction { at: *c, force: total, couple: -about(*c) }]),
        [(a, false), (b, false)] if (a - b).abs() > 1e-9 => {
            let rb = -about(*a) / (b - a);
            Some(vec![Reaction { at: *a, force: total - rb, couple: 0.0 }, Reaction { at: *b, force: rb, couple: 0.0 }])
        }
        _ => None,
    }
}

/// Shear force (up on the left part) and bending moment (sagging positive) at section `x`.
fn internal(x: f64, reactions: &[Reaction], loads: &[Act]) -> (f64, f64) {
    let (mut v, mut m) = (0.0, 0.0);
    for r in reactions.iter().filter(|r| r.at < x) {
        v += r.force;
        m += r.force * (x - r.at) - r.couple;
    }
    for l in loads {
        match l {
            Act::Couple { at, m: c } if *at < x => m -= c,
            _ => {
                let (f, mf) = l.left_of(x);
                v -= f;
                m -= mf;
            }
        }
    }
    (v, m)
}

/// (x, V, M) along the beam, with both sides of every jump and the points where V crosses zero.
fn sample_beam(length: f64, reactions: &[Reaction], loads: &[Act]) -> Vec<(f64, f64, f64)> {
    let mut breaks = vec![0.0, length];
    breaks.extend(reactions.iter().map(|r| r.at));
    for l in loads {
        match l {
            Act::Point { at, .. } | Act::Couple { at, .. } => breaks.push(*at),
            Act::Spread { from, to, .. } => breaks.extend([*from, *to]),
        }
    }
    breaks.sort_by(f64::total_cmp);
    breaks.dedup_by(|a, b| (*a - *b).abs() < 1e-9);

    let at = |x: f64| {
        let (v, m) = internal(x, reactions, loads);
        (x, v, m)
    };
    let eps = length * 1e-9;
    let mut out = Vec::new();
    for s in breaks.windows(2) {
        let (a, b) = (s[0] + eps, s[1] - eps);
        let mut prev = at(a);
        out.push(prev);
        for i in 1..=40 {
            let next = at(a + (b - a) * i as f64 / 40.0);
            if prev.1 * next.1 < 0.0 {
                let (mut lo, mut hi) = (prev.0, next.0);
                for _ in 0..50 {
                    let mid = (lo + hi) / 2.0;
                    if at(mid).1 * prev.1 > 0.0 {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                out.push(at(lo));
            }
            out.push(next);
            prev = next;
        }
    }
    out
}

/// One shear or moment diagram: baseline at zero, positive upwards, extremes labelled.
#[allow(clippy::too_many_arguments)]
fn diagram(out: &mut Vec<Op>, data: &[(f64, f64)], length: f64, x0: f32, w: f32, top: f32, title: &str, color: &str, unit: &str) {
    const H: f32 = 120.0;
    let scale = data.iter().fold(0.0f64, |a, d| a.max(d.1.abs())).max(1e-12);
    let clean: Vec<(f64, f64)> = data.iter().map(|&(x, v)| (x, if v.abs() < scale * 1e-6 { 0.0 } else { v })).collect();
    let hi = clean.iter().fold(0.0f64, |a, d| a.max(d.1));
    let lo = clean.iter().fold(0.0f64, |a, d| a.min(d.1));
    let range = (hi - lo).max(1e-12);
    let plot_top = top + 42.0;
    let base = plot_top + (hi / range) as f32 * H;
    let p = |x: f64, v: f64| [x0 + (x / length) as f32 * w, base - (v / range) as f32 * H];
    out.push(text_c(x0, top + 6.0, title, 20.0, color, "left", true));

    // one filled area for each stretch on one side of the baseline
    let mut run: Vec<P2> = Vec::new();
    let close = |run: &mut Vec<P2>, out: &mut Vec<Op>| {
        // drop points on straight stretches so that the fill triangulates cleanly
        let mut i = 1;
        while i + 1 < run.len() {
            let (a, b, c) = (run[i - 1], run[i], run[i + 1]);
            if ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() < 0.5 {
                run.remove(i);
            } else {
                i += 1;
            }
        }
        if run.len() > 2 {
            out.push(filled(std::mem::take(run), "#00000000", &format!("{color}@22"), 0.0));
        }
        run.clear();
    };
    let mut prev = (0.0, 0.0);
    for &(x, v) in clean.iter().chain(std::iter::once(&(length, 0.0))) {
        if run.is_empty() {
            run.push(p(prev.0, 0.0));
            run.push(p(prev.0, prev.1));
        }
        if prev.1 * v < 0.0 {
            let cross = prev.0 + (x - prev.0) * prev.1 / (prev.1 - v);
            run.push(p(cross, 0.0));
            close(&mut run, out);
            run.push(p(cross, 0.0));
        }
        run.push(p(x, v));
        if v == 0.0 {
            close(&mut run, out);
        }
        prev = (x, v);
    }
    close(&mut run, out);

    let mut curve = vec![p(0.0, 0.0)];
    curve.extend(clean.iter().map(|&(x, v)| p(x, v)));
    curve.push(p(length, 0.0));
    out.push(line([x0, base], [x0 + w, base], INK_HEX, 1.5));
    out.push(polyline(curve, color, 2.5, false));
    for (value, dy) in [(hi, -13.0), (lo, 15.0)] {
        if value.abs() < scale * 1e-6 {
            continue;
        }
        if let Some(&(x, v)) = clean.iter().find(|d| (d.1 - value).abs() < scale * 1e-6) {
            let at = p(x, v);
            let align = if at[0] > x0 + w - 80.0 { "right" } else if at[0] < x0 + 80.0 { "left" } else { "center" };
            out.push(text_c(at[0], at[1] + dy, &format!("{} {unit}", num(v)), 18.0, color, align, false));
        }
    }
}

// ---------------------------------------------------------------------------------- transfer function

/// Polynomial (highest power first) at s = jω, as (real, imaginary).
fn poly_at(c: &[f64], w: f64) -> (f64, f64) {
    c.iter().fold((0.0, 0.0), |(re, im), &k| (-im * w + k, re * w))
}

/// (ω, gain in dB, unwrapped phase in degrees) for ω from `wmin` to `wmax`.
fn frequency_response(numer: &[f64], den: &[f64], wmin: f64, wmax: f64) -> Vec<(f64, f64, f64)> {
    // Phase is unwrapped from far below the window, where it equals the low-frequency asymptote:
    // -90° for each integrator, and -180° for a negative gain.
    let zeros_at_origin = |c: &[f64]| c.iter().rev().take_while(|v| **v == 0.0).count();
    let low = |c: &[f64]| c.iter().rev().find(|v| **v != 0.0).copied().unwrap_or(1.0);
    let order = zeros_at_origin(numer) as f64 - zeros_at_origin(den) as f64;
    let expected = 90.0 * order - if low(numer) / low(den) < 0.0 { 180.0 } else { 0.0 };
    // well below the smallest corner frequency
    let corner = |c: &[f64]| {
        let nz: Vec<f64> = c.iter().copied().skip_while(|v| *v == 0.0).collect();
        let nz = &nz[..nz.len() - zeros_at_origin(&nz)];
        let last = nz.last().copied().unwrap_or(1.0);
        nz.iter().rev().enumerate().skip(1).filter(|(_, a)| **a != 0.0).map(|(k, a)| (last / a).abs().powf(1.0 / k as f64)).fold(f64::MAX, f64::min)
    };
    let start = wmin.min(corner(numer)).min(corner(den)) * 1e-3;

    let value = |w: f64| {
        let (a, b) = (poly_at(numer, w), poly_at(den, w));
        let gain = 20.0 * (a.0.hypot(a.1) / b.0.hypot(b.1)).log10();
        (gain, (a.1.atan2(a.0) - b.1.atan2(b.0)).to_degrees())
    };
    let near = |deg: f64, to: f64| deg + ((to - deg) / 360.0).round() * 360.0;
    let mut phase = near(value(start).1, expected);
    for i in 1..400 {
        let next = value(start * (wmin / start).powf(i as f64 / 400.0)).1;
        if next.is_finite() {
            phase = near(next, phase);
        }
    }
    let mut out = Vec::with_capacity(601);
    for i in 0..=600 {
        let w = wmin * (wmax / wmin).powf(i as f64 / 600.0);
        let (gain, ph) = value(w);
        if gain.is_finite() && ph.is_finite() {
            phase = near(ph, phase);
            out.push((w, gain, phase));
        }
    }
    out
}

/// First ω where `f` crosses `level`, with the other quantity interpolated there.
fn crossing(data: &[(f64, f64, f64)], level: f64, f: fn(&(f64, f64, f64)) -> f64, other: fn(&(f64, f64, f64)) -> f64) -> Option<(f64, f64)> {
    data.windows(2).find_map(|s| {
        let (a, b) = (f(&s[0]) - level, f(&s[1]) - level);
        (a * b <= 0.0 && a != b).then(|| {
            let t = a / (a - b);
            (s[0].0 * (s[1].0 / s[0].0).powf(t), other(&s[0]) + (other(&s[1]) - other(&s[0])) * t)
        })
    })
}

impl Ctx {
    pub(super) fn beam(&mut self, op: &Op) -> Vec<Op> {
        let Op::Beam { x, y, w, length, unit: lu, force_unit: fu, supports, loads, show } = op else { return vec![] };
        let length = *length;
        if !(length.is_finite() && length > 0.0) {
            self.warn("beam needs a \"length\" above zero");
            return vec![];
        }
        let w = w.unwrap_or(640.0).clamp(200.0, 940.0);
        let (x0, y0) = (x.unwrap_or((BOARD_W - w) / 2.0), y.unwrap_or(50.0));
        let yb = y0 + 110.0; // the beam axis
        let px = |s: f64| x0 + (s / length) as f32 * w;
        let inside = |s: f64| s.is_finite() && (-1e-9..=length + 1e-9).contains(&s);
        let mut out = vec![filled(vec![[x0, yb - 6.0], [x0 + w, yb - 6.0], [x0 + w, yb + 6.0], [x0, yb + 6.0]], INK_HEX, "gray@30", 2.0)];
        let mut positions = vec![0.0, length];

        let mut held: Vec<(f64, bool)> = Vec::new();
        let mut names: Vec<String> = Vec::new();
        for s in supports {
            let kind = s.kind.to_ascii_lowercase();
            if !inside(s.at) || !matches!(kind.as_str(), "pin" | "roller" | "fixed") {
                self.warn(format!("beam support \"{}\" at {} was skipped (type pin, roller or fixed; 0 <= at <= length)", s.kind, num(s.at)));
                continue;
            }
            let at = s.at.clamp(0.0, length);
            let sx = px(at);
            match kind.as_str() {
                "fixed" => {
                    let out_dir = if at < length / 2.0 { -1.0 } else { 1.0 };
                    out.push(line([sx, yb - 34.0], [sx, yb + 34.0], INK_HEX, 3.0));
                    for i in 0..8 {
                        let yy = yb - 32.0 + 9.0 * i as f32;
                        out.push(line([sx, yy], [sx + out_dir * 10.0, yy + 8.0], INK_HEX, 1.5));
                    }
                }
                "pin" => {
                    out.push(filled(vec![[sx, yb + 6.0], [sx + 15.0, yb + 30.0], [sx - 15.0, yb + 30.0]], INK_HEX, "white@100", 2.0));
                    ground(&mut out, sx - 22.0, sx + 22.0, yb + 30.0);
                }
                _ => {
                    out.push(filled(vec![[sx, yb + 6.0], [sx + 13.0, yb + 22.0], [sx - 13.0, yb + 22.0]], INK_HEX, "white@100", 2.0));
                    for dx in [-7.0, 7.0] {
                        out.push(dot([sx + dx, yb + 26.0], 4.0, INK_HEX, true));
                    }
                    ground(&mut out, sx - 22.0, sx + 22.0, yb + 30.0);
                }
            }
            if let Some(l) = s.label.as_ref().filter(|l| !l.is_empty()) {
                out.push(text_c(sx - 18.0, yb + 18.0, l, 20.0, INK_HEX, "right", true));
            }
            held.push((at, kind == "fixed"));
            names.push(s.label.clone().filter(|l| !l.is_empty()).map_or("R".into(), |l| format!("R{l}")));
            positions.push(at);
        }

        let load_color = "#cd2d2d";
        let spread_max = loads.iter().filter(|l| matches!(l.kind.as_str(), "udl" | "uvl")).fold(0.0f64, |a, l| a.max(l.value.abs()).max(l.value2.unwrap_or(0.0).abs()));
        let mut acts = Vec::new();
        for l in loads {
            let kind = l.kind.to_ascii_lowercase();
            match kind.as_str() {
                "point" | "moment" => {
                    let Some(at) = l.at.filter(|a| inside(*a) && l.value.is_finite()) else {
                        self.warn(format!("beam {kind} load needs \"at\" between 0 and the length, and a \"value\""));
                        continue;
                    };
                    let at = at.clamp(0.0, length);
                    let sx = px(at);
                    positions.push(at);
                    if kind == "point" {
                        let up = l.value < 0.0;
                        let (tail, tip) = if up { (yb + 82.0, yb + 7.0) } else { (yb - 80.0, yb - 7.0) };
                        out.push(arrow([sx, tail], [sx, tip], load_color, 3.0, false));
                        let ty = if up { tail + 12.0 } else { tail - 12.0 };
                        out.push(text_c(sx, ty, &format!("{} {fu}", num(l.value.abs())), 20.0, load_color, "center", false));
                        acts.push(Act::Point { at, p: l.value });
                    } else {
                        couple(&mut out, [sx, yb], 26.0, l.value > 0.0, "#7d3cb4");
                        out.push(text_c(sx + 30.0, yb + 36.0, &format!("{} {fu}·{lu}", num(l.value.abs())), 20.0, "#7d3cb4", "left", false));
                        acts.push(Act::Couple { at, m: l.value });
                    }
                }
                "udl" | "uvl" => {
                    let (from, to) = (l.from.unwrap_or(0.0), l.to.unwrap_or(length));
                    let w2 = if kind == "uvl" { l.value2.unwrap_or(l.value) } else { l.value };
                    if !(inside(from) && inside(to) && to - from > 1e-9 && l.value.is_finite() && w2.is_finite()) {
                        self.warn(format!("beam {kind} needs 0 <= \"from\" < \"to\" <= length and a \"value\""));
                        continue;
                    }
                    let (a, b) = (px(from), px(to));
                    let side: f32 = if l.value + w2 < 0.0 { 1.0 } else { -1.0 };
                    let edge = yb + side * 7.0;
                    let height = |v: f64| side * 36.0 * (v.abs() / spread_max.max(1e-12)) as f32;
                    let (ha, hb) = (height(l.value), height(w2));
                    out.push(line([a, edge + ha], [b, edge + hb], load_color, 2.0));
                    let n = ((b - a) / 30.0).round().max(1.0) as usize;
                    for i in 0..=n {
                        let t = i as f32 / n as f32;
                        let (sx, h) = (a + (b - a) * t, ha + (hb - ha) * t);
                        if h.abs() > 8.0 {
                            out.push(arrow([sx, edge + h], [sx, edge], load_color, 1.5, false));
                        }
                    }
                    let per = format!("{fu}/{lu}");
                    if (l.value - w2).abs() < 1e-9 {
                        out.push(text_c((a + b) / 2.0, edge + ha + side * 13.0, &format!("{} {per}", num(l.value.abs())), 19.0, load_color, "center", false));
                    } else {
                        for (sx, h, v, align) in [(a, ha, l.value, "left"), (b, hb, w2, "right")] {
                            if v != 0.0 {
                                out.push(text_c(sx, edge + h + side * 13.0, &format!("{} {per}", num(v.abs())), 19.0, load_color, align, false));
                            }
                        }
                    }
                    positions.extend([from, to]);
                    acts.push(Act::Spread { from: from.max(0.0), to: to.min(length), w1: l.value, w2 });
                }
                _ => self.warn(format!("unknown beam load \"{}\" (point, udl, uvl or moment)", l.kind)),
            }
        }

        // distances between the interesting points
        positions.sort_by(f64::total_cmp);
        positions.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
        let dy = yb + 112.0;
        out.push(line([x0, dy], [x0 + w, dy], "#555", 1.5));
        for &p in &positions {
            out.push(line([px(p), dy - 6.0], [px(p), dy + 6.0], "#555", 1.5));
        }
        for s in positions.windows(2) {
            out.push(text_c((px(s[0]) + px(s[1])) / 2.0, dy + 14.0, &format!("{} {lu}", num(s[1] - s[0])), 17.0, "#555", "center", false));
        }

        let wants = |k: &str| show.iter().any(|s| s.eq_ignore_ascii_case(k));
        if !(wants("reactions") || wants("sfd") || wants("bmd")) {
            return out;
        }
        let Some(reactions) = solve(length, &held, &acts) else {
            self.warn("beam reactions and diagrams need a statically determinate beam: one \"fixed\" support, or two pin/roller supports at different places");
            return out;
        };
        let mut y = dy + 42.0;
        if wants("reactions") {
            let parts: Vec<String> = reactions
                .iter()
                .zip(&names)
                .map(|(r, n)| {
                    let mut s = format!("{n} = {} {fu} {}", num(r.force.abs()), if r.force < 0.0 { "↓" } else { "↑" });
                    if r.couple.abs() > 1e-9 {
                        s.push_str(&format!(",  M = {} {fu}·{lu} {}", num(r.couple.abs()), if r.couple < 0.0 { "↻" } else { "↺" }));
                    }
                    s
                })
                .collect();
            out.push(text_c(x0 + w / 2.0, y, &parts.join("     "), 21.0, "#1e8c46", "center", true));
            y += 24.0;
        }
        let data = sample_beam(length, &reactions, &acts);
        if wants("sfd") {
            let v: Vec<(f64, f64)> = data.iter().map(|d| (d.0, d.1)).collect();
            diagram(&mut out, &v, length, x0, w, y, &format!("Shear force V ({fu})"), "#1e5ac8", fu);
            y += 185.0;
        }
        if wants("bmd") {
            let m: Vec<(f64, f64)> = data.iter().map(|d| (d.0, d.2)).collect();
            diagram(&mut out, &m, length, x0, w, y, &format!("Bending moment M ({fu}·{lu}, sagging +)"), "#e67d14", &format!("{fu}·{lu}"));
        }
        out
    }

    pub(super) fn forces(&mut self, op: &Op) -> Vec<Op> {
        let Op::Forces { x, y, vectors, body, incline, axes, resultant, unit: fu } = op else { return vec![] };
        if vectors.is_empty() {
            self.warn("forces needs at least one vector");
            return vec![];
        }
        let c = [x.unwrap_or(500.0), y.unwrap_or(300.0)];
        let body = body.as_deref().unwrap_or("point").to_ascii_lowercase();
        let slope = incline.unwrap_or(0.0).clamp(-80.0, 80.0);
        let list: Vec<_> = vectors.iter().take(12).collect();
        let mags: Vec<Option<f64>> = list.iter().map(|v| v.mag.filter(|m| m.is_finite())).collect();
        let sum = list.iter().zip(&mags).fold((0.0, 0.0), |a, (v, m)| {
            let (s, co) = (v.angle as f64).to_radians().sin_cos();
            (a.0 + m.unwrap_or(0.0) * co, a.1 + m.unwrap_or(0.0) * s)
        });
        let total = sum.0.hypot(sum.1);
        let known = mags.iter().all(Option::is_some);
        let biggest = mags.iter().flatten().fold(if *resultant && known { total } else { 0.0 }, |a, m| a.max(m.abs())).max(1e-12);

        let mut out = Vec::new();
        if *axes {
            out.push(arrow([c[0] - 190.0, c[1]], [c[0] + 200.0, c[1]], "#999999", 1.5, true));
            out.push(arrow([c[0], c[1] + 160.0], [c[0], c[1] - 180.0], "#999999", 1.5, true));
            out.push(text_c(c[0] + 210.0, c[1], "x", 18.0, "gray", "left", false));
            out.push(text_c(c[0], c[1] - 192.0, "y", 18.0, "gray", "center", false));
        }
        // a point in the body's own frame (turned with the slope), y up
        let turned = |dx: f32, dy: f32| {
            let (s, co) = deg(slope).sin_cos();
            [c[0] + dx * co - dy * s, c[1] - (dx * s + dy * co)]
        };
        let (hw, hh) = (48.0f32, 32.0f32);
        if incline.is_some() {
            let under = if body == "block" { -hh } else { -6.0 };
            let (lo, hi) = (turned(-170.0, under), turned(170.0, under));
            out.push(line(lo, hi, INK_HEX, 2.5));
            if slope != 0.0 {
                let (foot, top) = if slope > 0.0 { (lo, hi) } else { (hi, lo) };
                out.push(line(foot, [top[0], foot[1]], INK_HEX, 2.0));
                let (a0, a1) = if slope > 0.0 { (0.0, slope) } else { (180.0 + slope, 180.0) };
                out.push(Op::Arc { cx: foot[0], cy: foot[1], r: 46.0, start: a0, end: a1, color: some(INK_HEX), width: 2.0 });
                let at = polar(foot, 70.0, (a0 + a1) / 2.0);
                out.push(text_c(at[0], at[1], &format!("{}°", num(slope.abs() as f64)), 18.0, INK_HEX, "center", false));
            }
        }
        match body.as_str() {
            "block" => out.push(filled(vec![turned(-hw, -hh), turned(hw, -hh), turned(hw, hh), turned(-hw, hh)], INK_HEX, "lightblue@40", 2.5)),
            "none" => {}
            _ => out.push(dot(c, 6.0, INK_HEX, false)),
        }
        // where an arrow leaves the body
        let start = |angle: f32| {
            if body != "block" {
                return c;
            }
            let (s, co) = deg(angle - slope).sin_cos();
            polar(c, (hw / co.abs().max(1e-6)).min(hh / s.abs().max(1e-6)), angle)
        };
        let draw = |out: &mut Vec<Op>, angle: f32, mag: Option<f64>, text: String, color: &str, dashed: bool| {
            let len = mag.map_or(110.0, |m| (170.0 * (m.abs() / biggest) as f32).max(28.0));
            // a negative magnitude points the other way
            let angle = if mag.is_some_and(|m| m < 0.0) { angle + 180.0 } else { angle };
            let a = start(angle);
            let b = polar(a, len, angle);
            out.push(arrow(a, b, color, 3.5, dashed));
            if !text.is_empty() {
                let mut at = polar(b, 18.0, angle);
                // keep the words off the x axis
                if *axes && (at[1] - c[1]).abs() < 14.0 {
                    at[1] = c[1] - 16.0;
                }
                out.push(text_c(at[0], at[1], &text, 20.0, color, align_for(deg(angle).cos()), true));
            }
        };
        for (i, (v, m)) in list.iter().zip(&mags).enumerate() {
            let value = m.map(|m| format!("{} {fu}", num(m)));
            let text = match (v.label.as_ref().filter(|l| !l.is_empty()), value) {
                (Some(l), Some(value)) => format!("{l} = {value}"),
                (Some(l), None) => l.clone(),
                (None, value) => value.unwrap_or_default(),
            };
            draw(&mut out, v.angle, *m, text, &col(&v.color, PALETTE[i % PALETTE.len()]), v.dashed);
        }
        if *resultant {
            if !known {
                self.warn("the resultant needs a \"mag\" on every vector");
            } else if total < biggest * 2e-3 {
                // (what is left over is the rounding of the values given)
                out.push(text_c(c[0], c[1] + 255.0, "ΣF = 0 (equilibrium)", 22.0, "#7d3cb4", "center", true));
            } else {
                let angle = sum.1.atan2(sum.0).to_degrees();
                draw(&mut out, angle as f32, Some(total), format!("R = {} {fu} ∠ {}°", num(total), num(angle)), "#7d3cb4", true);
            }
        }
        out
    }

    pub(super) fn mohr(&mut self, op: &Op) -> Vec<Op> {
        let Op::Mohr { x, y, sx, sy, txy, unit: su } = op else { return vec![] };
        let (sx, sy, txy) = (*sx, *sy, *txy);
        let (centre, half) = ((sx + sy) / 2.0, (sx - sy) / 2.0);
        let r = half.hypot(txy);
        if !(r.is_finite() && centre.is_finite()) || r <= 1e-9 * centre.abs().max(1.0) {
            self.warn("Mohr's circle has zero radius (equal normal stresses and no shear), so there is nothing to draw");
            return vec![];
        }
        const W: f32 = 620.0;
        const R_MAX: f32 = 150.0;
        let (x0, y0) = (x.unwrap_or((BOARD_W - W) / 2.0), y.unwrap_or(50.0));
        // one scale for both axes, so that the circle stays round
        let lo = (centre - r).min(0.0) - 0.3 * r;
        let hi = (centre + r).max(0.0) + 0.3 * r;
        let k = (W as f64 / (hi - lo)).min(R_MAX as f64 / r);
        let left = x0 + (W - ((hi - lo) * k) as f32) / 2.0;
        let cy = y0 + 40.0 + (r * k) as f32 + 20.0;
        let pt = |s: f64, t: f64| [left + ((s - lo) * k) as f32, cy - (t * k) as f32];
        let rp = (r * k) as f32;
        let c = pt(centre, 0.0);

        let mut out = vec![
            arrow(pt(lo, 0.0), pt(hi, 0.0), "black", 2.0, false),
            arrow([pt(0.0, 0.0)[0], cy + rp + 30.0], [pt(0.0, 0.0)[0], cy - rp - 35.0], "black", 2.0, false),
            text_c(pt(hi, 0.0)[0] + 8.0, cy, "σ", 22.0, INK_HEX, "left", true),
            text_c(pt(0.0, 0.0)[0], cy - rp - 48.0, "τ", 22.0, INK_HEX, "center", true),
            Op::Ellipse { cx: c[0], cy: c[1], rx: rp, ry: rp, color: some("#1e5ac8"), width: 3.0, fill: None, dashed: false },
        ];
        // X = (σx, -τxy), Y = (σy, τxy): the circle then turns the same way as the element
        let (px, py) = (pt(sx, -txy), pt(sy, txy));
        out.push(line(px, py, "#cd2d2d", 2.0));
        for (p, name, s, t) in [(px, "X", sx, -txy), (py, "Y", sy, txy)] {
            out.push(dot(p, 5.0, "#cd2d2d", false));
            let out_dir = if p[0] >= c[0] { 1.0 } else { -1.0 };
            let align = if out_dir > 0.0 { "left" } else { "right" };
            let dy = if p[1] > cy { 18.0 } else { -16.0 };
            out.push(text_c(p[0] + out_dir * 8.0, p[1] + dy, &format!("{name} ({}, {})", num(s), num(t)), 18.0, "#cd2d2d", align, false));
        }
        out.push(dot(c, 5.0, INK_HEX, false));
        out.push(text_c(c[0], cy + 18.0, &format!("C {}", num(centre)), 17.0, INK_HEX, "center", false));
        let (s1, s2) = (centre + r, centre - r);
        for (s, name, side) in [(s1, "σ₁", 1.0f32), (s2, "σ₂", -1.0)] {
            let p = pt(s, 0.0);
            out.push(dot(p, 5.0, "#1e8c46", false));
            out.push(text_c(p[0] + side * 6.0, cy - 16.0, name, 20.0, "#1e8c46", if side > 0.0 { "left" } else { "right" }, true));
        }
        let top = pt(centre, r);
        out.push(dot(top, 5.0, "#e67d14", false));
        out.push(text_c(top[0] + 8.0, top[1] - 12.0, "τmax", 19.0, "#e67d14", "left", true));
        // rotation from X to the σ1 axis is 2θp
        let two = txy.atan2(half).to_degrees() as f32;
        if two.abs() > 0.5 {
            let from = -two;
            let (a0, a1) = if two > 0.0 { (from, 0.0) } else { (0.0, from) };
            let radius = (rp * 0.3).max(18.0);
            out.push(Op::Arc { cx: c[0], cy: c[1], r: radius, start: a0, end: a1, color: some("#7d3cb4"), width: 2.5 });
            let at = polar(c, radius + 20.0, (a0 + a1) / 2.0);
            out.push(text_c(at[0], at[1], "2θp", 18.0, "#7d3cb4", "center", false));
        }
        let tail = cy + rp + 62.0;
        let mid = x0 + W / 2.0;
        out.push(text_c(mid, tail, &format!("σ₁ = {} {su},   σ₂ = {} {su}", num(s1), num(s2)), 22.0, "#1e8c46", "center", true));
        out.push(text_c(mid, tail + 32.0, &format!("τmax = {} {su},   θp = {}° (counter-clockwise +)", num(r), num(two as f64 / 2.0)), 22.0, INK_HEX, "center", false));
        out
    }

    pub(super) fn bode(&mut self, op: &Op) -> Vec<Op> {
        let Op::Bode { x, y, w, num: numer, den, wmin, wmax, margins } = op else { return vec![] };
        let usable = |c: &[f64]| !c.is_empty() && c.len() <= 12 && c.iter().all(|v| v.is_finite()) && c.iter().any(|v| *v != 0.0);
        if !usable(numer) || !usable(den) {
            self.warn("bode needs \"num\" and \"den\": coefficient lists of s, highest power first (s² + 3s + 2 is [1,3,2])");
            return vec![];
        }
        let (lo, hi) = log_limits(wmin.unwrap_or(0.01), wmax.unwrap_or(1000.0));
        let data = frequency_response(numer, den, lo, hi);
        if data.len() < 2 {
            self.warn("bode: the transfer function has no finite values in this frequency range");
            return vec![];
        }
        let w = w.unwrap_or(640.0).clamp(240.0, 900.0);
        let (x0, y0) = (x.unwrap_or((BOARD_W - w) / 2.0), y.unwrap_or(90.0));
        const H: f32 = 190.0;
        // y limits on round numbers
        let limits = |f: fn(&(f64, f64, f64)) -> f64, unit: f64| {
            let a = data.iter().map(f).fold(f64::MAX, f64::min);
            let b = data.iter().map(f).fold(f64::MIN, f64::max);
            let (mut a, mut b) = ((a / unit).floor() * unit, (b / unit).ceil() * unit);
            if b - a < unit {
                a -= unit;
                b += unit;
            }
            let mut step = unit;
            while (b - a) / step > 6.0 {
                step *= 2.0;
            }
            (a, b, step)
        };
        let mut out = Vec::new();
        let panels: [(fn(&(f64, f64, f64)) -> f64, f64, &str, &str); 2] = [(|d| d.1, 20.0, "Magnitude (dB)", "#1e5ac8"), (|d| d.2, 45.0, "Phase (degrees)", "#cd2d2d")];
        let mut frames = Vec::new();
        let last = self.last.clone();
        for (i, (f, unit, title, color)) in panels.into_iter().enumerate() {
            let (a, b, step) = limits(f, unit);
            let graph = Op::Graph {
                x: Some(x0),
                y: Some(y0 + i as f32 * (H + 80.0)),
                w: Some(w),
                h: Some(H),
                xmin: lo,
                xmax: hi,
                ymin: a,
                ymax: b,
                xstep: None,
                ystep: Some(step),
                grid: true,
                axes: true,
                ticks: true,
                xlabel: (i == 1).then(|| "ω (rad/s)".to_string()),
                ylabel: None,
                title: some(title),
                xlog: true,
                ylog: false,
            };
            out.extend(self.graph(None, &graph));
            let Some(frame) = self.last.as_ref().and_then(|k| self.frames.get(k)).copied() else { return out };
            out.push(polyline(data.iter().map(|d| frame.pt(d.0, f(d))).collect(), color, 3.0, false));
            frames.push(frame);
        }
        self.last = last; // later plots still go to the graph the lesson drew

        if *margins {
            let (mag, ph) = (frames[0], frames[1]);
            let mut notes = Vec::new();
            if let Some((wc, phase)) = crossing(&data, 0.0, |d| d.1, |d| d.2) {
                notes.push(format!("phase margin = {}° at ω = {}", num(180.0 + phase), num(wc)));
                out.push(dot(mag.pt(wc, 0.0), 6.0, "#1e8c46", false));
                out.push(Op::Line { x1: ph.sx(wc), y1: ph.sy(-180.0).clamp(ph.py, ph.py + ph.h), x2: ph.sx(wc), y2: ph.sy(phase), color: some("#1e8c46"), width: 3.0, dashed: true });
                out.push(dot(ph.pt(wc, phase), 6.0, "#1e8c46", false));
            }
            if let Some((wp, gain)) = crossing(&data, -180.0, |d| d.2, |d| d.1) {
                notes.push(format!("gain margin = {} dB at ω = {}", num(-gain), num(wp)));
                out.push(Op::Line { x1: mag.sx(wp), y1: mag.sy(0.0).clamp(mag.py, mag.py + mag.h), x2: mag.sx(wp), y2: mag.sy(gain), color: some("#e67d14"), width: 3.0, dashed: true });
                out.push(dot(ph.pt(wp, -180.0), 6.0, "#e67d14", false));
            }
            if notes.is_empty() {
                notes.push("no gain or phase crossover in this range".into());
            }
            out.push(text_c(x0 + w / 2.0, y0 + 2.0 * H + 80.0 + 52.0, &notes.join(",   "), 21.0, "#1e8c46", "center", true));
        }
        out
    }

    pub(super) fn timing(&mut self, op: &Op) -> Vec<Op> {
        let Op::Timing { x, y, w, signals } = op else { return vec![] };
        let rows: Vec<_> = signals.iter().take(10).collect();
        let n = rows.iter().map(|s| s.wave.chars().count()).max().unwrap_or(0).min(32);
        if n == 0 {
            self.warn("timing needs \"signals\" with a \"wave\" such as \"0101\"");
            return vec![];
        }
        const ROW: f32 = 52.0;
        let longest = rows.iter().map(|s| s.name.chars().count()).max().unwrap_or(1) as f32;
        let names = (longest * 12.0 + 18.0).max(60.0);
        let w = w.unwrap_or(720.0).clamp(160.0, 900.0);
        let (x0, y0) = (x.unwrap_or((BOARD_W - w - names) / 2.0), y.unwrap_or(60.0));
        let left = x0 + names;
        let cell = w / n as f32;
        let bottom = y0 + ROW * rows.len() as f32;
        let mut out: Vec<Op> = (0..=n)
            .map(|i| {
                let gx = left + cell * i as f32;
                Op::Line { x1: gx, y1: y0, x2: gx, y2: bottom, color: some("#aab2c0"), width: 1.0, dashed: true }
            })
            .collect();
        for (r, s) in rows.iter().enumerate() {
            let top = y0 + ROW * r as f32 + 10.0;
            let (high, low) = (top, top + 30.0);
            out.push(text_c(left - 12.0, top + 15.0, &s.name, 21.0, INK_HEX, "right", true));
            let mut state = 'x';
            let mut wave: Vec<P2> = Vec::new();
            let flush = |wave: &mut Vec<P2>, out: &mut Vec<Op>| {
                if wave.len() > 1 {
                    out.push(polyline(std::mem::take(wave), "#1e5ac8", 3.0, false));
                }
                wave.clear();
            };
            let mut chars = s.wave.chars();
            for i in 0..n {
                match chars.next() {
                    Some('.') | None => {}
                    Some(ch) => state = ch.to_ascii_lowercase(),
                }
                let (a, b) = (left + cell * i as f32, left + cell * (i + 1) as f32);
                let level = match state {
                    '1' | 'h' => high,
                    '0' | 'l' => low,
                    'z' => (high + low) / 2.0,
                    _ => {
                        flush(&mut wave, &mut out);
                        out.push(filled(vec![[a, high], [b, high], [b, low], [a, low]], "#6e6e78", "gray@35", 1.5));
                        continue;
                    }
                };
                wave.push([a, level]);
                wave.push([b, level]);
            }
            flush(&mut wave, &mut out);
        }
        out
    }

    pub(super) fn hatch(&mut self, op: &Op) -> Vec<Op> {
        let Op::Hatch { graph, points, holes, angle, spacing, color, outline } = op else { return vec![] };
        if points.len() < 3 {
            self.warn("hatch needs at least 3 points");
            return vec![];
        }
        let mut rings: Vec<Vec<P2>> = Vec::new();
        for ring in std::iter::once(points).chain(holes.iter().filter(|h| h.len() >= 3)) {
            rings.push(ring.iter().map(|p| self.map(graph, "hatch", p[0], p[1])).collect());
        }
        let c = col(color, "#555555");
        let (s, co) = deg(*angle).sin_cos();
        // u runs along the hatch lines, v across them
        let uv = |p: &P2| [p[0] * co - p[1] * s, p[0] * s + p[1] * co];
        let back = |u: f32, v: f32| [u * co + v * s, v * co - u * s];
        let turned: Vec<Vec<P2>> = rings.iter().map(|r| r.iter().map(uv).collect()).collect();
        let lo = turned[0].iter().map(|p| p[1]).fold(f32::MAX, f32::min);
        let hi = turned[0].iter().map(|p| p[1]).fold(f32::MIN, f32::max);
        let gap = spacing.max(4.0).max((hi - lo) / 300.0);
        let mut out = Vec::new();
        let mut v = lo + gap / 2.0;
        while v < hi {
            let mut cuts: Vec<f32> = Vec::new();
            for r in &turned {
                for i in 0..r.len() {
                    let (a, b) = (r[i], r[(i + 1) % r.len()]);
                    if (a[1] <= v) != (b[1] <= v) {
                        cuts.push(a[0] + (v - a[1]) / (b[1] - a[1]) * (b[0] - a[0]));
                    }
                }
            }
            cuts.sort_by(f32::total_cmp);
            for pair in cuts.chunks_exact(2) {
                out.push(line(back(pair[0], v), back(pair[1], v), &c, 1.5));
            }
            v += gap;
        }
        if *outline {
            for r in rings {
                out.push(Op::Path { points: r, color: some(INK_HEX), width: 2.5, closed: true, fill: None, dashed: false, smooth: false });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(op: &str) -> (Vec<String>, Vec<String>) {
        let p = parse_lesson(&format!(r#"{{"title":"t","steps":[{{"narration":"n","ops":[{op}]}}]}}"#)).unwrap();
        assert_eq!(p.skipped_ops, 0, "{:?}", p.warnings);
        fn texts(op: &Op, out: &mut Vec<String>) {
            match op {
                Op::Group { ops, .. } => ops.iter().for_each(|o| texts(o, out)),
                Op::Text { text, .. } => out.push(text.clone()),
                _ => {}
            }
        }
        let mut t = vec![];
        p.lesson.built[0].ops.iter().for_each(|o| texts(o, &mut t));
        (t, p.warnings)
    }

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-6, "{a} != {b}");
    }

    #[test]
    fn simply_supported_beam_with_point_load() {
        let loads = [Act::Point { at: 2.0, p: 12.0 }];
        let r = solve(6.0, &[(0.0, false), (6.0, false)], &loads).unwrap();
        close(r[0].force, 8.0);
        close(r[1].force, 4.0);
        close(internal(1.0, &r, &loads).0, 8.0);
        close(internal(3.0, &r, &loads).0, -4.0);
        close(internal(2.0, &r, &loads).1, 16.0); // Pab/L
        close(internal(6.0 - 1e-12, &r, &loads).1, 0.0);
    }

    #[test]
    fn udl_uvl_and_couple() {
        // uniform load: wL/2 at each end, wL²/8 in the middle
        let loads = [Act::Spread { from: 0.0, to: 8.0, w1: 5.0, w2: 5.0 }];
        let r = solve(8.0, &[(0.0, false), (8.0, false)], &loads).unwrap();
        close(r[0].force, 20.0);
        close(internal(4.0, &r, &loads).1, 40.0);
        // triangular load 0 -> w: reactions wL/6 and wL/3, peak moment wL²/(9√3)
        let loads = [Act::Spread { from: 0.0, to: 6.0, w1: 0.0, w2: 12.0 }];
        let r = solve(6.0, &[(0.0, false), (6.0, false)], &loads).unwrap();
        close(r[0].force, 12.0);
        close(r[1].force, 24.0);
        let data = sample_beam(6.0, &r, &loads);
        let peak = data.iter().map(|d| d.2).fold(f64::MIN, f64::max);
        close(peak, 12.0 * 36.0 / (9.0 * 3f64.sqrt()));
        // a counter-clockwise couple M: reactions M/L up at A and down at B, moment drops by M
        let loads = [Act::Couple { at: 3.0, m: 12.0 }];
        let r = solve(6.0, &[(0.0, false), (6.0, false)], &loads).unwrap();
        close(r[0].force, 2.0);
        close(r[1].force, -2.0);
        close(internal(3.0 + 1e-9, &r, &loads).1 - internal(3.0 - 1e-9, &r, &loads).1, -12.0 + 4e-9);
        close(internal(6.0 - 1e-12, &r, &loads).1, 0.0);
    }

    #[test]
    fn cantilevers_fixed_at_either_end() {
        let loads = [Act::Point { at: 4.0, p: 5.0 }];
        let r = solve(4.0, &[(0.0, true)], &loads).unwrap();
        close(r[0].force, 5.0);
        close(r[0].couple, 20.0);
        close(internal(1e-12, &r, &loads).1, -20.0);
        let loads = [Act::Point { at: 0.0, p: 5.0 }];
        let r = solve(4.0, &[(4.0, true)], &loads).unwrap();
        close(r[0].couple, -20.0);
        close(internal(4.0, &r, &loads).1, -20.0);
        assert!(solve(4.0, &[(0.0, true), (4.0, false)], &loads).is_none());
    }

    #[test]
    fn beam_op_labels_results_and_reports_indeterminate() {
        let (t, w) = run(r#"{"type":"beam","length":6,"supports":[{"type":"pin","at":0,"label":"A"},{"type":"roller","at":6,"label":"B"}],"loads":[{"type":"point","at":2,"value":12}],"show":["reactions","sfd","bmd"]}"#);
        assert!(w.is_empty(), "{w:?}");
        assert!(t.iter().any(|s| s.contains("RA = 8 kN ↑") && s.contains("RB = 4 kN ↑")), "{t:?}");
        for want in ["8 kN", "-4 kN", "16 kN·m"] {
            assert!(t.iter().any(|s| s == want), "{want} missing from {t:?}");
        }
        let (_, w) = run(r#"{"type":"beam","length":6,"supports":[{"type":"pin","at":0}],"show":["sfd"]}"#);
        assert!(w.iter().any(|m| m.contains("determinate")), "{w:?}");
    }

    #[test]
    fn mohr_principal_stresses() {
        let (t, w) = run(r#"{"type":"mohr","sx":80,"sy":-40,"txy":25}"#);
        assert!(w.is_empty(), "{w:?}");
        assert!(t.iter().any(|s| s.contains("σ₁ = 85") && s.contains("σ₂ = -45")), "{t:?}");
        assert!(t.iter().any(|s| s.contains("τmax = 65") && s.contains("θp = 11.31°")), "{t:?}");
        assert!(run(r#"{"type":"mohr","sx":5,"sy":5}"#).1.iter().any(|m| m.contains("zero radius")));
    }

    #[test]
    fn bode_of_known_systems() {
        // first order: -3 dB and -45° at the corner
        let d = frequency_response(&[1.0], &[1.0, 1.0], 1.0, 10.0);
        close(d[0].1, -10.0 * 2f64.log10());
        close(d[0].2, -45.0);
        // double integrator starts at -180°, not +180°
        close(frequency_response(&[1.0], &[1.0, 0.0, 0.0], 0.1, 10.0)[0].2, -180.0);
        // three equal poles go on past -180° without wrapping
        let d = frequency_response(&[1.0], &[1.0, 3.0, 3.0, 1.0], 0.01, 1000.0);
        assert!(d.last().unwrap().2 < -269.0);
        // the window can start far above the corner
        assert!((frequency_response(&[1.0], &[1.0, 3.0, 3.0, 1.0], 100.0, 1000.0)[0].2 + 268.28).abs() < 0.01);
        // K = 4, poles at -1 (triple): gain margin is 20·log10(8/4) at ω = √3
        let d = frequency_response(&[4.0], &[1.0, 3.0, 3.0, 1.0], 0.01, 100.0);
        let (w, g) = crossing(&d, -180.0, |d| d.2, |d| d.1).unwrap();
        assert!((w - 3f64.sqrt()).abs() < 1e-3 && (-g - 6.0206).abs() < 1e-2, "{w} {g}");
        let (_, warn) = run(r#"{"type":"bode","num":[10],"den":[1,1,0],"margins":true}"#);
        assert!(warn.is_empty(), "{warn:?}");
    }

    #[test]
    fn hatch_leaves_holes_blank() {
        let l = parse_lesson(r#"{"title":"t","steps":[{"narration":"n","ops":[{"type":"hatch","angle":0,"spacing":10,"outline":false,
            "points":[[0,0],[100,0],[100,100],[0,100]],"holes":[[[40,40],[60,40],[60,60],[40,60]]]}]}]}"#)
        .unwrap()
        .lesson;
        let Op::Group { ops, .. } = &l.built[0].ops[0] else { panic!() };
        let mid: Vec<(f32, f32)> = ops.iter().filter_map(|o| if let Op::Line { x1, x2, y1, .. } = o { (*y1 > 40.0 && *y1 < 60.0).then_some((*x1, *x2)) } else { None }).collect();
        assert_eq!(mid, [(0.0, 40.0), (60.0, 100.0), (0.0, 40.0), (60.0, 100.0)]);
    }

    #[test]
    fn log_axes_space_decades_evenly() {
        let l = parse_lesson(r#"{"title":"t","steps":[{"narration":"n","ops":[{"type":"graph","id":"g","x":100,"w":600,"xmin":1,"xmax":1000,"xlog":true,"ymin":0,"ymax":1},
            {"type":"point","graph":"g","x":10,"y":0.5},{"type":"point","graph":"g","x":100,"y":0.5},{"type":"plot","graph":"g","expr":"0.5"}]}]}"#).unwrap();
        assert!(l.warnings.is_empty(), "{:?}", l.warnings);
        let centre = |i: usize| l.lesson.built[0].ops[i].bbox().map(|b| (b[0] + b[2]) / 2.0);
        let dots: Vec<f32> = [1, 2].iter().filter_map(|&i| if let Op::Group { ops, .. } = &l.lesson.built[0].ops[i] { if let Op::Ellipse { cx, .. } = ops[0] { Some(cx) } else { None } } else { None }).collect();
        assert_eq!(dots.len(), 2);
        assert!((dots[0] - 300.0).abs() < 0.01 && (dots[1] - 500.0).abs() < 0.01, "{dots:?}");
        assert!((centre(3).unwrap() - 400.0).abs() < 0.5); // the curve spans the whole axis
        let (_, w) = run(r#"{"type":"graph","ylog":true}"#);
        assert!(w.iter().any(|m| m.contains("above zero")), "{w:?}");
    }

    #[test]
    fn routed_connectors_and_junctions() {
        let ops = r#"{"type":"node","id":"s","x":100,"y":100,"shape":"sum","text":"Σ"},{"type":"node","id":"g","x":300,"y":96,"text":"G(s)"},
            {"type":"node","id":"d","x":520,"y":118,"shape":"dot","text":""},{"type":"connect","from":"d","to":"s","route":"below","label":"feedback"}"#;
        let (t, w) = run(ops);
        assert!(w.is_empty(), "{w:?}");
        assert!(t.contains(&"feedback".to_string()) && t.contains(&"Σ".to_string()), "{t:?}");
    }
}
