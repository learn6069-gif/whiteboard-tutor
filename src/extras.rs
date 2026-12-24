//! Shape palette and SVG export. Neither needs the AI or a network connection.

use crate::lesson::{parse_color, Lesson, Op, BOARD_H, BOARD_W};

pub const SHAPES: &[(&str, &str)] = &[
    ("Flat shapes", "parallelogram trapezium rhombus kite semicircle sector annulus star cross"),
    ("3D solids", "cube cuboid pyramid prism frustum hemisphere"),
    ("Structures and loads", "beam pin_support roller_support fixed_support point_load udl moment"),
    ("Machines", "spring damper gear pulley"),
    ("Electrical", "ground fuse voltmeter ammeter motor generator transformer"),
    ("Automation and process", "sensor thermocouple strain_gauge solenoid cylinder_single cylinder_double valve_3_2 hydraulic_pump pneumatic_source relief_valve ladder_coil instrument instrument_panel distillation_column cstr pfr furnace"),
    ("Digital blocks", "d_flipflop jk_flipflop t_flipflop sr_flipflop mux2 mux4 demux4"),
    ("Power and switching", "three_phase_star three_phase_delta relay_coil contact_no contact_nc circuit_breaker isolator busbar sld_transformer sld_generator sld_motor current_transformer load"),
    ("Communication and ECE blocks", "antenna dipole amplifier attenuator rf_mixer oscillator lpf hpf bpf bsf adc dac phase_shifter speaker microphone coax encoder decoder register counter alu"),
    ("Signals and modulation", "am_wave fm_wave ask_wave fsk_wave psk_wave constellation_bpsk constellation_qpsk constellation_8psk constellation_16qam"),
    ("Crystals and defects", "sc_cell bcc_cell fcc_cell hcp_cell edge_dislocation vacancy interstitial substitutional"),
    ("Material curves", "stress_strain_ductile stress_strain_brittle sn_curve creep_curve cooling_curve_pure cooling_curve_alloy ttt_diagram isomorphous_diagram eutectic_diagram dbtt_curve"),
    ("Microstructures", "equiaxed_grains columnar_grains dendrite pearlite martensite spheroidite"),
    ("Testing and processing", "tensile_specimen charpy_test brinell_test vickers_indent rolling extrusion wire_drawing forging sand_mould v_weld blast_furnace crucible"),
    ("Data structures", "array stack queue linked_list binary_tree graph_network hash_table"),
    ("Networks and hardware", "server database cloud router network_switch firewall desktop_pc laptop smartphone wifi cpu_chip ram_module hard_disk"),
    ("Software and databases", "uml_actor uml_class uml_usecase uml_package er_entity er_weak_entity er_relationship er_attribute document_file folder"),
    ("Aerodynamics and flight", "airfoil airfoil_cambered airfoil_flap flight_forces streamlines normal_shock oblique_shock wind_tunnel"),
    ("Aircraft and propulsion", "aircraft_top aircraft_side helicopter propeller turbojet turbofan ramjet cd_nozzle rocket"),
    ("Space and flight curves", "satellite elliptical_orbit hohmann_transfer lift_curve drag_polar vn_diagram body_axes"),
    ("Process plant", "valve pump tank heat_exchanger"),
    ("Physics", "convex_lens concave_lens concave_mirror incline pendulum"),
    ("Sections and plant parts", "i_section t_section angle_section channel_section box_section bolt bearing check_valve compressor mixer"),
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

// ---------------------------------------------------------------------------------------------
// Printable handout: one A4 sheet (1240 x 1754 px, 150 dpi) per board, then the narration
// ---------------------------------------------------------------------------------------------

const PW: f32 = 1240.0;
const PH: f32 = 1754.0;
const M: f32 = 70.0;

fn wrap(s: &str, max: usize) -> Vec<String> {
    let mut lines = vec![];
    let mut cur = String::new();
    for w in s.split_whitespace() {
        if !cur.is_empty() && cur.chars().count() + 1 + w.chars().count() > max {
            lines.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(w);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

struct Sheet {
    out: String,
    y: f32,
}

fn new_sheet(title: &str, doc: &str, page: Option<usize>, whole_mark: Option<[u8; 3]>, cont: bool) -> Sheet {
    let mut s = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {PW} {PH}\" width=\"{PW}\" height=\"{PH}\" font-family=\"sans-serif\">\n<rect width=\"{PW}\" height=\"{PH}\" fill=\"#fff\"/>\n"
    );
    s.push_str(&format!(
        "<text x=\"{M}\" y=\"78\" font-size=\"34\" font-weight=\"bold\" fill=\"#222\">{}{}</text>\n",
        esc(title),
        if cont { " (continued)" } else { "" }
    ));
    if !doc.is_empty() {
        s.push_str(&format!("<text x=\"{M}\" y=\"108\" font-size=\"20\" fill=\"#6e768a\">{}</text>\n", esc(doc)));
    }
    if let Some(p) = page {
        let label = format!("p. {}", p + 1);
        s.push_str(&format!("<text x=\"{}\" y=\"78\" font-size=\"34\" text-anchor=\"end\" fill=\"#6e768a\">{label}</text>\n", PW - M));
        if let Some([r, g, b]) = whole_mark {
            let cx = PW - M - label.chars().count() as f32 * 20.0 - 30.0;
            s.push_str(&format!("<circle cx=\"{cx}\" cy=\"66\" r=\"12\" fill=\"#{r:02x}{g:02x}{b:02x}\"/>\n"));
        }
    }
    s.push_str(&format!("<line x1=\"{M}\" y1=\"126\" x2=\"{}\" y2=\"126\" stroke=\"#c9ced8\" stroke-width=\"2\"/>\n", PW - M));
    Sheet { out: s, y: 152.0 }
}

fn finish(mut s: Sheet) -> String {
    s.out.push_str(&format!(
        "<text x=\"{}\" y=\"{}\" font-size=\"18\" text-anchor=\"middle\" fill=\"#98a0b3\">Whiteboard Tutor handout · sheet @@N@@ of @@T@@</text>\n</svg>\n",
        PW / 2.0, PH - 36.0
    ));
    s.out
}

/// SVG for every sheet of the handout: each board with its "p. N" label, the student's notes and
/// weak-area marks layered on it, and the narration as numbered captions underneath.
pub fn handout_pages(l: &Lesson, board: &crate::board::Board, doc: &str) -> Vec<String> {
    let mut pages: Vec<String> = vec![];
    for b in crate::board::export_boards(l) {
        let whole = board.marks.iter().find(|a| a.rect.is_none() && Some(a.page) == b.page).map(|a| a.mark.rgb());
        let mut sh = new_sheet(&l.title, doc, b.page, whole, false);

        let (x0, y0) = (b.bounds[0] - 30.0, b.bounds[1] - 30.0);
        let (vw, vh) = ((b.bounds[2] - b.bounds[0] + 60.0).max(200.0), (b.bounds[3] - b.bounds[1] + 60.0).max(150.0));
        let w = PW - 2.0 * M;
        let h = (w * vh / vw).min(1000.0);
        let mut body = String::new();
        for (shift, ops) in &b.objects {
            body.push_str(&format!("<g transform=\"translate({} {})\">\n", shift[0], shift[1]));
            ops.iter().for_each(|o| write(&mut body, o));
            body.push_str("</g>\n");
        }
        body.push_str(&board.overlay_svg_in([x0, y0, x0 + vw, y0 + vh]));
        sh.out.push_str(&format!(
            "<rect x=\"{M}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" fill=\"#fffffd\" stroke=\"#c9ced8\" stroke-width=\"2\"/>\n<svg x=\"{M}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" viewBox=\"{x0} {y0} {vw} {vh}\" preserveAspectRatio=\"xMidYMid meet\">\n{body}</svg>\n",
            y = sh.y
        ));
        sh.y += h + 44.0;

        let caps: Vec<&str> = b.steps.clone().map(|i| l.narration(i).trim()).filter(|t| !t.is_empty()).collect();
        if !caps.is_empty() {
            sh.out.push_str(&format!("<text x=\"{M}\" y=\"{}\" font-size=\"24\" font-weight=\"bold\" fill=\"#333\">What was said</text>\n", sh.y));
            sh.y += 20.0;
        }
        for (k, t) in caps.iter().enumerate() {
            let lines = wrap(&format!("{}. {}", k + 1, t), 88);
            let need = lines.len() as f32 * 30.0 + 14.0;
            if sh.y + need > PH - M - 30.0 {
                pages.push(finish(sh));
                sh = new_sheet(&l.title, doc, b.page, whole, true);
            }
            for ln in lines {
                sh.out.push_str(&format!("<text x=\"{M}\" y=\"{}\" font-size=\"22\" fill=\"#333\">{}</text>\n", sh.y + 22.0, esc(&ln)));
                sh.y += 30.0;
            }
            sh.y += 14.0;
        }
        pages.push(finish(sh));
    }
    let total = pages.len().to_string();
    pages.iter().enumerate().map(|(i, p)| p.replace("@@N@@", &(i + 1).to_string()).replace("@@T@@", &total)).collect()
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
