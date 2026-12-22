//! Karnaugh maps (with minimisation) and Smith charts, as positioned text and strokes.
use crate::mathtext::{Bx, Item};

const GRAY: [u32; 4] = [0, 1, 3, 2];

fn label(b: &mut Bx, x: f32, base: f32, size: f32, text: impl Into<String>) {
    let text = text.into();
    b.w = b.w.max(x + text.chars().count() as f32 * size * 0.55);
    b.desc = b.desc.max(base + size * 0.4);
    b.items.push(Item::Text { x, base, size, text });
}

fn stroke(b: &mut Bx, p: Vec<[f32; 2]>) {
    for q in &p {
        b.w = b.w.max(q[0]);
        b.desc = b.desc.max(q[1]);
    }
    b.items.push(Item::Line(p));
}

fn rect(b: &mut Bx, x0: f32, y0: f32, x1: f32, y1: f32) {
    stroke(b, vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]);
}

/// Smallest set of groups covering all `ones`; a group is (fixed bits, their values).
pub fn minimise(n: u32, ones: &[u32], dc: &[u32]) -> Vec<(u32, u32)> {
    let cells = |m: u32, v: u32| (0..1u32 << n).filter(move |c| c & m == v);
    let ok = |m: u32, v: u32| cells(m, v).all(|c| ones.contains(&c) || dc.contains(&c));
    let primes: Vec<(u32, u32)> = (0..1u32 << n)
        .flat_map(|m| (0..1u32 << n).filter(move |v| v & !m == 0).map(move |v| (m, v)))
        .filter(|&(m, v)| ok(m, v) && (0..n).all(|i| m & (1 << i) == 0 || !ok(m & !(1 << i), v & !(1 << i))))
        .collect();
    fn search(ones: &[u32], primes: &[(u32, u32)], chosen: &mut Vec<(u32, u32)>, best: &mut Option<Vec<(u32, u32)>>) {
        let cost = |g: &[(u32, u32)]| (g.len(), g.iter().map(|p| p.0.count_ones()).sum::<u32>());
        if best.as_ref().is_some_and(|b| cost(chosen) >= cost(b)) {
            return;
        }
        let Some(&c) = ones.iter().find(|&&c| !chosen.iter().any(|&(m, v)| c & m == v)) else {
            *best = Some(chosen.clone());
            return;
        };
        for &(m, v) in primes.iter().filter(|&&(m, v)| c & m == v) {
            chosen.push((m, v));
            search(ones, primes, chosen, best);
            chosen.pop();
        }
    }
    let mut best = None;
    search(ones, &primes, &mut vec![], &mut best);
    best.unwrap_or_default()
}

pub fn expression(vars: &[String], groups: &[(u32, u32)]) -> String {
    let n = vars.len();
    let term = |&(m, v): &(u32, u32)| -> String {
        if m == 0 {
            return "1".into();
        }
        (0..n)
            .filter(|i| m & (1 << (n - 1 - i)) != 0)
            .map(|i| format!("{}{}", vars[i], if v & (1 << (n - 1 - i)) == 0 { "'" } else { "" }))
            .collect()
    };
    if groups.is_empty() {
        return "0".into();
    }
    groups.iter().map(term).collect::<Vec<_>>().join(" + ")
}

pub fn kmap(vars: &[String], ones: &[u32], dc: &[u32], size: f32) -> Result<Bx, String> {
    let n = vars.len() as u32;
    if !(2..=4).contains(&n) {
        return Err("kmap needs 2 to 4 variables".into());
    }
    if ones.iter().chain(dc).any(|&m| m >= 1 << n) {
        return Err(format!("minterms must be below {}", 1 << n));
    }
    let (rb, cb) = (n / 2, n - n / 2);
    let (rows, cols) = (1usize << rb, 1usize << cb);
    let cell = size * 2.4;
    let (x0, y0) = (size * 3.0, size * 3.0);
    let bits = |g: u32, w: u32| format!("{g:0w$b}", w = w as usize);
    let index = |r: usize, c: usize| (GRAY[r] << cb) | GRAY[c];
    let mut b = Bx::default();
    label(&mut b, 0.0, size, size, format!("{} \\ {}", vars[..rb as usize].concat(), vars[rb as usize..].concat()));
    for c in 0..cols {
        label(&mut b, x0 + (c as f32 + 0.3) * cell, y0 - size * 0.4, size, bits(GRAY[c], cb));
    }
    for r in 0..rows {
        let y = y0 + r as f32 * cell;
        label(&mut b, size * 1.2, y + cell * 0.65, size, bits(GRAY[r], rb));
        for c in 0..cols {
            let (x, m) = (x0 + c as f32 * cell, index(r, c));
            rect(&mut b, x, y, x + cell, y + cell);
            let v = if ones.contains(&m) { "1" } else if dc.contains(&m) { "X" } else { "0" };
            label(&mut b, x + cell * 0.38, y + cell * 0.65, size, v);
        }
    }
    let groups = minimise(n, ones, dc);
    // Contiguous runs, so a group that wraps round the edge is drawn in pieces.
    let runs = |hit: Vec<bool>| {
        let mut out: Vec<(usize, usize)> = vec![];
        for (i, h) in hit.into_iter().enumerate() {
            match out.last_mut() {
                Some(last) if h && last.1 == i => last.1 = i + 1,
                _ if h => out.push((i, i + 1)),
                _ => {}
            }
        }
        out
    };
    for (k, &(m, v)) in groups.iter().enumerate() {
        let inset = 4.0 + (k % 4) as f32 * 3.5;
        let rh = runs((0..rows).map(|r| (0..cols).any(|c| index(r, c) & m == v)).collect());
        let ch = runs((0..cols).map(|c| (0..rows).any(|r| index(r, c) & m == v)).collect());
        for &(r0, r1) in &rh {
            for &(c0, c1) in &ch {
                rect(&mut b, x0 + c0 as f32 * cell + inset, y0 + r0 as f32 * cell + inset, x0 + c1 as f32 * cell - inset, y0 + r1 as f32 * cell - inset);
            }
        }
    }
    label(&mut b, 0.0, y0 + rows as f32 * cell + size * 1.5, size, format!("F = {}", expression(vars, &groups)));
    b.asc = 0.0;
    Ok(b)
}

/// `r`, `x`: load impedance divided by the line impedance. `rad`: chart radius.
pub fn smith(r: f32, x: f32, rad: f32) -> Result<Bx, String> {
    if !(r >= 0.0 && r.is_finite() && x.is_finite()) {
        return Err("smith needs a finite impedance with resistance >= 0".into());
    }
    let mut b = Bx::default();
    let at = |u: f32, v: f32| [rad * (1.0 + u), rad * (1.0 - v)];
    let circle = |cu: f32, cv: f32, cr: f32| {
        (0..=180).map(move |i| {
            let t = (i as f32 * 2.0).to_radians();
            (cu + cr * t.cos(), cv + cr * t.sin())
        })
    };
    for k in [0.0, 0.2, 0.5, 1.0, 2.0, 5.0] {
        stroke(&mut b, circle(k / (k + 1.0), 0.0, 1.0 / (k + 1.0)).map(|(u, v)| at(u, v)).collect());
    }
    for k in [0.2f32, 0.5, 1.0, 2.0, 5.0, -0.2, -0.5, -1.0, -2.0, -5.0] {
        let mut run = vec![];
        for (u, v) in circle(1.0, 1.0 / k, 1.0 / k.abs()).chain(circle(1.0, 1.0 / k, 1.0 / k.abs())) {
            if u * u + v * v <= 1.001 {
                run.push(at(u, v));
            } else if run.len() > 1 {
                stroke(&mut b, std::mem::take(&mut run));
                break;
            } else {
                run.clear();
            }
        }
    }
    stroke(&mut b, vec![at(-1.0, 0.0), at(1.0, 0.0)]);
    let d = (r + 1.0) * (r + 1.0) + x * x;
    let (u, v) = ((r * r - 1.0 + x * x) / d, 2.0 * x / d);
    let mag = (u * u + v * v).sqrt();
    stroke(&mut b, circle(0.0, 0.0, mag).map(|(u, v)| at(u, v)).collect());
    stroke(&mut b, circle(u, v, 6.0 / rad).map(|(u, v)| at(u, v)).collect());
    let vswr = if mag < 0.999 { format!("{:.2}", (1.0 + mag) / (1.0 - mag)) } else { "∞".into() };
    let note = format!("z = {r:.2} {} j{:.2}   |Γ| = {mag:.2} ∠ {:.0}°   VSWR = {vswr}", if x < 0.0 { "−" } else { "+" }, x.abs(), v.atan2(u).to_degrees());
    label(&mut b, 0.0, rad * 2.0 + 30.0, 20.0, note);
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solve(n: &[&str], ones: &[u32], dc: &[u32]) -> String {
        let v: Vec<String> = n.iter().map(|s| s.to_string()).collect();
        expression(&v, &minimise(v.len() as u32, ones, dc))
    }

    #[test]
    fn karnaugh() {
        assert_eq!(solve(&["A", "B"], &[1, 3], &[]), "B");
        assert_eq!(solve(&["A", "B", "C", "D"], &[0, 2, 8, 10], &[]), "B'D'");
        assert_eq!(solve(&["A", "B", "C"], &[1, 3], &[5, 7]), "C");
        assert_eq!(solve(&["A", "B"], &[], &[]), "0");
        assert_eq!(solve(&["A", "B"], &[0, 1, 2, 3], &[]), "1");
        assert!(kmap(&["A".into()], &[], &[], 24.0).is_err());
    }

    #[test]
    fn smith_chart() {
        assert!(smith(1.0, 0.0, 200.0).is_ok());
        assert!(smith(-1.0, 0.0, 200.0).is_err());
    }
}
