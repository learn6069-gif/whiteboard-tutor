//! Shape palette and SVG export. Neither needs the AI or a network connection.

use crate::lesson::{parse_color, Lesson, Op, BOARD_H, BOARD_W};

pub const SHAPES: &[(&str, &str)] = &[
    ("Flat shapes", "parallelogram trapezium rhombus kite semicircle sector annulus star cross"),
    ("3D solids", "cube cuboid pyramid prism frustum hemisphere"),
    ("Structures and loads", "beam pin_support roller_support fixed_support point_load udl moment"),
    ("Machines", "spring damper gear pulley"),
    ("Electrical", "ground fuse voltmeter ammeter motor generator transformer"),
    ("Process plant", "valve pump tank heat_exchanger"),
    ("Physics", "convex_lens concave_lens concave_mirror incline pendulum"),
    ("Chemistry", "benzene beaker flask"),
    ("Safety signs", "warning_sign high_voltage_sign prohibition_sign mandatory_sign"),
    ("Maths and drawing", "brace matrix_brackets axes3d north_arrow"),
];

fn paint(c: &Option<String>) -> String {
    let [r, g, b] = c.as_deref().and_then(parse_color).unwrap_or([34, 34, 34]);
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn pen(c: &Option<String>, width: f32, dashed: bool, fill: &Option<String>) -> String {
    let fill = match fill {
        Some(_) => format!("{}\" fill-opacity=\"0.3", paint(fill)),
        None => "none".into(),
    };
    let dash = if dashed { " stroke-dasharray=\"8 6\"" } else { "" };
    format!("stroke=\"{}\" stroke-width=\"{width}\" fill=\"{fill}\"{dash}", paint(c))
}

fn text(out: &mut String, x: f32, y: f32, s: &str, size: f32, c: &Option<String>, anchor: &str) {
    out.push_str(&format!(
        "<text x=\"{x}\" y=\"{}\" font-size=\"{size}\" text-anchor=\"{anchor}\" fill=\"{}\">{}</text>\n",
        y + size * 0.85, paint(c), esc(s)
    ));
}

fn line(out: &mut String, a: [f32; 2], b: [f32; 2], style: &str) {
    out.push_str(&format!("<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" {style}/>\n", a[0], a[1], b[0], b[1]));
}

fn write(out: &mut String, op: &Op) {
    match op {
        Op::Group { ops, .. } => ops.iter().for_each(|o| write(out, o)),
        Op::Text { x, y, text: s, size, color, align, .. } => {
            let anchor = match align.as_deref() { Some("center") => "middle", Some("right") => "end", _ => "start" };
            text(out, x.unwrap_or(40.0), y.unwrap_or(36.0), s, *size, color, anchor);
        }
        Op::Frac { x, y, num, den, size, color } => {
            let (x, y) = (x.unwrap_or(40.0), y.unwrap_or(36.0));
            let w = num.chars().count().max(den.chars().count()) as f32 * size * 0.55 + size * 0.4;
            text(out, x + w / 2.0, y, num, *size, color, "middle");
            line(out, [x, y + size * 1.25], [x + w, y + size * 1.25], &pen(color, 2.0, false, &None));
            text(out, x + w / 2.0, y + size * 1.4, den, *size, color, "middle");
        }
        Op::Line { x1, y1, x2, y2, color, width, dashed, .. } => line(out, [*x1, *y1], [*x2, *y2], &pen(color, *width, *dashed, &None)),
        Op::Arrow { x1, y1, x2, y2, color, width, dashed, .. } => {
            let (a, b) = ([*x1, *y1], [*x2, *y2]);
            line(out, a, b, &pen(color, *width, *dashed, &None));
            let u = crate::geom::unit(a, b);
            for side in [-6.0, 6.0] {
                line(out, b, [b[0] - u[0] * 14.0 - u[1] * side, b[1] - u[1] * 14.0 + u[0] * side], &pen(color, *width, false, &None));
            }
        }
        Op::Rect { x, y, w, h, color, width, fill, dashed, .. } => out.push_str(&format!(
            "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" {}/>\n", pen(color, *width, *dashed, fill))),
        Op::Ellipse { cx, cy, rx, ry, color, width, fill, dashed, .. } => out.push_str(&format!(
            "<ellipse cx=\"{cx}\" cy=\"{cy}\" rx=\"{rx}\" ry=\"{ry}\" {}/>\n", pen(color, *width, *dashed, fill))),
        Op::Path { points, color, width, closed, fill, dashed, smooth, .. } => {
            let pts = if *smooth { crate::geom::catmull_rom(points, *closed, 12) } else { points.clone() };
            let list: Vec<String> = pts.iter().map(|p| format!("{},{}", p[0], p[1])).collect();
            let tag = if *closed { "polygon" } else { "polyline" };
            out.push_str(&format!("<{tag} points=\"{}\" {}/>\n", list.join(" "), pen(color, *width, *dashed, fill)));
        }
        Op::Arc { cx, cy, r, start, end, color, width, .. } => {
            let list: Vec<String> = (0..=48).map(|i| {
                let a = (start + (end - start) * i as f32 / 48.0).to_radians();
                format!("{},{}", cx + r * a.cos(), cy - r * a.sin())
            }).collect();
            out.push_str(&format!("<polyline points=\"{}\" {}/>\n", list.join(" "), pen(color, *width, false, &None)));
        }
        Op::Highlight { x, y, w, h, .. } => out.push_str(&format!(
            "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" fill=\"#ffe650\" fill-opacity=\"0.4\"/>\n")),
        _ => {}
    }
}

/// The current drawing area of the lesson as a standalone SVG picture.
pub fn to_svg(l: &Lesson) -> String {
    let ops: Vec<Op> = crate::scene::final_scene(l).into_iter().flat_map(|o| o.ops).collect();
    let full = [0.0, 0.0, BOARD_W, BOARD_H];
    let b = crate::lesson::union_bbox(ops.iter().filter_map(Op::bbox)).unwrap_or(full);
    // bbox is [x0, y0, x1, y1]; keep at least the normal board in view.
    let (x0, y0) = (b[0].min(0.0) - 20.0, b[1].min(0.0) - 20.0);
    let (w, h) = (b[2].max(BOARD_W) + 20.0 - x0, b[3].max(BOARD_H) + 20.0 - y0);
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{x0} {y0} {w} {h}\" width=\"{w}\" height=\"{h}\" font-family=\"sans-serif\">\n<rect x=\"{x0}\" y=\"{y0}\" width=\"{w}\" height=\"{h}\" fill=\"#fff\"/>\n"
    );
    ops.iter().for_each(|o| write(&mut out, o));
    out.push_str("</svg>\n");
    out
}
