//! Describes the layout of a page picture in words, for a model that only reads text:
//! where the labels are (Tesseract TSV) and where the closed shapes and straight lines are
//! (simple pixel analysis). It is a hint, not vision: arrowheads, slanted lines and symbols
//! such as resistors are not recognised.

use anyhow::Result;
use image::GrayImage;

const MAX_LABELS: usize = 80;
const MAX_SHAPES: usize = 30;
const MAX_LINES: usize = 40;

/// Pixel box: left, top, right, bottom (right and bottom are exclusive).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Box4 {
    pub l: u32,
    pub t: u32,
    pub r: u32,
    pub b: u32,
}

#[derive(Clone, Debug)]
pub struct Label {
    pub text: String,
    pub at: Box4,
}

#[derive(Clone, Debug)]
pub struct Shape {
    pub kind: &'static str,
    pub at: Box4,
}

/// A horizontal or vertical line from (x1, y1) to (x2, y2).
#[derive(Clone, Copy, Debug)]
pub struct Segment {
    pub x1: u32,
    pub y1: u32,
    pub x2: u32,
    pub y2: u32,
}

/// Words of `tesseract ... tsv`, joined into labels. Words far apart on one line stay separate.
pub fn parse_tsv(tsv: &str) -> Vec<Label> {
    let mut out: Vec<Label> = Vec::new();
    let mut last_line = None;
    for row in tsv.lines().skip(1) {
        let f: Vec<&str> = row.split('\t').collect();
        if f.len() < 12 || f[0] != "5" {
            continue;
        }
        let num = |i: usize| f[i].parse::<u32>().ok();
        let (Some(l), Some(t), Some(w), Some(h)) = (num(6), num(7), num(8), num(9)) else { continue };
        let conf: f32 = f[10].parse().unwrap_or(-1.0);
        let text = f[11].trim();
        // shape outlines are often misread as punctuation
        if conf < 45.0 || !text.chars().any(char::is_alphanumeric) {
            continue;
        }
        let line = (f[2].to_string(), f[3].to_string(), f[4].to_string());
        let at = Box4 { l, t, r: l + w, b: t + h };
        match out.last_mut() {
            Some(prev) if last_line.as_ref() == Some(&line) && l.saturating_sub(prev.at.r) <= h * 3 / 2 => {
                prev.text.push(' ');
                prev.text.push_str(text);
                prev.at = Box4 { l: prev.at.l.min(l), t: prev.at.t.min(t), r: prev.at.r.max(at.r), b: prev.at.b.max(at.b) };
            }
            _ => out.push(Label { text: text.to_string(), at }),
        }
        last_line = Some(line);
    }
    out
}

/// Black/white threshold that best separates the two groups of grey levels (Otsu).
fn threshold(img: &GrayImage) -> u8 {
    let mut hist = [0u64; 256];
    img.pixels().for_each(|p| hist[p.0[0] as usize] += 1);
    let total: u64 = hist.iter().sum();
    let sum: f64 = hist.iter().enumerate().map(|(i, &n)| i as f64 * n as f64).sum();
    let (mut below, mut below_sum, mut best, mut cut) = (0u64, 0.0, 0.0, 127u8);
    for i in 0..256 {
        below += hist[i];
        below_sum += i as f64 * hist[i] as f64;
        let above = total - below;
        if below == 0 || above == 0 {
            continue;
        }
        let d = below_sum / below as f64 - (sum - below_sum) / above as f64;
        let score = below as f64 * above as f64 * d * d;
        if score > best {
            (best, cut) = (score, i as u8);
        }
    }
    cut
}

struct Ink {
    w: usize,
    h: usize,
    px: Vec<bool>,
}

impl Ink {
    /// Dark pixels, with the text blanked so that letters such as "O" are not taken for shapes.
    fn new(img: &GrayImage, labels: &[Label]) -> Ink {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let cut = threshold(img);
        let mut px: Vec<bool> = img.pixels().map(|p| p.0[0] <= cut).collect();
        for l in labels {
            // a "word" taller than an eighth of the page is really a drawing
            if (l.at.b - l.at.t) as usize > h / 8 {
                continue;
            }
            for y in l.at.t as usize..(l.at.b as usize).min(h) {
                for x in l.at.l as usize..(l.at.r as usize).min(w) {
                    px[y * w + x] = false;
                }
            }
        }
        Ink { w, h, px }
    }
}

/// Closed shapes are areas of background that the page border cannot reach.
fn shapes(ink: &Ink) -> Vec<Shape> {
    let (w, h) = (ink.w, ink.h);
    let min_side = (w.max(h) / 60).max(16);
    let mut seen = ink.px.clone();
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if seen[start] {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let mut cells = Vec::new();
        let (mut l, mut t, mut r, mut b, mut open) = (w, h, 0, 0, false);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            cells.push(i);
            (l, t, r, b) = (l.min(x), t.min(y), r.max(x + 1), b.max(y + 1));
            open |= x == 0 || y == 0 || x == w - 1 || y == h - 1;
            let next = [(x > 0).then(|| i - 1), (x + 1 < w).then(|| i + 1), (y > 0).then(|| i - w), (y + 1 < h).then(|| i + w)];
            for n in next.into_iter().flatten() {
                if !seen[n] {
                    seen[n] = true;
                    stack.push(n);
                }
            }
        }
        let (bw, bh) = (r - l, b - t);
        if open || bw < min_side || bh < min_side || bw * bh > w * h * 8 / 10 {
            continue;
        }
        let fill = cells.len() as f32 / (bw * bh) as f32;
        // width of the hole a fifth, half and four fifths of the way down
        let mut widths = [0usize; 3];
        for &i in &cells {
            let y = i / w - t;
            for (k, row) in [bh / 5, bh / 2, bh * 4 / 5].into_iter().enumerate() {
                widths[k] += (y == row) as usize;
            }
        }
        let [top, middle, bottom] = widths.map(|v| v as f32 / bw as f32);
        let kind = if fill > 0.9 {
            "rectangle"
        } else if (0.72..0.84).contains(&fill) && top < middle && bottom < middle {
            "circle/ellipse"
        } else if (0.42..0.6).contains(&fill) && top < middle * 0.7 && bottom < middle * 0.7 {
            "diamond"
        } else if (0.4..0.6).contains(&fill) && (top - bottom).abs() > 0.4 {
            "triangle"
        } else {
            continue;
        };
        out.push(Shape { kind, at: Box4 { l: l as u32, t: t as u32, r: r as u32, b: b as u32 } });
    }
    // largest first, then in reading order
    out.sort_by_key(|s| std::cmp::Reverse((s.at.r - s.at.l) as u64 * (s.at.b - s.at.t) as u64));
    out.truncate(MAX_SHAPES);
    out.sort_by_key(|s| (s.at.t, s.at.l));
    out
}

/// Long unbroken horizontal (or, with `flip`, vertical) strokes.
fn strokes(ink: &Ink, flip: bool) -> Vec<Segment> {
    let (long, short) = if flip { (ink.h, ink.w) } else { (ink.w, ink.h) };
    let min_len = (ink.w.max(ink.h) / 30).max(30);
    let thick = (ink.w.max(ink.h) / 100).max(8);
    // (start, end, first row, last row)
    let mut runs: Vec<(usize, usize, usize, usize)> = Vec::new();
    for row in 0..short {
        let mut start = None;
        for i in 0..=long {
            let dark = i < long && ink.px[if flip { i * ink.w + row } else { row * ink.w + i }];
            match (dark, start) {
                (true, None) => start = Some(i),
                (false, Some(s)) => {
                    if i - s >= min_len {
                        match runs.iter_mut().rev().find(|r| r.3 + 1 >= row && s < r.1 && i > r.0) {
                            Some(r) => *r = (r.0.min(s), r.1.max(i), r.2, row),
                            None => runs.push((s, i, row, row)),
                        }
                    }
                    start = None;
                }
                _ => {}
            }
        }
    }
    runs.into_iter()
        .filter(|r| r.3 - r.2 < thick) // thicker than a line: a filled block
        .map(|(s, e, a, b)| {
            let (s, e, m) = (s as u32, e as u32, ((a + b) / 2) as u32);
            if flip {
                Segment { x1: m, y1: s, x2: m, y2: e }
            } else {
                Segment { x1: s, y1: m, x2: e, y2: m }
            }
        })
        .collect()
}

fn near(a: u32, b: u32, tol: u32) -> bool {
    a.abs_diff(b) <= tol
}

/// Is this stroke just a side of a shape?
fn is_outline(s: &Segment, shapes: &[Shape], tol: u32) -> bool {
    shapes.iter().any(|sh| {
        let b = sh.at;
        if s.y1 == s.y2 {
            (near(s.y1, b.t, tol) || near(s.y1, b.b, tol)) && s.x1 + tol >= b.l && s.x2 <= b.r + tol
        } else {
            (near(s.x1, b.l, tol) || near(s.x1, b.r, tol)) && s.y1 + tol >= b.t && s.y2 <= b.b + tol
        }
    })
}

fn touching(x: u32, y: u32, shapes: &[Shape], tol: u32) -> Option<usize> {
    shapes.iter().position(|s| x + tol >= s.at.l && x <= s.at.r + tol && y + tol >= s.at.t && y <= s.at.b + tol)
}

/// Shapes and free-standing lines of a page picture.
pub fn analyse(img: &GrayImage, labels: &[Label]) -> (Vec<Shape>, Vec<Segment>) {
    let ink = Ink::new(img, labels);
    let shapes = shapes(&ink);
    let tol = (img.width().max(img.height()) / 100).max(6);
    let mut lines = strokes(&ink, false);
    lines.extend(strokes(&ink, true));
    lines.retain(|s| !is_outline(s, &shapes, tol));
    lines.truncate(MAX_LINES);
    (shapes, lines)
}

/// The text for the model. Empty when there is no drawing, so plain text pages cost nothing.
pub fn describe(img: &GrayImage, labels: &[Label]) -> String {
    let (shapes, lines) = analyse(img, labels);
    if shapes.is_empty() && lines.len() < 2 {
        return String::new();
    }
    // 0..1000 across the page width, the same scale for both directions
    let scale = 1000.0 / img.width().max(1) as f32;
    let n = |v: u32| (v as f32 * scale).round() as u32;
    let tol = (img.width().max(img.height()) / 60).max(10);
    let mut out = String::from("\n\n--- FIGURE LAYOUT (detected automatically, may be incomplete or wrong; x right, y down, page width = 1000) ---\n");
    for (i, s) in shapes.iter().enumerate() {
        out.push_str(&format!("shape {}: {} x {}..{} y {}..{}\n", i + 1, s.kind, n(s.at.l), n(s.at.r), n(s.at.t), n(s.at.b)));
    }
    for s in &lines {
        let dir = if s.y1 == s.y2 { "horizontal" } else { "vertical" };
        out.push_str(&format!("{dir} line ({},{}) to ({},{})", n(s.x1), n(s.y1), n(s.x2), n(s.y2)));
        let ends = [touching(s.x1, s.y1, &shapes, tol), touching(s.x2, s.y2, &shapes, tol)];
        match ends {
            [Some(a), Some(b)] if a != b => out.push_str(&format!(" joins shape {} and shape {}", a + 1, b + 1)),
            [Some(a), _] | [_, Some(a)] => out.push_str(&format!(" touches shape {}", a + 1)),
            _ => {}
        }
        out.push('\n');
    }
    for l in labels.iter().take(MAX_LABELS) {
        let (x, y) = ((l.at.l + l.at.r) / 2, (l.at.t + l.at.b) / 2);
        out.push_str(&format!("label \"{}\" at ({},{})", l.text, n(x), n(y)));
        // the smallest shape around the label
        let inside = shapes
            .iter()
            .enumerate()
            .filter(|(_, s)| x > s.at.l && x < s.at.r && y > s.at.t && y < s.at.b)
            .min_by_key(|(_, s)| (s.at.r - s.at.l) as u64 * (s.at.b - s.at.t) as u64);
        if let Some((i, _)) = inside {
            out.push_str(&format!(" inside shape {}", i + 1));
        }
        out.push('\n');
    }
    out.push_str("--- END FIGURE LAYOUT ---");
    out
}

/// Run both analyses on an encoded page image.
pub fn from_image(cfg: &crate::tools::ToolCfg, image: &[u8]) -> Result<String> {
    // page mode 11: find scattered text, which suits labels in a drawing
    let labels = parse_tsv(&crate::tools::ocr_tsv(cfg, image, "jpg", 11)?);
    let img = image::load_from_memory(image)?.to_luma8();
    Ok(describe(&img, &labels))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Luma;

    fn page() -> GrayImage {
        GrayImage::from_pixel(1000, 600, Luma([255]))
    }

    fn dark(img: &mut GrayImage, l: u32, t: u32, r: u32, b: u32) {
        for y in t..b {
            for x in l..r {
                img.put_pixel(x, y, Luma([0]));
            }
        }
    }

    fn frame(img: &mut GrayImage, l: u32, t: u32, r: u32, b: u32) {
        dark(img, l, t, r, t + 3);
        dark(img, l, b - 3, r, b);
        dark(img, l, t, l + 3, b);
        dark(img, r - 3, t, r, b);
    }

    #[test]
    fn two_boxes_a_circle_and_a_wire() {
        let mut img = page();
        frame(&mut img, 100, 100, 300, 200);
        frame(&mut img, 600, 100, 800, 200);
        dark(&mut img, 300, 149, 600, 152);
        for y in 0..600i32 {
            for x in 0..1000i32 {
                let d = (((x - 500).pow(2) + (y - 400).pow(2)) as f32).sqrt();
                if (58.0..61.0).contains(&d) {
                    img.put_pixel(x as u32, y as u32, Luma([0]));
                }
            }
        }
        let (shapes, lines) = analyse(&img, &[]);
        let kinds: Vec<_> = shapes.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, ["rectangle", "rectangle", "circle/ellipse"]);
        assert_eq!(lines.len(), 1, "{lines:?}");
        let labels = vec![Label { text: "Amp".into(), at: Box4 { l: 170, t: 135, r: 230, b: 165 } }];
        let text = describe(&img, &labels);
        assert!(text.contains("joins shape 1 and shape 2"), "{text}");
        assert!(text.contains("label \"Amp\" at (200,150) inside shape 1"), "{text}");
    }

    #[test]
    fn a_blank_page_adds_nothing() {
        assert_eq!(describe(&page(), &[]), "");
    }

    #[test]
    fn tsv_words_are_joined_only_when_close() {
        let row = |left: u32, conf: u32, word: &str| format!("5\t1\t1\t1\t1\t1\t{left}\t10\t40\t20\t{conf}\t{word}");
        let tsv = ["header".to_string(), row(0, 90, "Low"), row(50, 90, "pass"), row(400, 90, "Output"), row(500, 10, "noise"), row(600, 90, "|")].join("\n");
        let got: Vec<_> = parse_tsv(&tsv).into_iter().map(|l| l.text).collect();
        assert_eq!(got, ["Low pass", "Output"]);
    }

    /// End to end with the real Tesseract: FIGURE_PNG=page.png cargo test real_page -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_page() {
        let png = std::fs::read(std::env::var("FIGURE_PNG").unwrap()).unwrap();
        let (jpg, _) = crate::document::prepare_for_ocr(&png, None, 3600).unwrap();
        println!("{}", from_image(&crate::config::Config::default().tool_cfg(), &jpg).unwrap());
    }
}
