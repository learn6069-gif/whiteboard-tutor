//! The lesson model: what the AI tutor "draws" on the whiteboard, step by step.
//!
//! The model replies with JSON. Models are sloppy, so parsing is lenient: code fences and
//! `<think>` blocks are ignored, malformed operations are skipped (and reported) instead of
//! failing the whole lesson, and a small auto-layout pass fills in missing coordinates.
//!
//! Three kinds of operations exist (see `prompt.rs` for what the AI is told):
//! * primitives   - text, line, rect, ellipse, path, arc ... what the renderer can draw directly;
//! * high-level   - graph, plot, polygon, triangle, table, pie ... expanded into primitives by
//!   `compile.rs` (the AI writes `{"type":"plot","expr":"x^2"}`, the app computes the curve);
//! * edits        - erase, move, scale, recolor, set_text, mark ... change what is already on the
//!   board, addressed by the `id` the AI gave an object (applied by `scene.rs`).
//!
//! `Lesson::steps` is the raw lesson as written by the AI (this is what gets saved);
//! `Lesson::built` is the same lesson after compilation (this is what gets drawn).

use anyhow::{anyhow, Result};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Virtual whiteboard size. All coordinates in a lesson live in this space.
pub const BOARD_W: f32 = 1000.0;
pub const BOARD_H: f32 = 650.0;
pub const MARGIN_X: f32 = 40.0;
pub const MARGIN_Y: f32 = 36.0;
pub const GRAPH_W: f32 = 560.0;
pub const GRAPH_H: f32 = 360.0;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Lesson {
    pub title: String,
    pub steps: Vec<Step>,
    /// Compiled steps (same length as `steps`), rebuilt by [`Lesson::rebuild`]. Not saved.
    #[serde(skip)]
    pub built: Vec<Step>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Step {
    /// What the tutor says (also what gets spoken by TTS).
    #[serde(default)]
    pub narration: String,
    /// Wipe the tutor's earlier drawings before this step.
    #[serde(default)]
    pub clear: bool,
    /// Where a new area goes: "right", "below", "left", "above" or "note".
    #[serde(default)]
    pub place: String,
    #[serde(default)]
    pub ops: Vec<Op>,
    /// Document page (0-based) this step was taught from. Set by the app, never by the model.
    #[serde(default)]
    pub page: Option<usize>,
}

fn d_size() -> f32 {
    28.0
}
fn d_width() -> f32 {
    3.0
}
fn d_true() -> bool {
    true
}
fn d_one() -> f32 {
    1.0
}
fn d_rot() -> f32 {
    90.0
}
fn d_angle() -> f32 {
    30.0
}
fn d_xmin() -> f64 {
    -5.0
}
fn d_xmax() -> f64 {
    5.0
}
fn d_label_size() -> f32 {
    22.0
}
fn d_pt() -> f32 {
    6.0
}
fn d_arc_r() -> f32 {
    40.0
}
fn d_nl_w() -> f32 {
    840.0
}
fn d_nl_max() -> f64 {
    10.0
}

// Models sometimes write numbers where strings belong (labels, table cells, ...): accept both.
fn val_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Number(n) => crate::geom::fmt_num(n.as_f64().unwrap_or(0.0)),
        other => other.to_string(),
    }
}
fn de_str<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(val_to_string(&Value::deserialize(d)?))
}
fn de_opt_str<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let v = Option::<Value>::deserialize(d)?;
    Ok(v.filter(|v| !v.is_null()).map(|v| val_to_string(&v)))
}
fn de_strs<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let v = Option::<Vec<Value>>::deserialize(d)?;
    Ok(v.unwrap_or_default().iter().map(val_to_string).collect())
}
fn de_rows<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Vec<String>>, D::Error> {
    let v = Option::<Vec<Vec<Value>>>::deserialize(d)?;
    Ok(v.unwrap_or_default().iter().map(|r| r.iter().map(val_to_string).collect()).collect())
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NlMark {
    pub at: f64,
    #[serde(deserialize_with = "de_opt_str")]
    pub label: Option<String>,
    pub open: bool,
    pub color: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NlRange {
    /// `null`/missing = the range continues to the left end of the line (with an arrow).
    pub from: Option<f64>,
    /// `null`/missing = continues to the right end.
    pub to: Option<f64>,
    pub open_from: bool,
    pub open_to: bool,
    pub color: Option<String>,
}

/// A beam support: "pin", "roller" or "fixed".
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Support {
    #[serde(rename = "type", alias = "kind")]
    pub kind: String,
    pub at: f64,
    #[serde(deserialize_with = "de_opt_str")]
    pub label: Option<String>,
}

/// A load on a beam: "point" and "moment" use `at`; "udl" and "uvl" use `from`/`to`.
/// Forces are positive downwards, moments positive counter-clockwise.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Load {
    #[serde(rename = "type", alias = "kind")]
    pub kind: String,
    pub at: Option<f64>,
    pub from: Option<f64>,
    pub to: Option<f64>,
    pub value: f64,
    /// End intensity of a "uvl".
    pub value2: Option<f64>,
}

/// An arrow of a free-body or phasor diagram.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Vector {
    #[serde(deserialize_with = "de_opt_str")]
    pub label: Option<String>,
    pub mag: Option<f64>,
    /// Degrees, counter-clockwise from +x.
    pub angle: f32,
    pub color: Option<String>,
    pub dashed: bool,
}

/// One row of a timing diagram. `wave`: 0, 1, z, x, and "." to hold the previous state.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Signal {
    #[serde(deserialize_with = "de_str")]
    pub name: String,
    #[serde(deserialize_with = "de_str")]
    pub wave: String,
}

fn d_m() -> String {
    "m".into()
}
fn d_kn() -> String {
    "kN".into()
}
fn d_newton() -> String {
    "N".into()
}
fn d_mpa() -> String {
    "MPa".into()
}
fn d_hatch_angle() -> f32 {
    45.0
}
fn d_spacing() -> f32 {
    12.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Op {
    // ------------------------------------------------------------------ primitives
    Text {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(deserialize_with = "de_str")]
        text: String,
        #[serde(default = "d_size")]
        size: f32,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        bold: bool,
        /// "left" (default), "center" or "right": which side of `x` the text hangs on.
        #[serde(default)]
        align: Option<String>,
    },
    /// A program in the calculation language (see `calc.rs`). Later text quotes results as `{=name}`.
    Calc {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(deserialize_with = "de_str")]
        code: String,
        /// Write the working on the board.
        #[serde(default = "d_true")]
        show: bool,
        #[serde(default = "d_size")]
        size: f32,
        #[serde(default)]
        color: Option<String>,
        /// Restarts the random numbers; the same seed gives the same numbers.
        #[serde(default)]
        seed: Option<u64>,
        /// Unit written after a result, by variable name.
        #[serde(default)]
        units: std::collections::BTreeMap<String, String>,
    },
    /// Linear maths notation, laid out in two dimensions by `mathtext.rs`.
    Math {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(deserialize_with = "de_str")]
        expr: String,
        #[serde(default = "d_size")]
        size: f32,
        #[serde(default)]
        color: Option<String>,
    },
    /// Karnaugh map; the app finds the minimal expression.
    Kmap {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(deserialize_with = "de_strs")]
        vars: Vec<String>,
        #[serde(default)]
        ones: Vec<u32>,
        #[serde(default)]
        dontcare: Vec<u32>,
    },
    /// Smith chart for a load `r + jx` ohms on a `z0` line.
    Smith {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        r: f32,
        #[serde(default)]
        xl: f32,
        #[serde(default)]
        z0: Option<f32>,
    },
    /// Calculated mechanical figures, see `mech.rs`.
    Mech {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(flatten)]
        spec: crate::mech::Spec,
    },
    Frac {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(deserialize_with = "de_str")]
        num: String,
        #[serde(deserialize_with = "de_str")]
        den: String,
        #[serde(default = "d_size")]
        size: f32,
        #[serde(default)]
        color: Option<String>,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        #[serde(default)]
        dashed: bool,
    },
    Arrow {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        #[serde(default)]
        dashed: bool,
    },
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        dashed: bool,
    },
    Ellipse {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        dashed: bool,
    },
    /// A polyline / polygon. `smooth` bends it through the points (hand-drawn curves).
    Path {
        points: Vec<[f32; 2]>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        #[serde(default)]
        closed: bool,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        dashed: bool,
        #[serde(default)]
        smooth: bool,
    },
    /// A translucent marker rectangle.
    Highlight {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        #[serde(default)]
        color: Option<String>,
    },
    /// Circular arc; angles in degrees, 0 = right, 90 = up, drawn counter-clockwise from `start` to `end`.
    Arc {
        cx: f32,
        cy: f32,
        r: f32,
        start: f32,
        end: f32,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
    },
    /// Several ops drawn as one object (also how `id`s are attached). Created by the compiler.
    Group {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        kind: Option<String>,
        ops: Vec<Op>,
        /// Playback speed multiplier of the whole group.
        #[serde(default = "d_one")]
        speed: f32,
    },

    // ------------------------------------------------------------------ edits
    /// Remove an object by `target` id, or everything fully inside `area` [x, y, w, h], or `all`.
    Erase {
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        area: Option<[f32; 4]>,
        #[serde(default)]
        all: bool,
    },
    Move {
        target: String,
        #[serde(default)]
        dx: f32,
        #[serde(default)]
        dy: f32,
    },
    Scale {
        target: String,
        factor: f32,
        #[serde(default)]
        cx: Option<f32>,
        #[serde(default)]
        cy: Option<f32>,
    },
    Recolor {
        target: String,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        fill: Option<String>,
    },
    SetText {
        target: String,
        #[serde(deserialize_with = "de_str")]
        text: String,
    },
    /// Draw attention to an object: style "circle" (default), "box", "underline", "strike", "highlight".
    Mark {
        target: String,
        #[serde(default)]
        style: Option<String>,
        #[serde(default)]
        color: Option<String>,
    },

    // ------------------------------------------------------------------ high-level (expanded by compile.rs)
    /// Coordinate plane: grid, axes, tick labels. Other ops refer to it by `graph` (its id).
    Graph {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(default)]
        w: Option<f32>,
        #[serde(default)]
        h: Option<f32>,
        #[serde(default = "d_xmin")]
        xmin: f64,
        #[serde(default = "d_xmax")]
        xmax: f64,
        #[serde(default = "d_xmin")]
        ymin: f64,
        #[serde(default = "d_xmax")]
        ymax: f64,
        #[serde(default)]
        xstep: Option<f64>,
        #[serde(default)]
        ystep: Option<f64>,
        #[serde(default = "d_true")]
        grid: bool,
        #[serde(default = "d_true")]
        axes: bool,
        #[serde(default = "d_true")]
        ticks: bool,
        #[serde(default, deserialize_with = "de_opt_str")]
        xlabel: Option<String>,
        #[serde(default, deserialize_with = "de_opt_str")]
        ylabel: Option<String>,
        #[serde(default, deserialize_with = "de_opt_str")]
        title: Option<String>,
        /// Logarithmic axes (the limits must then be positive).
        #[serde(default)]
        xlog: bool,
        #[serde(default)]
        ylog: bool,
    },
    /// y = f(x) curve, evaluated by the app.
    Plot {
        #[serde(default)]
        graph: Option<String>,
        #[serde(alias = "fn", alias = "y", alias = "f", alias = "function")]
        expr: String,
        #[serde(default)]
        domain: Option<[f64; 2]>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        #[serde(default)]
        dashed: bool,
        #[serde(default, deserialize_with = "de_opt_str")]
        label: Option<String>,
        #[serde(default)]
        samples: Option<usize>,
    },
    /// Parametric curve x(t), y(t).
    Param {
        #[serde(default)]
        graph: Option<String>,
        x: String,
        y: String,
        #[serde(default)]
        t: Option<[f64; 2]>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        #[serde(default)]
        dashed: bool,
        #[serde(default, deserialize_with = "de_opt_str")]
        label: Option<String>,
        #[serde(default)]
        samples: Option<usize>,
    },
    /// Shaded region between two curves (`expr2` defaults to 0, the x-axis) from `from` to `to`.
    Area {
        #[serde(default)]
        graph: Option<String>,
        #[serde(alias = "fn", alias = "y", alias = "f")]
        expr: String,
        #[serde(default, alias = "below", alias = "fn2", alias = "g")]
        expr2: Option<String>,
        #[serde(default)]
        from: Option<f64>,
        #[serde(default)]
        to: Option<f64>,
        #[serde(default)]
        color: Option<String>,
    },
    /// A dot (with optional label) at graph (or board) coordinates.
    Point {
        #[serde(default)]
        graph: Option<String>,
        x: f64,
        y: f64,
        #[serde(default, deserialize_with = "de_opt_str")]
        label: Option<String>,
        /// Label with the coordinates, e.g. "(2, 4)".
        #[serde(default)]
        coords: bool,
        #[serde(default)]
        color: Option<String>,
        /// Hollow dot (excluded endpoint).
        #[serde(default)]
        open: bool,
        #[serde(default = "d_pt")]
        size: f32,
        /// Where the label goes: n, ne, e, se, s, sw, w, nw.
        #[serde(default)]
        pos: Option<String>,
    },
    /// A straight segment (optionally with an arrow head / dashes / label) in graph or board coordinates.
    Segment {
        #[serde(default)]
        graph: Option<String>,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        #[serde(default)]
        dashed: bool,
        #[serde(default)]
        arrow: bool,
        #[serde(default, deserialize_with = "de_opt_str")]
        label: Option<String>,
    },
    /// Text at graph (or board) coordinates.
    Label {
        #[serde(default)]
        graph: Option<String>,
        x: f64,
        y: f64,
        #[serde(deserialize_with = "de_str")]
        text: String,
        #[serde(default = "d_label_size")]
        size: f32,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        align: Option<String>,
        #[serde(default)]
        bold: bool,
    },
    Polygon {
        #[serde(default)]
        graph: Option<String>,
        points: Vec<[f64; 2]>,
        /// Vertex names ("A", "B", ...), placed outside the corners.
        #[serde(default, deserialize_with = "de_strs")]
        labels: Vec<String>,
        /// Side labels; entry i belongs to the side from point i to point i+1.
        #[serde(default, deserialize_with = "de_strs")]
        side_labels: Vec<String>,
        /// Angle labels (e.g. "60°"); entry i belongs to vertex i. An arc is drawn at the corner.
        #[serde(default, deserialize_with = "de_strs")]
        angle_labels: Vec<String>,
        /// Vertices that get a right-angle square.
        #[serde(default)]
        right_angles: Vec<usize>,
        /// Groups of sides that are equal, e.g. [[0,2],[1,3]]: group k gets k+1 tick marks.
        #[serde(default)]
        equal_sides: Vec<Vec<usize>>,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        #[serde(default = "d_label_size")]
        size: f32,
        #[serde(default)]
        dashed: bool,
    },
    RegularPolygon {
        cx: f32,
        cy: f32,
        r: f32,
        n: usize,
        /// Direction of the first vertex in degrees (default 90 = straight up).
        #[serde(default = "d_rot")]
        rotation: f32,
        #[serde(default, deserialize_with = "de_strs")]
        labels: Vec<String>,
        #[serde(default, deserialize_with = "de_strs")]
        side_labels: Vec<String>,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        #[serde(default = "d_label_size")]
        size: f32,
    },
    /// Triangle from its three side lengths: `sides` = [a, b, c] where a = BC, b = CA, c = AB.
    /// The app solves the shape and scales it into the box (x, y, w, h).
    Triangle {
        sides: Vec<f64>,
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(default)]
        w: Option<f32>,
        #[serde(default)]
        h: Option<f32>,
        /// Vertex names, default A, B, C. Use [] ... or [""] to hide.
        #[serde(default, deserialize_with = "de_strs")]
        labels: Vec<String>,
        /// Side labels in the order a, b, c; default is the lengths.
        #[serde(default, deserialize_with = "de_strs")]
        side_labels: Vec<String>,
        #[serde(default = "d_true")]
        show_sides: bool,
        #[serde(default, deserialize_with = "de_strs")]
        angle_labels: Vec<String>,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        #[serde(default = "d_label_size")]
        size: f32,
    },
    Circle {
        #[serde(default)]
        graph: Option<String>,
        cx: f64,
        cy: f64,
        r: f64,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        /// Name shown next to the centre dot (e.g. "O").
        #[serde(default, deserialize_with = "de_opt_str")]
        label: Option<String>,
        #[serde(default)]
        show_center: bool,
        /// Draws a radius at `radius_angle` with this label (e.g. "r = 5").
        #[serde(default, deserialize_with = "de_opt_str")]
        radius_label: Option<String>,
        #[serde(default = "d_angle")]
        radius_angle: f32,
        #[serde(default = "d_label_size")]
        size: f32,
    },
    /// Angle mark at a vertex: an arc from `start` to `end` degrees (counter-clockwise) plus a label.
    Angle {
        x: f32,
        y: f32,
        start: f32,
        end: f32,
        #[serde(default = "d_arc_r")]
        r: f32,
        #[serde(default, deserialize_with = "de_opt_str")]
        label: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        #[serde(default = "d_label_size")]
        size: f32,
    },
    NumberLine {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(default = "d_nl_w")]
        w: f32,
        #[serde(default = "d_xmin")]
        min: f64,
        #[serde(default = "d_nl_max")]
        max: f64,
        #[serde(default)]
        step: Option<f64>,
        #[serde(default)]
        marks: Vec<NlMark>,
        #[serde(default)]
        ranges: Vec<NlRange>,
        #[serde(default = "d_label_size")]
        size: f32,
    },
    Svg {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(default)]
        w: Option<f32>,
        svg: String,
    },
    Component { kind: String, x1: f32, y1: f32, #[serde(default)] x2: Option<f32>, #[serde(default)] y2: Option<f32>, #[serde(default)] label: String },
    Device { kind: String, x: f32, y: f32, #[serde(default)] label: String },
    Model3d {
        x: f32,
        y: f32,
        scale: f32,
        points: Vec<[f32; 3]>,
        #[serde(default)]
        edges: Vec<[usize; 2]>,
        #[serde(default)]
        hidden: Vec<[usize; 2]>,
        #[serde(default)]
        dots: Vec<usize>,
        #[serde(default, deserialize_with = "de_strs")]
        labels: Vec<String>,
    },
    /// A ready-made shape or sign from `symbols.rs`, centred at (x, y).
    Shape { kind: String, x: f32, y: f32, #[serde(default)] w: f32, #[serde(default)] h: f32, #[serde(default)] label: String, #[serde(default)] color: Option<String> },
    Solid { kind: String, x: f32, y: f32, r: f32, #[serde(default)] h: f32, #[serde(default)] label: String },
    Venn {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(deserialize_with = "de_strs")]
        labels: Vec<String>,
        #[serde(default, deserialize_with = "de_strs")]
        items: Vec<String>,
        #[serde(default)]
        both: String,
    },
    Timeline {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(deserialize_with = "de_strs")]
        events: Vec<String>,
        #[serde(default, deserialize_with = "de_strs")]
        times: Vec<String>,
    },
    Table {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(deserialize_with = "de_rows")]
        rows: Vec<Vec<String>>,
        #[serde(default)]
        col_w: Option<f32>,
        #[serde(default)]
        row_h: Option<f32>,
        #[serde(default)]
        highlight_rows: Vec<usize>,
        /// First row is a header (bold, underlined).
        #[serde(default = "d_true")]
        header: bool,
        #[serde(default = "d_label_size")]
        size: f32,
        #[serde(default)]
        color: Option<String>,
    },
    Bar {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(default)]
        w: Option<f32>,
        #[serde(default)]
        h: Option<f32>,
        #[serde(default, deserialize_with = "de_strs")]
        labels: Vec<String>,
        values: Vec<f64>,
        #[serde(default)]
        colors: Vec<String>,
        #[serde(default, deserialize_with = "de_opt_str")]
        title: Option<String>,
        #[serde(default)]
        ymax: Option<f64>,
        #[serde(default = "d_true")]
        show_values: bool,
        #[serde(default = "d_label_size")]
        size: f32,
    },
    Pie {
        #[serde(default)]
        cx: Option<f32>,
        #[serde(default)]
        cy: Option<f32>,
        #[serde(default)]
        r: Option<f32>,
        #[serde(default, deserialize_with = "de_strs")]
        labels: Vec<String>,
        values: Vec<f64>,
        #[serde(default)]
        colors: Vec<String>,
        #[serde(default, deserialize_with = "de_opt_str")]
        title: Option<String>,
        /// Append the percentage to each label.
        #[serde(default = "d_true")]
        percent: bool,
        #[serde(default = "d_label_size")]
        size: f32,
    },
    /// A labelled box for diagrams / flow charts. Its `id` can be used by `connect`.
    Node {
        x: f32,
        y: f32,
        #[serde(default)]
        w: Option<f32>,
        #[serde(default)]
        h: Option<f32>,
        #[serde(deserialize_with = "de_str")]
        text: String,
        /// "rect" (default), "ellipse" or "diamond".
        #[serde(default)]
        shape: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default = "d_label_size")]
        size: f32,
    },
    /// An arrow between two nodes (by id), attached to their borders.
    Connect {
        from: String,
        to: String,
        #[serde(default, deserialize_with = "de_opt_str")]
        label: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_width")]
        width: f32,
        #[serde(default)]
        dashed: bool,
        #[serde(default = "d_true")]
        arrow: bool,
        /// "straight" (default), "elbow", "above" or "below" (feedback loops).
        #[serde(default)]
        route: Option<String>,
    },
    /// Measurement line with end ticks and a label ("5 cm").
    Dimension {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        #[serde(deserialize_with = "de_str")]
        text: String,
        /// Shift the whole dimension line sideways (positive = to the left of the direction of travel).
        #[serde(default)]
        offset: f32,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_label_size")]
        size: f32,
    },
    /// Loaded beam. The app finds the reactions and draws shear force / bending moment diagrams.
    Beam {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(default)]
        w: Option<f32>,
        length: f64,
        #[serde(default = "d_m")]
        unit: String,
        #[serde(default = "d_kn")]
        force_unit: String,
        #[serde(default)]
        supports: Vec<Support>,
        #[serde(default)]
        loads: Vec<Load>,
        /// Any of "reactions", "sfd", "bmd".
        #[serde(default)]
        show: Vec<String>,
    },
    /// Free-body, vector or phasor diagram about one point; (x, y) is its centre.
    Forces {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        vectors: Vec<Vector>,
        /// "point" (default), "block" or "none".
        #[serde(default)]
        body: Option<String>,
        /// Slope under the body, in degrees.
        #[serde(default)]
        incline: Option<f32>,
        #[serde(default)]
        axes: bool,
        #[serde(default)]
        resultant: bool,
        #[serde(default = "d_newton")]
        unit: String,
    },
    /// Mohr's circle for plane stress.
    Mohr {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        sx: f64,
        sy: f64,
        #[serde(default)]
        txy: f64,
        #[serde(default = "d_mpa")]
        unit: String,
    },
    /// Magnitude and phase plots of the transfer function num(s)/den(s), highest power first.
    Bode {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(default)]
        w: Option<f32>,
        num: Vec<f64>,
        den: Vec<f64>,
        #[serde(default)]
        wmin: Option<f64>,
        #[serde(default)]
        wmax: Option<f64>,
        /// Mark gain and phase margins.
        #[serde(default)]
        margins: bool,
    },
    /// Digital timing diagram.
    Timing {
        #[serde(default)]
        x: Option<f32>,
        #[serde(default)]
        y: Option<f32>,
        #[serde(default)]
        w: Option<f32>,
        signals: Vec<Signal>,
    },
    /// Section lining inside a polygon (holes are left blank).
    Hatch {
        #[serde(default)]
        graph: Option<String>,
        points: Vec<[f64; 2]>,
        #[serde(default)]
        holes: Vec<Vec<[f64; 2]>>,
        #[serde(default = "d_hatch_angle")]
        angle: f32,
        #[serde(default = "d_spacing")]
        spacing: f32,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "d_true")]
        outline: bool,
    },
}

impl Op {
    pub fn is_edit(&self) -> bool {
        matches!(self, Op::Erase { .. } | Op::Move { .. } | Op::Scale { .. } | Op::Recolor { .. } | Op::SetText { .. } | Op::Mark { .. })
    }

    pub fn is_high_level(&self) -> bool {
        matches!(
            self,
            Op::Graph { .. }
                | Op::Calc { .. }
                | Op::Math { .. }
                | Op::Mech { .. }
                | Op::Kmap { .. }
                | Op::Smith { .. }
                | Op::Plot { .. }
                | Op::Param { .. }
                | Op::Area { .. }
                | Op::Point { .. }
                | Op::Segment { .. }
                | Op::Label { .. }
                | Op::Polygon { .. }
                | Op::RegularPolygon { .. }
                | Op::Triangle { .. }
                | Op::Circle { .. }
                | Op::Angle { .. }
                | Op::NumberLine { .. }
                | Op::Table { .. }
                | Op::Venn { .. }
                | Op::Component { .. }
                | Op::Device { .. }
                | Op::Model3d { .. }
                | Op::Solid { .. }
                | Op::Shape { .. }
                | Op::Svg { .. }
                | Op::Timeline { .. }
                | Op::Bar { .. }
                | Op::Pie { .. }
                | Op::Node { .. }
                | Op::Connect { .. }
                | Op::Dimension { .. }
                | Op::Beam { .. }
                | Op::Forces { .. }
                | Op::Mohr { .. }
                | Op::Bode { .. }
                | Op::Timing { .. }
                | Op::Hatch { .. }
        )
    }

    /// Short name shown to the AI when it is told what is on the board.
    pub fn kind(&self) -> &'static str {
        match self {
            Op::Text { .. } => "text",
            Op::Frac { .. } => "frac",
            Op::Math { .. } => "math",
            Op::Calc { .. } => "calc",
            Op::Mech { .. } => "mech",
            Op::Kmap { .. } => "kmap",
            Op::Smith { .. } => "smith",
            Op::Line { .. } => "line",
            Op::Arrow { .. } => "arrow",
            Op::Rect { .. } => "rect",
            Op::Ellipse { .. } => "ellipse",
            Op::Path { .. } => "path",
            Op::Highlight { .. } => "highlight",
            Op::Arc { .. } => "arc",
            Op::Group { kind: Some(k), .. } => match k.as_str() {
                "graph" => "graph",
                "plot" => "plot",
                "param" => "param",
                "area" => "area",
                "point" => "point",
                "segment" => "segment",
                "label" => "label",
                "polygon" => "polygon",
                "regular_polygon" => "regular_polygon",
                "triangle" => "triangle",
                "circle" => "circle",
                "angle" => "angle",
                "number_line" => "number_line",
                "table" => "table",
                "bar" => "bar",
                "pie" => "pie",
                "node" => "node",
                "connect" => "connect",
                "dimension" => "dimension",
                "beam" => "beam",
                "forces" => "forces",
                "mohr" => "mohr",
                "bode" => "bode",
                "timing" => "timing",
                "math" => "math",
                "mech" => "mech",
                "kmap" => "kmap",
                "smith" => "smith",
                "hatch" => "hatch",
                _ => "group",
            },
            Op::Group { .. } => "group",
            Op::Erase { .. } => "erase",
            Op::Move { .. } => "move",
            Op::Scale { .. } => "scale",
            Op::Recolor { .. } => "recolor",
            Op::SetText { .. } => "set_text",
            Op::Mark { .. } => "mark",
            Op::Graph { .. } => "graph",
            Op::Plot { .. } => "plot",
            Op::Param { .. } => "param",
            Op::Area { .. } => "area",
            Op::Point { .. } => "point",
            Op::Segment { .. } => "segment",
            Op::Label { .. } => "label",
            Op::Polygon { .. } => "polygon",
            Op::RegularPolygon { .. } => "regular_polygon",
            Op::Triangle { .. } => "triangle",
            Op::Circle { .. } => "circle",
            Op::Angle { .. } => "angle",
            Op::NumberLine { .. } => "number_line",
            Op::Table { .. } => "table",
            Op::Venn { .. } => "venn",
            Op::Component { .. } => "component",
            Op::Device { .. } => "device",
            Op::Model3d { .. } => "model3d",
            Op::Solid { .. } => "solid",
            Op::Shape { .. } => "shape",
            Op::Svg { .. } => "svg",
            Op::Timeline { .. } => "timeline",
            Op::Bar { .. } => "bar",
            Op::Pie { .. } => "pie",
            Op::Node { .. } => "node",
            Op::Connect { .. } => "connect",
            Op::Dimension { .. } => "dimension",
            Op::Beam { .. } => "beam",
            Op::Forces { .. } => "forces",
            Op::Mohr { .. } => "mohr",
            Op::Bode { .. } => "bode",
            Op::Timing { .. } => "timing",
            Op::Hatch { .. } => "hatch",
        }
    }

    /// Seconds the "pen" needs to draw this op at normal speed.
    pub fn duration(&self) -> f32 {
        match self {
            Op::Text { text, .. } => (text.chars().count() as f32 * 0.05).clamp(0.35, 6.0),
            Op::Frac { num, den, .. } => ((num.chars().count() + den.chars().count()) as f32 * 0.05 + 0.3).clamp(0.6, 4.0),
            Op::Line { .. } => 0.35,
            Op::Arrow { .. } => 0.45,
            Op::Rect { .. } => 0.6,
            Op::Ellipse { .. } => 0.7,
            Op::Path { points, .. } => (0.4 + points.len() as f32 * 0.02).clamp(0.4, 3.0),
            Op::Highlight { .. } => 0.4,
            Op::Arc { .. } => 0.45,
            Op::Group { ops, speed, .. } => (ops.iter().map(Op::duration).sum::<f32>() / speed.max(0.05)).max(0.1),
            Op::Erase { .. } | Op::Recolor { .. } | Op::SetText { .. } => 0.3,
            Op::Move { .. } | Op::Scale { .. } => 0.8,
            Op::Mark { .. } => 0.5,
            // High-level ops are replaced before playback; this is only a fallback.
            _ => 0.5,
        }
    }

    /// Approximate bounding box [x0, y0, x1, y1] in board units, if the op has a position.
    pub fn bbox(&self) -> Option<[f32; 4]> {
        match self {
            Op::Text { x, y, text, size, align, .. } => {
                let (x, y) = (x.unwrap_or(MARGIN_X), y.unwrap_or(MARGIN_Y));
                let w = text.chars().count() as f32 * size * 0.55;
                let x0 = match align.as_deref() {
                    Some("center") => x - w / 2.0,
                    Some("right") => x - w,
                    _ => x,
                };
                Some([x0, y, x0 + w, y + size * 1.25])
            }
            Op::Frac { x, y, num, den, size, .. } => {
                let (x, y) = (x.unwrap_or(MARGIN_X), y.unwrap_or(MARGIN_Y));
                let w = num.chars().count().max(den.chars().count()) as f32 * size * 0.55 + size * 0.4;
                Some([x, y, x + w, y + size * 2.4])
            }
            Op::Line { x1, y1, x2, y2, width, .. } | Op::Arrow { x1, y1, x2, y2, width, .. } => {
                let h = width / 2.0;
                Some([x1.min(*x2) - h, y1.min(*y2) - h, x1.max(*x2) + h, y1.max(*y2) + h])
            }
            Op::Rect { x, y, w, h, .. } | Op::Highlight { x, y, w, h, .. } => Some([*x, *y, x + w, y + h]),
            Op::Ellipse { cx, cy, rx, ry, .. } => Some([cx - rx, cy - ry, cx + rx, cy + ry]),
            Op::Arc { cx, cy, r, .. } => Some([cx - r, cy - r, cx + r, cy + r]),
            Op::Path { points, .. } => {
                if points.is_empty() {
                    return None;
                }
                let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
                for p in points {
                    b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
                }
                Some(b)
            }
            Op::Group { ops, .. } => union_bbox(ops.iter().filter_map(Op::bbox)),
            _ => None,
        }
    }
}

pub fn union_bbox(it: impl Iterator<Item = [f32; 4]>) -> Option<[f32; 4]> {
    it.reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

impl Step {
    pub fn duration(&self) -> f32 {
        self.ops.iter().map(Op::duration).sum()
    }
}

impl Lesson {
    pub fn step_count(&self) -> usize {
        self.steps.len()
    }
    pub fn narration(&self, i: usize) -> &str {
        // the compiled narration has `{=name}` replaced by the calculated value
        self.built.get(i).or_else(|| self.steps.get(i)).map(|s| s.narration.as_str()).unwrap_or("")
    }
    /// Playback length of step `i` (from the compiled ops).
    pub fn duration(&self, i: usize) -> f32 {
        self.built.get(i).map(Step::duration).unwrap_or(0.0)
    }

    /// Lay out and compile. Call after the raw steps change. Returns problems worth telling the AI.
    pub fn rebuild(&mut self) -> Vec<String> {
        layout(self);
        crate::compile::build(self)
    }

    /// Append more steps (an AI "edit" turn continuing on the same board) and rebuild.
    pub fn append(&mut self, more: Vec<Step>) -> Vec<String> {
        self.steps.extend(more);
        self.rebuild()
    }
}

/// Parse a color name or `#rrggbb` into RGB. Unknown strings give `None` (caller uses ink black).
pub fn parse_color(s: &str) -> Option<[u8; 3]> {
    parse_color_alpha(s).map(|(c, _)| c)
}

/// Like [`parse_color`] but also reads an opacity: `"blue@40"` (percent) or `"#1e5ac880"`.
pub fn parse_color_alpha(s: &str) -> Option<([u8; 3], Option<u8>)> {
    let s = s.trim().to_ascii_lowercase();
    let (name, alpha) = match s.split_once('@') {
        Some((n, a)) => {
            let pct: f32 = a.trim().trim_end_matches('%').parse().ok()?;
            (n.trim().to_string(), Some((pct.clamp(0.0, 100.0) * 2.55).round() as u8))
        }
        None => (s.clone(), None),
    };
    if let Some(hex) = name.strip_prefix('#') {
        let hex: String = if hex.len() == 3 { hex.chars().flat_map(|c| [c, c]).collect() } else { hex.to_string() };
        if hex.len() == 6 || hex.len() == 8 {
            let v = u32::from_str_radix(&hex[..6], 16).ok()?;
            let a = if hex.len() == 8 { Some(u8::from_str_radix(&hex[6..], 16).ok()?) } else { alpha };
            return Some(([(v >> 16) as u8, (v >> 8) as u8, v as u8], a));
        }
        return None;
    }
    let c = match name.as_str() {
        "black" => [25, 25, 30],
        "blue" => [30, 90, 200],
        "red" => [205, 45, 45],
        "green" => [30, 140, 70],
        "orange" => [230, 125, 20],
        "purple" => [125, 60, 180],
        "gray" | "grey" => [110, 110, 120],
        "lightgray" | "lightgrey" => [200, 200, 205],
        "yellow" => [240, 200, 20],
        "gold" => [225, 170, 20],
        "teal" | "cyan" => [20, 150, 160],
        "pink" | "magenta" => [215, 60, 140],
        "brown" => [120, 80, 45],
        "lightblue" => [150, 195, 245],
        "lightgreen" => [150, 220, 160],
        "white" => [255, 255, 255],
        _ => return None,
    };
    Some((c, alpha))
}

/// Result of parsing: the lesson plus what had to be skipped or looked wrong.
pub struct Parsed {
    pub lesson: Lesson,
    pub skipped_ops: usize,
    /// Human-readable problems (bad ops, unknown ids, expressions that do not parse, ...).
    pub warnings: Vec<String>,
}

/// Remove `<think>...</think>` reasoning blocks that some models put in front of their answer.
pub fn strip_think(raw: &str) -> String {
    let mut s = raw.to_string();
    while let (Some(a), Some(b)) = (s.find("<think>"), s.find("</think>")) {
        if b > a {
            s.replace_range(a..b + "</think>".len(), "");
        } else {
            break;
        }
    }
    if let Some(b) = s.find("</think>") {
        s = s[b + "</think>".len()..].to_string();
    }
    s
}

/// Cut the JSON object out of a model reply (handles ```json fences and chatter around it).
pub fn extract_json(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    (end > start).then(|| &raw[start..=end])
}

/// Parse the raw steps array into steps. Returns (steps, skipped ops, warnings).
pub fn parse_steps(steps_v: &[Value]) -> (Vec<Step>, usize, Vec<String>) {
    let mut skipped = 0;
    let mut warnings = Vec::new();
    let mut steps = Vec::new();
    for (si, sv) in steps_v.iter().enumerate() {
        let narration = sv.get("narration").and_then(Value::as_str).unwrap_or("").to_string();
        let clear = sv.get("clear").and_then(Value::as_bool).unwrap_or(false);
        let place = sv.get("place").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let page = sv.get("page").and_then(Value::as_u64).map(|p| p as usize);
        let mut ops = Vec::new();
        if let Some(arr) = sv.get("ops").and_then(Value::as_array) {
            for (oi, ov) in arr.iter().enumerate() {
                match serde_json::from_value::<Op>(ov.clone()) {
                    Ok(op) => {
                        // An `id` on any op makes it addressable by later edit ops.
                        let id = ov.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                        ops.push(match (id, op) {
                            (Some(id), op @ Op::Group { .. }) => match op {
                                Op::Group { id: None, kind, ops, speed } => Op::Group { id: Some(id.to_string()), kind, ops, speed },
                                other => other,
                            },
                            (Some(id), op) => Op::Group { id: Some(id.to_string()), kind: None, ops: vec![op], speed: 1.0 },
                            (None, op) => op,
                        });
                    }
                    Err(e) => {
                        skipped += 1;
                        let ty = ov.get("type").and_then(Value::as_str).unwrap_or("?");
                        let msg = e.to_string();
                        let why = if msg.starts_with("unknown variant") {
                            "that op type does not exist".to_string()
                        } else {
                            msg.chars().take(110).collect::<String>()
                        };
                        warnings.push(format!("step {}, op {} (\"{}\") was skipped: {}", si + 1, oi + 1, ty, why));
                    }
                }
            }
        }
        if narration.is_empty() && ops.is_empty() {
            continue;
        }
        steps.push(Step { narration, clear, place, ops, page });
    }
    (steps, skipped, warnings)
}

pub fn parse_lesson(raw: &str) -> Result<Parsed> {
    let clean = strip_think(raw);
    let json = extract_json(&clean).ok_or_else(|| anyhow!("the reply contained no JSON object"))?;
    let v: Value = serde_json::from_str(json).map_err(|e| anyhow!("invalid JSON from model: {e}"))?;
    let title = v.get("title").and_then(Value::as_str).unwrap_or("Lesson").to_string();
    let steps_v = v.get("steps").and_then(Value::as_array).ok_or_else(|| anyhow!("the JSON has no \"steps\" array"))?;
    let (steps, skipped, mut warnings) = parse_steps(steps_v);
    if steps.is_empty() {
        return Err(anyhow!("the lesson had no usable steps"));
    }
    let mut lesson = Lesson { title, steps, built: vec![] };
    warnings.extend(lesson.rebuild());
    Ok(Parsed { lesson, skipped_ops: skipped, warnings })
}

/// The op a flow-layout pass should look at: the single child of an id-wrapper, else the op itself.
fn flow_target(op: &mut Op) -> &mut Op {
    // Test the shape first so the borrow of `ops` ends before the fallback
    // returns the original mutable reference.
    let has_single_child = matches!(op, Op::Group { ops, .. } if ops.len() == 1);
    if has_single_child {
        if let Op::Group { ops, .. } = op {
            return flow_target(&mut ops[0]);
        }
    }
    op
}

/// Fill in missing coordinates by flowing text, tables, number lines and graphs down the board,
/// and insert a board-clear when the next step would run off the bottom. Idempotent.
pub fn layout(lesson: &mut Lesson) {
    let mut cursor_y = MARGIN_Y;
    for step in &mut lesson.steps {
        if step.clear {
            cursor_y = MARGIN_Y;
        }
        for op in &mut step.ops {
            match flow_target(op) {
                Op::Text { x, y, size, .. } => {
                    let size = size.clamp(10.0, 80.0);
                    x.get_or_insert(MARGIN_X);
                    let yy = *y.get_or_insert(cursor_y);
                    cursor_y = cursor_y.max(yy + size * 1.5);
                }
                Op::Frac { x, y, size, .. } => {
                    let size = size.clamp(10.0, 80.0);
                    x.get_or_insert(MARGIN_X);
                    let yy = *y.get_or_insert(cursor_y);
                    cursor_y = cursor_y.max(yy + size * 2.8);
                }
                Op::Calc { x, y, code, show, size, .. } => {
                    if *show {
                        let size = size.clamp(10.0, 80.0);
                        x.get_or_insert(MARGIN_X);
                        let yy = *y.get_or_insert(cursor_y);
                        let lines = code.split(['\n', ';']).filter(|s| s.contains('=')).count();
                        cursor_y = cursor_y.max(yy + lines as f32 * size * 1.5);
                    }
                }
                Op::Math { x, y, expr, size, .. } => {
                    let size = size.clamp(10.0, 80.0);
                    x.get_or_insert(MARGIN_X);
                    let h = crate::mathtext::layout(expr, size).map_or(size * 1.5, |b| b.asc + b.desc);
                    let yy = *y.get_or_insert(cursor_y);
                    cursor_y = cursor_y.max(yy + h + size * 0.3);
                }
                Op::Kmap { x, y, vars, .. } => {
                    x.get_or_insert(MARGIN_X);
                    let yy = *y.get_or_insert(cursor_y);
                    let rows = 1 << (vars.len().clamp(2, 4) / 2);
                    cursor_y = cursor_y.max(yy + 24.0 * (5.0 + 2.4 * rows as f32));
                }
                Op::Smith { x, y, .. } => {
                    x.get_or_insert(MARGIN_X);
                    let yy = *y.get_or_insert(cursor_y);
                    cursor_y = cursor_y.max(yy + 450.0);
                }
                Op::Mech { x, y, spec } => {
                    x.get_or_insert(MARGIN_X);
                    let yy = *y.get_or_insert(cursor_y);
                    let h = crate::mech::draw(spec).map_or(0.0, |b| b.desc);
                    cursor_y = cursor_y.max(yy + h + 16.0);
                }
                Op::Table { x, y, rows, row_h, size, .. } => {
                    x.get_or_insert(MARGIN_X);
                    let yy = *y.get_or_insert(cursor_y + 4.0);
                    cursor_y = cursor_y.max(yy + rows.len() as f32 * row_h.unwrap_or(*size * 1.7) + 12.0);
                }
                Op::NumberLine { x, y, w, .. } => {
                    x.get_or_insert((BOARD_W - *w) / 2.0);
                    let yy = *y.get_or_insert(cursor_y + 40.0);
                    cursor_y = cursor_y.max(yy + 70.0);
                }
                Op::Graph { x, y, w, h, title, .. } => {
                    let gw = *w.get_or_insert(GRAPH_W);
                    let gh = *h.get_or_insert(GRAPH_H);
                    x.get_or_insert((BOARD_W - gw) / 2.0);
                    let top = if title.is_some() { 40.0 } else { 18.0 };
                    let yy = *y.get_or_insert(cursor_y + top);
                    cursor_y = cursor_y.max(yy + gh + 46.0);
                }
                // Anything with an explicit position still pushes the cursor down so later flowing
                // text does not land on top of it.
                other => {
                    if let Some(b) = other.bbox() {
                        if !other.is_edit() && b[3] > cursor_y && b[1] < cursor_y + 30.0 {
                            cursor_y = cursor_y.max(b[3] + 8.0);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_json_and_skips_bad_ops() {
        let raw = r#"Sure! ```json
        {"title":"Linear","steps":[
          {"narration":"Start.","ops":[
             {"type":"text","text":"2x+3=11"},
             {"type":"banana","foo":1},
             {"type":"line","x1":0,"y1":0,"x2":10,"y2":10}
          ]},
          {"narration":"Subtract 3.","ops":[{"type":"text","text":"2x=8","color":"red"}]}
        ]}
        ``` hope it helps"#;
        let p = parse_lesson(raw).unwrap();
        assert_eq!(p.lesson.steps.len(), 2);
        assert_eq!(p.skipped_ops, 1);
        assert_eq!(p.lesson.steps[0].ops.len(), 2);
        assert!(p.warnings.iter().any(|w| w.contains("banana")), "{:?}", p.warnings);
        assert_eq!(p.lesson.built.len(), 2);
    }

    #[test]
    fn think_blocks_and_numbers_as_strings() {
        let raw = "<think>I will use {braces} here</think>{\"title\":\"t\",\"steps\":[{\"narration\":\"a\",\"ops\":[{\"type\":\"text\",\"text\":42},{\"type\":\"table\",\"rows\":[[1,2],[\"a\",3.5]]}]}]}";
        let p = parse_lesson(raw).unwrap();
        match &p.lesson.steps[0].ops[0] {
            Op::Text { text, .. } => assert_eq!(text, "42"),
            o => panic!("{o:?}"),
        }
        match &p.lesson.steps[0].ops[1] {
            Op::Table { rows, .. } => assert_eq!(rows[1], vec!["a", "3.5"]),
            o => panic!("{o:?}"),
        }
        assert_eq!(strip_think("a</think>b"), "b");
    }

    #[test]
    fn ids_wrap_ops_and_old_lessons_still_load() {
        let raw = r#"{"title":"t","steps":[{"narration":"a","ops":[{"type":"rect","id":"box1","x":1,"y":2,"w":3,"h":4}]}]}"#;
        let l = parse_lesson(raw).unwrap().lesson;
        match &l.steps[0].ops[0] {
            Op::Group { id, ops, .. } => {
                assert_eq!(id.as_deref(), Some("box1"));
                assert!(matches!(ops[0], Op::Rect { .. }));
            }
            o => panic!("{o:?}"),
        }
        // a saved lesson (raw steps) round-trips through JSON
        let s = serde_json::to_string(&l).unwrap();
        let again = parse_lesson(&s).unwrap().lesson;
        assert_eq!(again.steps.len(), 1);
    }

    #[test]
    fn auto_layout_flows_text_down() {
        let raw = r#"{"title":"t","steps":[{"narration":"a","ops":[
            {"type":"text","text":"one"},{"type":"text","text":"two"}]}]}"#;
        let l = parse_lesson(raw).unwrap().lesson;
        let ys: Vec<f32> = l.steps[0].ops.iter().filter_map(|o| if let Op::Text { y, .. } = o { *y } else { None }).collect();
        assert_eq!(ys.len(), 2);
        assert!(ys[1] > ys[0] + 28.0);
    }

    #[test]
    fn graph_and_table_flow() {
        let raw = r#"{"title":"t","steps":[
          {"narration":"a","ops":[{"type":"text","text":"Plot it"},{"type":"graph","id":"g1"}]},
          {"narration":"b","ops":[{"type":"table","rows":[["x","y"],[1,2]]}]}]}"#;
        let l = parse_lesson(raw).unwrap().lesson;
        let g = match &l.steps[0].ops[1] {
            Op::Group { ops, .. } => ops[0].clone(),
            o => o.clone(),
        };
        match g {
            Op::Graph { y: Some(y), x: Some(x), w: Some(w), .. } => {
                assert!(y > 60.0);
                assert!((x - (BOARD_W - w) / 2.0).abs() < 1e-3);
            }
            o => panic!("{o:?}"),
        }
        // the table does not fit below the graph, so the board is cleared first
        assert!(l.steps[1].clear);
    }

    #[test]
    fn colors() {
        assert_eq!(parse_color("#fff"), Some([255, 255, 255]));
        assert_eq!(parse_color("#102030"), Some([16, 32, 48]));
        assert!(parse_color("red").is_some());
        assert!(parse_color("nope").is_none());
        assert_eq!(parse_color_alpha("blue@50").unwrap().1, Some(128));
        assert_eq!(parse_color_alpha("#10203040").unwrap().1, Some(0x40));
        assert_eq!(parse_color_alpha("red").unwrap().1, None);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_lesson("no json here").is_err());
        assert!(parse_lesson(r#"{"title":"x"}"#).is_err());
        assert!(parse_lesson(r#"{"steps":[]}"#).is_err());
    }
}