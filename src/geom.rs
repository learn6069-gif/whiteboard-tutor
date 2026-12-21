//! Pure geometry helpers (no UI types) so they can be unit-tested.

pub type P2 = [f32; 2];

/// A "nice" tick spacing (1, 2 or 5 x 10^k) giving roughly `target` ticks over `range`.
pub fn nice_step(range: f64, target: usize) -> f64 {
    let range = range.abs().max(1e-12);
    let raw = range / target.max(1) as f64;
    let mag = 10f64.powf(raw.log10().floor());
    let f = raw / mag;
    let nice = if f < 1.5 {
        1.0
    } else if f < 3.5 {
        2.0
    } else if f < 7.5 {
        5.0
    } else {
        10.0
    };
    nice * mag
}

/// Number formatting for labels: `2`, `-1.5`, `0.25`, never `-0` or `2.0000001`.
pub fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return "?".into();
    }
    let r = (v * 1e6).round() / 1e6;
    if r == 0.0 {
        return "0".into();
    }
    let mut s = format!("{:.6}", r);
    while s.contains('.') && (s.ends_with('0') || s.ends_with('.')) {
        s.pop();
    }
    s
}

pub fn signed_area(p: &[P2]) -> f32 {
    let mut a = 0.0;
    for i in 0..p.len() {
        let (p0, p1) = (p[i], p[(i + 1) % p.len()]);
        a += p0[0] * p1[1] - p1[0] * p0[1];
    }
    a * 0.5
}

pub fn centroid(p: &[P2]) -> P2 {
    if p.is_empty() {
        return [0.0, 0.0];
    }
    let n = p.len() as f32;
    [p.iter().map(|q| q[0]).sum::<f32>() / n, p.iter().map(|q| q[1]).sum::<f32>() / n]
}

fn cross(a: P2, b: P2, c: P2) -> f32 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn in_tri(p: P2, a: P2, b: P2, c: P2) -> bool {
    let (d1, d2, d3) = (cross(a, b, p), cross(b, c, p), cross(c, a, p));
    let neg = d1 < -1e-4 || d2 < -1e-4 || d3 < -1e-4;
    let pos = d1 > 1e-4 || d2 > 1e-4 || d3 > 1e-4;
    !(neg && pos) && !(d1.abs() <= 1e-4 && d2.abs() <= 1e-4 && d3.abs() <= 1e-4)
}

/// Ear-clipping triangulation of a simple polygon (convex or concave, either winding).
/// Returns index triples. Degenerate input degrades to a fan instead of failing.
pub fn triangulate(p: &[P2]) -> Vec<[usize; 3]> {
    let n = p.len();
    if n < 3 {
        return vec![];
    }
    let mut idx: Vec<usize> = (0..n).collect();
    if signed_area(p) < 0.0 {
        idx.reverse();
    }
    let mut out = Vec::with_capacity(n - 2);
    while idx.len() > 3 {
        let m = idx.len();
        let mut clipped = false;
        for i in 0..m {
            let (a, b, c) = (idx[(i + m - 1) % m], idx[i], idx[(i + 1) % m]);
            if cross(p[a], p[b], p[c]) <= 1e-6 {
                continue;
            }
            let blocked = idx.iter().any(|&j| j != a && j != b && j != c && in_tri(p[j], p[a], p[b], p[c]));
            if !blocked {
                out.push([a, b, c]);
                idx.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            break;
        }
    }
    for k in 1..idx.len().saturating_sub(1) {
        out.push([idx[0], idx[k], idx[k + 1]]);
    }
    out
}

/// Catmull-Rom spline through `pts` (centripetal-ish, uniform parameter), `per` samples per segment.
pub fn catmull_rom(pts: &[P2], closed: bool, per: usize) -> Vec<P2> {
    let n = pts.len();
    if n < 3 {
        return pts.to_vec();
    }
    let get = |i: isize| -> P2 {
        if closed {
            pts[i.rem_euclid(n as isize) as usize]
        } else {
            pts[i.clamp(0, n as isize - 1) as usize]
        }
    };
    let segs = if closed { n } else { n - 1 };
    let mut out = Vec::with_capacity(segs * per + 1);
    for s in 0..segs as isize {
        let (p0, p1, p2, p3) = (get(s - 1), get(s), get(s + 1), get(s + 2));
        for k in 0..per {
            let t = k as f32 / per as f32;
            let (t2, t3) = (t * t, t * t * t);
            let f = |a: f32, b: f32, c: f32, d: f32| 0.5 * ((2.0 * b) + (-a + c) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2 + (-a + 3.0 * b - 3.0 * c + d) * t3);
            out.push([f(p0[0], p1[0], p2[0], p3[0]), f(p0[1], p1[1], p2[1], p3[1])]);
        }
    }
    out.push(if closed { pts[0] } else { pts[n - 1] });
    out
}

/// Liang-Barsky clip of segment `a`-`b` to a window; returns the visible part.
pub fn clip_segment(a: (f64, f64), b: (f64, f64), win: (f64, f64, f64, f64)) -> Option<((f64, f64), (f64, f64))> {
    let (xmin, xmax, ymin, ymax) = win;
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [(-dx, a.0 - xmin), (dx, xmax - a.0), (-dy, a.1 - ymin), (dy, ymax - a.1)] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                t0 = t0.max(r);
            } else {
                if r < t0 {
                    return None;
                }
                t1 = t1.min(r);
            }
        }
    }
    Some(((a.0 + t0 * dx, a.1 + t0 * dy), (a.0 + t1 * dx, a.1 + t1 * dy)))
}

/// Clip a sampled curve to a window. `None` entries (NaN, asymptotes) break the curve.
/// Returns the visible polylines.
pub fn clip_polyline(pts: &[Option<(f64, f64)>], win: (f64, f64, f64, f64)) -> Vec<Vec<(f64, f64)>> {
    let mut out: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut cur: Vec<(f64, f64)> = Vec::new();
    let flush = |cur: &mut Vec<(f64, f64)>, out: &mut Vec<Vec<(f64, f64)>>| {
        if cur.len() >= 2 {
            out.push(std::mem::take(cur));
        } else {
            cur.clear();
        }
    };
    for w in pts.windows(2) {
        match (w[0], w[1]) {
            (Some(a), Some(b)) => match clip_segment(a, b, win) {
                Some((c, d)) => {
                    let joins = cur.last().is_some_and(|l| (l.0 - c.0).abs() < 1e-9 && (l.1 - c.1).abs() < 1e-9);
                    if !joins {
                        flush(&mut cur, &mut out);
                        cur.push(c);
                    }
                    cur.push(d);
                }
                None => flush(&mut cur, &mut out),
            },
            _ => flush(&mut cur, &mut out),
        }
    }
    flush(&mut cur, &mut out);
    out
}

pub fn dist(a: P2, b: P2) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// Unit vector from `a` to `b` (zero if they coincide).
pub fn unit(a: P2, b: P2) -> P2 {
    let d = dist(a, b);
    if d < 1e-6 {
        [0.0, 0.0]
    } else {
        [(b[0] - a[0]) / d, (b[1] - a[1]) / d]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_numbers() {
        assert_eq!(nice_step(10.0, 10), 1.0);
        assert_eq!(nice_step(100.0, 8), 10.0);
        assert_eq!(nice_step(1.0, 5), 0.2);
        assert_eq!(fmt_num(2.0000001), "2");
        assert_eq!(fmt_num(-0.0), "0");
        assert_eq!(fmt_num(-1.5), "-1.5");
        assert_eq!(fmt_num(0.25), "0.25");
        assert_eq!(fmt_num(120.0), "120");
    }

    fn area_of(p: &[P2], t: &[[usize; 3]]) -> f32 {
        t.iter().map(|[a, b, c]| cross(p[*a], p[*b], p[*c]).abs() * 0.5).sum()
    }

    #[test]
    fn triangulates_convex_and_concave() {
        let sq = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let t = triangulate(&sq);
        assert_eq!(t.len(), 2);
        assert!((area_of(&sq, &t) - 100.0).abs() < 1e-3);
        // an "L" shape, clockwise: area 75
        let l = [[0.0, 0.0], [0.0, 10.0], [5.0, 10.0], [5.0, 5.0], [10.0, 5.0], [10.0, 0.0]];
        let t = triangulate(&l);
        assert_eq!(t.len(), 4);
        assert!((area_of(&l, &t) - 75.0).abs() < 1e-3);
        // an arrow head (concave)
        let a = [[0.0, 0.0], [10.0, 5.0], [0.0, 10.0], [3.0, 5.0]];
        assert!((area_of(&a, &triangulate(&a)) - 35.0).abs() < 1e-3);
    }

    #[test]
    fn spline_passes_through_points() {
        let pts = [[0.0, 0.0], [10.0, 10.0], [20.0, 0.0], [30.0, 10.0]];
        let s = catmull_rom(&pts, false, 8);
        assert_eq!(s.len(), 3 * 8 + 1);
        assert_eq!(s[0], pts[0]);
        assert_eq!(s[8], pts[1]);
        assert_eq!(*s.last().unwrap(), pts[3]);
    }

    #[test]
    fn clipping() {
        let win = (-1.0, 1.0, -1.0, 1.0);
        let (a, b) = clip_segment((-2.0, 0.0), (2.0, 0.0), win).unwrap();
        assert_eq!((a.0, b.0), (-1.0, 1.0));
        assert!(clip_segment((-2.0, 2.0), (2.0, 2.0), win).is_none());
        let pts = [Some((-0.5, 0.0)), Some((0.5, 0.5)), None, Some((0.0, 0.0)), Some((0.2, 0.2))];
        assert_eq!(clip_polyline(&pts, win).len(), 2);
    }
}