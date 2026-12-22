//! Mechanical figures: the lesson gives the problem, this calculates and draws it.
use crate::mathtext::{Bx, Item};
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Spec {
    /// Joints in any length unit (y up), loads as [joint, fx, fy] with y up.
    Truss { joints: Vec<[f32; 2]>, members: Vec<[usize; 2]>, pin: usize, roller: usize, loads: Vec<(usize, f32, f32)> },
    /// Simple train: each gear meshes with the next.
    Gears { teeth: Vec<u32>, rpm: f32 },
    /// Four-bar linkage; `angle` is the crank angle in degrees.
    Fourbar { ground: f32, crank: f32, coupler: f32, rocker: f32, angle: f32 },
    /// Disc cam, knife-edge follower, simple harmonic rise and return (degrees).
    Cam { base: f32, lift: f32, rise: f32, dwell: f32, fall: f32 },
    /// Ideal cycle: otto, diesel, brayton or carnot.
    Cycle { name: String, ratio: f32 },
    /// Open-loop num(s)/den(s), highest power first.
    Rootlocus { num: Vec<f64>, den: Vec<f64> },
    /// Binary distillation, saturated liquid feed, constant relative volatility.
    Mccabe { alpha: f32, xd: f32, xf: f32, xb: f32, reflux: f32 },
    Miller { h: i8, k: i8, l: i8 },
    /// Legs as [whole-circle bearing in degrees, length].
    Traverse { legs: Vec<[f32; 2]> },
    /// Planar arm: link lengths and relative joint angles in degrees.
    Arm { links: Vec<f32>, angles: Vec<f32> },
    /// Simplified iron-carbon diagram with the alloy marked (wt% C).
    IronCarbon { carbon: f32 },
    /// Three views of a wireframe: x right, y up, z towards the viewer.
    Ortho { points: Vec<[f32; 3]>, edges: Vec<[usize; 2]>, #[serde(default)] third_angle: bool },
}

#[derive(Default)]
struct Pen(Bx);

impl Pen {
    fn line(&mut self, p: Vec<[f32; 2]>) {
        for q in &p {
            self.0.w = self.0.w.max(q[0]);
            self.0.desc = self.0.desc.max(q[1]);
        }
        self.0.items.push(Item::Line(p));
    }
    fn circle(&mut self, x: f32, y: f32, r: f32) {
        self.line((0..=48).map(|i| (i as f32 * PI / 24.0).sin_cos()).map(|(s, c)| [x + r * c, y + r * s]).collect());
    }
    fn text(&mut self, x: f32, base: f32, s: impl Into<String>) {
        let text = s.into();
        self.0.w = self.0.w.max(x + text.chars().count() as f32 * 10.0);
        self.0.desc = self.0.desc.max(base + 8.0);
        self.0.items.push(Item::Text { x, base, size: 18.0, text });
    }
}

/// Map points (y up) into a `w` x `h` area with its top-left at (ox, oy), keeping proportions.
fn fit(pts: &[[f32; 2]], ox: f32, oy: f32, w: f32, h: f32) -> impl Fn([f32; 2]) -> [f32; 2] {
    let lo = pts.iter().fold([f32::MAX; 2], |a, p| [a[0].min(p[0]), a[1].min(p[1])]);
    let hi = pts.iter().fold([f32::MIN; 2], |a, p| [a[0].max(p[0]), a[1].max(p[1])]);
    let k = (w / (hi[0] - lo[0]).max(1e-6)).min(h / (hi[1] - lo[1]).max(1e-6));
    move |p| [ox + (p[0] - lo[0]) * k, oy + (hi[1] - p[1]) * k]
}

/// Member forces (tension positive) followed by the reactions Px, Py, Ry.
pub fn solve_truss(j: &[[f32; 2]], m: &[[usize; 2]], pin: usize, roller: usize, loads: &[(usize, f32, f32)]) -> Result<Vec<f32>, String> {
    let n = j.len();
    if n < 2 || n > 30 || pin >= n || roller >= n || m.iter().any(|m| m[0] >= n || m[1] >= n) || loads.iter().any(|l| l.0 >= n) {
        return Err("truss: bad joint number (2 to 30 joints, counted from 0)".into());
    }
    if m.len() + 3 != 2 * n {
        return Err("truss is not statically determinate: members + 3 must equal 2 x joints".into());
    }
    let size = 2 * n;
    let mut a = vec![vec![0.0f64; size + 1]; size];
    for (k, &[p, q]) in m.iter().enumerate() {
        let (dx, dy) = ((j[q][0] - j[p][0]) as f64, (j[q][1] - j[p][1]) as f64);
        let len = dx.hypot(dy);
        if len < 1e-9 {
            return Err("truss: a member has zero length".into());
        }
        (a[2 * p][k], a[2 * p + 1][k]) = (dx / len, dy / len);
        (a[2 * q][k], a[2 * q + 1][k]) = (-dx / len, -dy / len);
    }
    a[2 * pin][m.len()] = 1.0;
    a[2 * pin + 1][m.len() + 1] = 1.0;
    a[2 * roller + 1][m.len() + 2] = 1.0;
    for &(i, fx, fy) in loads {
        a[2 * i][size] -= fx as f64;
        a[2 * i + 1][size] -= fy as f64;
    }
    for c in 0..size {
        let r = (c..size).max_by(|&x, &y| a[x][c].abs().total_cmp(&a[y][c].abs())).unwrap_or(c);
        if a[r][c].abs() < 1e-6 {
            return Err("truss is a mechanism (unstable)".into());
        }
        a.swap(c, r);
        let row = a[c].clone();
        for (i, other) in a.iter_mut().enumerate() {
            if i != c {
                let f = other[c] / row[c];
                other.iter_mut().zip(&row).for_each(|(v, p)| *v -= f * p);
            }
        }
    }
    Ok((0..size).map(|i| (a[i][size] / a[i][i]) as f32).collect())
}

/// Joint B of a four-bar with O2 at (0,0) and O4 at (ground,0); A is the crank end.
pub fn fourbar(d: f32, a: f32, b: f32, c: f32, deg: f32) -> Option<([f32; 2], [f32; 2])> {
    let p = [a * deg.to_radians().cos(), a * deg.to_radians().sin()];
    let (dx, dy) = (d - p[0], -p[1]);
    let l = dx.hypot(dy);
    if l < 1e-6 || l > b + c || l < (b - c).abs() {
        return None;
    }
    let along = (b * b - c * c + l * l) / (2.0 * l);
    let h = (b * b - along * along).max(0.0).sqrt();
    Some((p, [p[0] + (along * dx - h * dy) / l, p[1] + (along * dy + h * dx) / l]))
}

/// States (volume, temperature) round an ideal air cycle, one list per process, and the efficiency.
pub fn cycle(name: &str, r: f32) -> Result<(Vec<Vec<(f32, f32)>>, f32), String> {
    const G: f32 = 1.4;
    if !(r > 1.0 && r <= 30.0) {
        return Err("cycle: ratio must be above 1 and at most 30".into());
    }
    let s = |from: (f32, f32), v: f32| (v, from.1 * (from.0 / v).powf(G - 1.0));
    let (one, v2) = ((1.0, 1.0), 1.0 / r);
    let (states, kinds, eff): ([(f32, f32); 4], [char; 4], f32) = match name {
        // ratio = compression ratio; heat addition doubles T (otto) or V (diesel)
        "otto" => {
            let b = s(one, v2);
            let c = (v2, b.1 * 2.0);
            ([one, b, c, s(c, 1.0)], ['s', 'v', 's', 'v'], 1.0 - r.powf(1.0 - G))
        }
        "diesel" => {
            let b = s(one, v2);
            let c = (v2 * 2.0, b.1 * 2.0);
            if c.0 >= 1.0 {
                return Err("diesel: compression ratio must be above 2".into());
            }
            ([one, b, c, s(c, 1.0)], ['s', 'p', 's', 'v'], 1.0 - r.powf(1.0 - G) * (2.0f32.powf(G) - 1.0) / G)
        }
        // ratio = pressure ratio
        "brayton" => {
            let v = r.powf(-1.0 / G);
            let b = (v, r * v);
            let c = (2.0 * v, 2.0 * b.1);
            let d = (c.0 * r.powf(1.0 / G), c.1 * r.powf((1.0 - G) / G));
            ([one, b, c, d], ['s', 'p', 's', 'p'], 1.0 - r.powf((1.0 - G) / G))
        }
        // ratio = hot / cold temperature
        "carnot" => {
            let b = (0.5, 1.0);
            let k = r.powf(-1.0 / (G - 1.0));
            ([one, b, (b.0 * k, r), (k, r)], ['t', 's', 't', 's'], 1.0 - 1.0 / r)
        }
        _ => return Err("cycle: name must be otto, diesel, brayton or carnot".into()),
    };
    let legs = (0..4)
        .map(|i| {
            let (a, b) = (states[i], states[(i + 1) % 4]);
            (0..=32)
                .map(|k| {
                    let f = k as f32 / 32.0;
                    let v = a.0 * (b.0 / a.0).powf(f);
                    match kinds[i] {
                        's' => s(a, v),
                        't' => (v, a.1),
                        'p' => (v, a.1 * v / a.0),
                        _ => (a.0, a.1 * (b.1 / a.1).powf(f)),
                    }
                })
                .collect()
        })
        .collect();
    Ok((legs, eff))
}

/// All roots of a polynomial (Durand-Kerner), highest power first.
fn roots(p: &[f64]) -> Vec<(f64, f64)> {
    let p: Vec<f64> = p.iter().copied().skip_while(|c| *c == 0.0).collect();
    if p.len() < 2 {
        return vec![];
    }
    let mul = |a: (f64, f64), b: (f64, f64)| (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
    let mut z = vec![(1.0, 0.0); p.len() - 1];
    for i in 0..z.len() {
        z[i] = mul(if i == 0 { (1.0, 0.0) } else { z[i - 1] }, (0.4, 0.9));
    }
    for _ in 0..300 {
        for i in 0..z.len() {
            let v = p.iter().fold((0.0, 0.0), |a, c| {
                let m = mul(a, z[i]);
                (m.0 + c / p[0], m.1)
            });
            let d = (0..z.len()).filter(|&j| j != i).fold((1.0, 0.0), |a, j| mul(a, (z[i].0 - z[j].0, z[i].1 - z[j].1)));
            let n = d.0 * d.0 + d.1 * d.1;
            if n > 1e-24 {
                let q = mul(v, (d.0 / n, -d.1 / n));
                z[i] = (z[i].0 - q.0, z[i].1 - q.1);
            }
        }
    }
    z
}

pub fn draw(spec: &Spec) -> Result<Bx, String> {
    let mut g = Pen::default();
    match spec {
        Spec::Truss { joints, members, pin, roller, loads } => {
            let f = solve_truss(joints, members, *pin, *roller, loads)?;
            let at = fit(joints, 60.0, 90.0, 560.0, 260.0);
            for (k, m) in members.iter().enumerate() {
                let (a, b) = (at(joints[m[0]]), at(joints[m[1]]));
                g.line(vec![a, b]);
                let kind = if f[k].abs() < 0.005 { "" } else if f[k] > 0.0 { "T" } else { "C" };
                g.text((a[0] + b[0]) / 2.0 - 20.0, (a[1] + b[1]) / 2.0 - 4.0, format!("{:.2} {kind}", f[k].abs()));
            }
            for (i, &p) in joints.iter().enumerate() {
                let q = at(p);
                g.circle(q[0], q[1], 5.0);
                g.text(q[0] + 8.0, q[1] - 10.0, i.to_string());
            }
            for (i, roll) in [(*pin, false), (*roller, true)] {
                let q = at(joints[i]);
                g.line(vec![[q[0], q[1] + 5.0], [q[0] - 15.0, q[1] + 30.0], [q[0] + 15.0, q[1] + 30.0], [q[0], q[1] + 5.0]]);
                if roll {
                    g.circle(q[0] - 8.0, q[1] + 36.0, 6.0);
                    g.circle(q[0] + 8.0, q[1] + 36.0, 6.0);
                }
            }
            for &(i, fx, fy) in loads {
                let (q, l) = (at(joints[i]), fx.hypot(fy));
                if l > 0.0 {
                    let (ux, uy) = (fx / l, -fy / l);
                    let tail = [q[0] - ux * 60.0, q[1] - uy * 60.0];
                    g.line(vec![tail, q]);
                    g.line(vec![[q[0] - ux * 12.0 - uy * 6.0, q[1] - uy * 12.0 + ux * 6.0], q, [q[0] - ux * 12.0 + uy * 6.0, q[1] - uy * 12.0 - ux * 6.0]]);
                    g.text(tail[0] + 6.0, tail[1], format!("{l:.2}"));
                }
            }
            let n = members.len();
            let y = g.0.desc + 30.0;
            g.text(0.0, y, format!("Reactions: pin x = {:.2}, y = {:.2}; roller y = {:.2} (+ right/up)", f[n], f[n + 1], f[n + 2]));
        }
        Spec::Gears { teeth, rpm } => {
            if teeth.len() < 2 || teeth.len() > 8 || teeth.iter().any(|&t| !(8..=200).contains(&t)) {
                return Err("gears: give 2 to 8 gears of 8 to 200 teeth".into());
            }
            let m = 700.0 / teeth.iter().sum::<u32>() as f32; // pixels of pitch diameter per tooth
            let cy = teeth.iter().copied().max().unwrap_or(8) as f32 * m / 2.0 + 20.0;
            let mut x = 20.0;
            for (i, &t) in teeth.iter().enumerate() {
                let r = t as f32 * m / 2.0;
                let tooth = (m * 0.8).min(r * 0.2);
                let cx = x + r;
                g.line((0..=t * 4).map(|k| {
                    let a = k as f32 * PI / (2.0 * t as f32);
                    let rr = if k % 4 < 2 { r + tooth / 2.0 } else { r - tooth / 2.0 };
                    [cx + rr * a.cos(), cy + rr * a.sin()]
                }).collect());
                g.circle(cx, cy, 4.0);
                let speed = rpm * teeth[0] as f32 / t as f32;
                let dir = if i % 2 == 0 { "same" } else { "reverse" };
                g.text(cx - 40.0, cy - 12.0, format!("{t} T"));
                g.text(cx - 40.0, cy + 30.0, format!("{speed:.1} rpm"));
                g.text(cx - 30.0, cy + 52.0, dir);
                x += 2.0 * r;
            }
        }
        Spec::Fourbar { ground: d, crank: a, coupler: b, rocker: c, angle } => {
            let (p, q) = fourbar(*d, *a, *b, *c, *angle).ok_or("fourbar cannot be assembled at this angle")?;
            let pts = [[0.0, 0.0], p, q, [*d, 0.0]];
            let at = fit(&pts, 40.0, 30.0, 500.0, 300.0);
            g.line([0, 1, 2, 3].iter().map(|&i| at(pts[i])).collect());
            for (p, s) in pts.iter().zip(["O2", "A", "B", "O4"]) {
                let q = at(*p);
                g.circle(q[0], q[1], 6.0);
                g.text(q[0] + 8.0, q[1] - 8.0, s);
            }
            let mut l = [*d, *a, *b, *c];
            l.sort_by(f32::total_cmp);
            let note = if l[0] + l[3] <= l[1] + l[2] { "Grashof: a link can turn fully" } else { "Non-Grashof: no link turns fully" };
            let y = g.0.desc + 30.0;
            g.text(0.0, y, note);
        }
        Spec::Cam { base, lift, rise, dwell, fall } => {
            if !(*base > 0.0 && *lift > 0.0 && *rise > 0.0 && *fall > 0.0 && *dwell >= 0.0 && rise + dwell + fall <= 360.0) {
                return Err("cam: sizes must be positive and the angles at most 360 together".into());
            }
            let s = |t: f32| {
                let h = |f: f32| lift * (1.0 - (PI * f).cos()) / 2.0;
                if t < *rise { h(t / rise) } else if t < rise + dwell { *lift } else if t < rise + dwell + fall { h(1.0 - (t - rise - dwell) / fall) } else { 0.0 }
            };
            let k = 130.0 / (base + lift);
            g.line((0..=360).map(|i| {
                let t = (i as f32).to_radians();
                let r = (base + s(i as f32)) * k;
                [150.0 + r * t.sin(), 170.0 - r * t.cos()]
            }).collect());
            g.circle(150.0, 170.0, base * k);
            g.circle(150.0, 170.0, 4.0);
            g.line((0..=360).map(|i| [340.0 + i as f32, 270.0 - s(i as f32) / lift * 180.0]).collect());
            g.line(vec![[340.0, 60.0], [340.0, 270.0], [710.0, 270.0]]);
            g.text(340.0, 50.0, format!("Follower displacement, lift {lift}"));
            g.text(600.0, 295.0, "cam angle 0–360°");
        }
        Spec::Cycle { name, ratio } => {
            let (legs, eff) = cycle(&name.to_ascii_lowercase(), *ratio)?;
            // P-V on the left, T-s on the right (ideal air, state 1 = 1)
            let pv: Vec<Vec<[f32; 2]>> = legs.iter().map(|l| l.iter().map(|&(v, t)| [v, t / v]).collect()).collect();
            let ts: Vec<Vec<[f32; 2]>> = legs.iter().map(|l| l.iter().map(|&(v, t)| [2.5 * t.ln() + v.ln(), t]).collect()).collect();
            for (set, ox, title) in [(pv, 30.0, "P–V"), (ts, 420.0, "T–s")] {
                let all: Vec<[f32; 2]> = set.concat();
                // Each axis is scaled on its own, as on a sketch.
                let (x, y): (Vec<[f32; 2]>, Vec<[f32; 2]>) = all.iter().map(|p| ([p[0], 0.0], [0.0, p[1]])).unzip();
                let (fx, fy) = (fit(&x, ox, 0.0, 300.0, 1e9), fit(&y, 0.0, 50.0, 1e9, 280.0));
                g.line(vec![[ox - 15.0, 40.0], [ox - 15.0, 345.0], [ox + 320.0, 345.0]]);
                g.text(ox + 130.0, 30.0, title);
                for (i, leg) in set.iter().enumerate() {
                    g.line(leg.iter().map(|&p| [fx(p)[0], fy(p)[1]]).collect());
                    g.text(fx(leg[0])[0] + 5.0, fy(leg[0])[1] - 5.0, (i + 1).to_string());
                }
            }
            g.text(0.0, 385.0, format!("{name}, ratio {ratio}: ideal efficiency = {:.1} %", eff * 100.0));
        }
        Spec::Rootlocus { num, den } => {
            let n = den.len();
            if !(2..=8).contains(&n) || num.is_empty() || num.len() > n || den[0] == 0.0 {
                return Err("rootlocus: order 1 to 7, with no more zeros than poles".into());
            }
            let at_gain = |k: f64| {
                let mut p = den.clone();
                num.iter().rev().zip(p.iter_mut().rev()).for_each(|(z, c)| *c += k * z);
                roots(&p)
            };
            let (poles, zeros) = (roots(den), roots(num));
            let span = poles.iter().chain(&zeros).map(|r| r.0.abs().max(r.1.abs())).fold(1.0, f64::max) as f32 * 2.0;
            let at = |r: (f64, f64)| [250.0 + r.0 as f32 / span * 230.0, 250.0 - r.1 as f32 / span * 230.0];
            g.line(vec![[10.0, 250.0], [490.0, 250.0]]);
            g.line(vec![[250.0, 10.0], [250.0, 490.0]]);
            for i in 0..220 {
                for r in at_gain(10f64.powf(-3.0 + i as f64 * 0.03)) {
                    let p = at(r);
                    if (0.0..=500.0).contains(&p[0]) && (0.0..=500.0).contains(&p[1]) {
                        g.line(vec![p, [p[0] + 2.0, p[1]]]);
                    }
                }
            }
            for p in poles.iter().map(|&r| at(r)) {
                g.line(vec![[p[0] - 7.0, p[1] - 7.0], [p[0] + 7.0, p[1] + 7.0]]);
                g.line(vec![[p[0] - 7.0, p[1] + 7.0], [p[0] + 7.0, p[1] - 7.0]]);
            }
            zeros.iter().for_each(|&r| g.circle(at(r)[0], at(r)[1], 7.0));
            g.text(400.0, 275.0, "Re");
            g.text(258.0, 25.0, "Im");
            g.text(0.0, 520.0, format!("Root locus, K > 0. Axes reach ±{span:.1}"));
        }
        Spec::Mccabe { alpha, xd, xf, xb, reflux } => {
            let (a, d, f, b, r) = (*alpha, *xd, *xf, *xb, *reflux);
            if !(a > 1.0 && r > 0.0 && b > 0.0 && b < f && f < d && d < 1.0) {
                return Err("mccabe: need alpha > 1 and 0 < xb < xf < xd < 1".into());
            }
            let at = |x: f32, y: f32| [40.0 + x * 400.0, 420.0 - y * 400.0];
            let yf = (r * f + d) / (r + 1.0);
            if yf >= a * f / (1.0 + (a - 1.0) * f) {
                return Err("mccabe: reflux is at or below the minimum".into());
            }
            g.line(vec![at(0.0, 1.0), at(0.0, 0.0), at(1.0, 0.0)]);
            g.line(vec![at(0.0, 0.0), at(1.0, 1.0)]);
            g.line((0..=50).map(|i| i as f32 / 50.0).map(|x| at(x, a * x / (1.0 + (a - 1.0) * x))).collect());
            g.line(vec![at(d, d), at(f, yf), at(b, b)]);
            g.line(vec![at(f, f), at(f, yf)]);
            let (mut x, mut y, mut stages) = (d, d, 0);
            while x > b && stages < 60 {
                let next = y / (a - (a - 1.0) * y);
                let ny = if next > f { (r * next + d) / (r + 1.0) } else { b + (next - b) * (yf - b) / (f - b) };
                g.line(vec![at(x, y), at(next, y), at(next, ny.max(next))]);
                (x, y, stages) = (next, ny, stages + 1);
            }
            g.text(0.0, 455.0, format!("Theoretical stages (with reboiler): {stages}"));
        }
        Spec::Miller { h, k, l } => {
            let n = [*h as f32, *k as f32, *l as f32];
            if n == [0.0; 3] {
                return Err("miller: indices cannot all be zero".into());
            }
            let c = 1.0 + n.iter().map(|v| v.min(0.0)).sum::<f32>();
            let at = |p: [f32; 3]| [80.0 + p[1] * 220.0 - p[0] * 90.0, 270.0 - p[2] * 220.0 + p[0] * 70.0];
            let corner = |i: usize| [(i & 1) as f32, (i >> 1 & 1) as f32, (i >> 2 & 1) as f32];
            let dot = |p: [f32; 3]| n[0] * p[0] + n[1] * p[1] + n[2] * p[2] - c;
            let mut cut: Vec<[f32; 2]> = vec![];
            for i in 0..8 {
                for bit in [1, 2, 4] {
                    if i & bit != 0 {
                        continue;
                    }
                    let (p, q) = (corner(i), corner(i | bit));
                    g.line(vec![at(p), at(q)]);
                    let (u, v) = (dot(p), dot(q));
                    let t = if u == v { -1.0 } else { u / (u - v) };
                    if (0.0..=1.0).contains(&t) {
                        cut.push(at([0, 1, 2].map(|j| p[j] + (q[j] - p[j]) * t)));
                    }
                }
            }
            let m = cut.len().max(1) as f32;
            let mid = cut.iter().fold([0.0, 0.0], |s, p| [s[0] + p[0] / m, s[1] + p[1] / m]);
            cut.sort_by(|a, b| (a[1] - mid[1]).atan2(a[0] - mid[0]).total_cmp(&(b[1] - mid[1]).atan2(b[0] - mid[0])));
            if let Some(&first) = cut.first() {
                cut.push(first);
                cut.push(mid);
                g.line(cut);
            }
            g.text(0.0, 390.0, format!("Plane ({h} {k} {l}), negative index = bar"));
        }
        Spec::Traverse { legs } => {
            if legs.is_empty() || legs.len() > 30 {
                return Err("traverse: give 1 to 30 legs".into());
            }
            let mut p = vec![[0.0f32, 0.0]];
            for &[bearing, len] in legs {
                let (s, c) = bearing.to_radians().sin_cos();
                let last = p[p.len() - 1];
                p.push([last[0] + len * s, last[1] + len * c]);
            }
            let at = fit(&p, 40.0, 30.0, 450.0, 350.0);
            g.line(p.iter().map(|&q| at(q)).collect());
            for (i, &q) in p.iter().enumerate().take(legs.len()) {
                g.text(at(q)[0] + 6.0, at(q)[1] - 6.0, ((b'A' + (i % 26) as u8) as char).to_string());
            }
            let e = p[p.len() - 1];
            let y = g.0.desc + 30.0;
            g.text(0.0, y, format!("Closing error = {:.3} (north is up)", e[0].hypot(e[1])));
        }
        Spec::Arm { links, angles } => {
            if links.is_empty() || links.len() > 6 || links.len() != angles.len() {
                return Err("arm: give 1 to 6 links with one angle each".into());
            }
            let (mut p, mut t) = (vec![[0.0f32, 0.0]], 0.0f32);
            for (len, a) in links.iter().zip(angles) {
                t += a.to_radians();
                let last = p[p.len() - 1];
                p.push([last[0] + len * t.cos(), last[1] + len * t.sin()]);
            }
            let at = fit(&p, 40.0, 30.0, 420.0, 320.0);
            g.line(p.iter().map(|&q| at(q)).collect());
            p.iter().for_each(|&q| g.circle(at(q)[0], at(q)[1], 7.0));
            let e = p[p.len() - 1];
            let y = g.0.desc + 30.0;
            g.text(0.0, y, format!("End effector: x = {:.3}, y = {:.3}, angle = {:.1}°", e[0], e[1], t.to_degrees()));
        }
        Spec::IronCarbon { carbon } => {
            let c = *carbon;
            if !(0.0..=6.67).contains(&c) {
                return Err("iron_carbon: carbon must be 0 to 6.67 wt%".into());
            }
            let at = |x: f32, t: f32| [60.0 + x * 100.0, 30.0 + (1600.0 - t) * 0.28];
            let lines: [&[(f32, f32)]; 8] = [
                &[(0.0, 1538.0), (4.3, 1147.0), (6.67, 1227.0)],
                &[(0.0, 1538.0), (2.14, 1147.0), (6.67, 1147.0)],
                &[(0.0, 912.0), (0.76, 727.0), (2.14, 1147.0)],
                &[(0.0, 912.0), (0.022, 727.0), (0.008, 20.0)],
                &[(0.022, 727.0), (6.67, 727.0)],
                &[(6.67, 1227.0), (6.67, 0.0)],
                &[(0.0, 1600.0), (0.0, 0.0), (6.67, 0.0)],
                &[(c, 0.0), (c, 1580.0)],
            ];
            for l in lines {
                g.line(l.iter().map(|&(x, t)| at(x, t)).collect());
            }
            for (x, t, s) in [(2.5, 1450.0, "L"), (0.6, 1100.0, "γ"), (3.0, 950.0, "γ + Fe₃C"), (2.5, 500.0, "α + Fe₃C"), (0.1, 800.0, "α+γ"), (6.7, 727.0, "727°"), (6.7, 1147.0, "1147°")] {
                let p = at(x, t);
                g.text(p[0], p[1], s);
            }
            let note = if c <= 0.022 {
                "mostly ferrite".to_string()
            } else if c <= 0.76 {
                format!("pearlite {:.0} %", (c - 0.022) / 0.738 * 100.0)
            } else if c <= 2.14 {
                format!("pearlite {:.0} %", (6.67 - c) / 5.91 * 100.0)
            } else {
                "cast iron range".to_string()
            };
            g.text(0.0, 510.0, format!("{c} wt% C, just below 727 °C: {note}"));
        }
        Spec::Ortho { points, edges, third_angle } => {
            if points.is_empty() || points.len() > 200 || edges.iter().any(|e| e[0] >= points.len() || e[1] >= points.len()) {
                return Err("ortho: 1 to 200 points, and edges must use their numbers".into());
            }
            let span = |i: usize| {
                let (lo, hi) = points.iter().fold((f32::MAX, f32::MIN), |a, p| (a.0.min(p[i]), a.1.max(p[i])));
                (lo, hi - lo)
            };
            let (x, y, z) = (span(0), span(1), span(2));
            let k = 400.0 / (x.1 + z.1).max(y.1 + z.1).max(1e-6);
            let gap = 60.0;
            let (front_y, top_y) = if *third_angle { (30.0 + z.1 * k + gap, 30.0) } else { (30.0, 30.0 + y.1 * k + gap) };
            let side_x = x.1 * k + gap;
            for e in edges {
                let [a, b] = [points[e[0]], points[e[1]]];
                let front = |p: [f32; 3]| [(p[0] - x.0) * k, front_y + (y.0 + y.1 - p[1]) * k];
                let top = |p: [f32; 3]| [(p[0] - x.0) * k, top_y + (p[2] - z.0) * k];
                let side = |p: [f32; 3]| {
                    let across = if *third_angle { z.0 + z.1 - p[2] } else { p[2] - z.0 };
                    [side_x + across * k, front_y + (y.0 + y.1 - p[1]) * k]
                };
                g.line(vec![front(a), front(b)]);
                g.line(vec![top(a), top(b)]);
                g.line(vec![side(a), side(b)]);
            }
            g.text(0.0, front_y - 10.0, "Front");
            g.text(0.0, top_y - 10.0, "Top");
            g.text(side_x, front_y - 10.0, if *third_angle { "Right side (third angle)" } else { "Left side (first angle)" });
        }
    }
    Ok(g.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triangle_truss() {
        let j = [[0.0, 0.0], [2.0, 0.0], [1.0, 1.0]];
        let f = solve_truss(&j, &[[0, 1], [1, 2], [0, 2]], 0, 1, &[(2, 0.0, -10.0)]).unwrap();
        for (got, want) in f.iter().zip([5.0, -7.071, -7.071, 0.0, 5.0, 5.0]) {
            assert!((got - want).abs() < 0.01, "{f:?}");
        }
        assert!(solve_truss(&j, &[[0, 1]], 0, 1, &[]).is_err());
    }

    #[test]
    fn linkage_and_cycles() {
        let (a, b) = fourbar(4.0, 2.0, 4.0, 3.0, 60.0).unwrap();
        assert!(((a[0] - b[0]).hypot(a[1] - b[1]) - 4.0).abs() < 1e-3);
        assert!(((b[0] - 4.0).hypot(b[1]) - 3.0).abs() < 1e-3);
        assert!((cycle("otto", 8.0).unwrap().1 - 0.5647).abs() < 1e-3);
        assert!((cycle("diesel", 18.0).unwrap().1 - 0.6316).abs() < 2e-3);
        assert!(cycle("otto", 1.0).is_err());
    }

    #[test]
    fn new_figures() {
        let mut r: Vec<f64> = roots(&[1.0, 3.0, 2.0]).iter().map(|r| r.0).collect();
        r.sort_by(f64::total_cmp);
        assert!((r[0] + 2.0).abs() < 1e-6 && (r[1] + 1.0).abs() < 1e-6);
        for json in [
            r#"{"kind":"rootlocus","num":[1],"den":[1,3,2,0]}"#,
            r#"{"kind":"mccabe","alpha":2.5,"xd":0.95,"xf":0.5,"xb":0.05,"reflux":2}"#,
            r#"{"kind":"miller","h":1,"k":-1,"l":1}"#,
            r#"{"kind":"traverse","legs":[[0,10],[90,10],[180,10],[270,10]]}"#,
            r#"{"kind":"arm","links":[2,1],"angles":[30,45]}"#,
            r#"{"kind":"iron_carbon","carbon":0.4}"#,
        ] {
            draw(&serde_json::from_str(json).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        }
    }

    #[test]
    fn every_kind_draws() {
        for json in [
            r#"{"kind":"truss","joints":[[0,0],[2,0],[1,1]],"members":[[0,1],[1,2],[0,2]],"pin":0,"roller":1,"loads":[[2,0,-10]]}"#,
            r#"{"kind":"gears","teeth":[20,40,30],"rpm":1000}"#,
            r#"{"kind":"fourbar","ground":4,"crank":2,"coupler":4,"rocker":3,"angle":60}"#,
            r#"{"kind":"cam","base":30,"lift":20,"rise":120,"dwell":60,"fall":120}"#,
            r#"{"kind":"cycle","name":"carnot","ratio":2}"#,
            r#"{"kind":"cycle","name":"brayton","ratio":8}"#,
            r#"{"kind":"ortho","points":[[0,0,0],[2,0,0],[2,1,1]],"edges":[[0,1],[1,2]]}"#,
        ] {
            let spec: Spec = serde_json::from_str(json).unwrap();
            let b = draw(&spec).unwrap_or_else(|e| panic!("{e}"));
            assert!(b.items.iter().all(|i| match i { Item::Line(p) => p.iter().all(|p| p[0].is_finite() && p[1].is_finite()), _ => true }), "{json}");
        }
    }
}
