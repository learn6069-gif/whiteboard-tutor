//! The whiteboard widget: an infinite pan/zoom canvas on which the tutor's lesson is drawn
//! (animated, like a pen on a board) and the student can write with a pen, highlighter and
//! eraser, or just use the Cursor tool to move around.
//!
//! Layout: a lesson is authored against a fixed BOARD_W x BOARD_H page. `compute_layout` places
//! it on the infinite canvas instead: a step with `clear` starts a new board *below* the previous
//! ones (which stay visible), and free-standing text that would land on top of text already on
//! the board is nudged down until it is clear. The camera follows the tutor step to step and
//! along the pen.

use crate::lesson::{parse_color, parse_color_alpha, Lesson, Op, BOARD_H, BOARD_W, MARGIN_X, MARGIN_Y};
use crate::scene::{scene_at, Obj};
use egui::{
    epaint::{PathShape, PathStroke},
    Align2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

const INK: Color32 = Color32::from_rgb(25, 25, 30);
const MIN_SCALE: f32 = 0.02;
const MAX_SCALE: f32 = 20.0;
/// "Everything drawn" time for scene_at / draw_step.
const BIG_T: f32 = 1.0e6;
/// Handwriting used for the tutor's writing: 0 = plain, 1 = Patrick Hand, 2 = Kalam.
static FONT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);
pub const FONTS: [(&str, &str); 3] = [("Plain", ""), ("Patrick Hand", "patrick"), ("Kalam", "kalam")];

fn board_font(px: f32) -> FontId {
    match FONT.load(std::sync::atomic::Ordering::Relaxed) as usize {
        i @ 1..=2 => FontId::new(px, egui::FontFamily::Name(FONTS[i].1.into())),
        _ => FontId::proportional(px),
    }
}

/// Empty space between stacked boards (board units).
const PAGE_GAP: f32 = 70.0;
/// Grid used by "Snap" (board units).
const GRID: f32 = 20.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    /// Pointer / hand: drag to pan, never draws.
    Cursor,
    Pen,
    Highlighter,
    Eraser,
    Line,
    Rectangle,
    Ellipse,
    Arrow,
    /// Points things out without leaving ink.
    Laser,
    /// Measures a distance and angle without drawing.
    Ruler,
    /// Dims everything except the area under the pointer.
    Spotlight,
    /// Hides everything below the pointer, to try an answer before seeing it.
    Curtain,
    /// Click, type, Enter: a text note as the student's own ink.
    Text,
}

/// Outline of a shape dragged from `a` to `b`, as ordinary ink (so undo and eraser work on it).
fn shape_points(tool: Tool, a: Pos2, b: Pos2) -> Vec<Pos2> {
    match tool {
        Tool::Rectangle => vec![a, Pos2::new(b.x, a.y), b, Pos2::new(a.x, b.y), a],
        Tool::Ellipse => {
            let (c, r) = (a + (b - a) / 2.0, (b - a) / 2.0);
            (0..=72).map(|i| {
                let t = i as f32 / 72.0 * std::f32::consts::TAU;
                c + Vec2::new(r.x * t.cos(), r.y * t.sin())
            }).collect()
        }
        Tool::Arrow => {
            let d = (b - a).normalized();
            let n = Vec2::new(-d.y, d.x);
            let head = (a.distance(b) * 0.3).min(18.0);
            vec![a, b, b - d * head + n * head * 0.5, b, b - d * head - n * head * 0.5]
        }
        _ => vec![a, b],
    }
}

#[derive(Clone)]
struct Stroke_ {
    pts: Vec<Pos2>, // board coordinates
    color: Color32,
    width: f32,
    dashed: bool,
    /// Translucent fill (closed Box / Oval only).
    fill: bool,
    /// A text note or shape label. `pts[0]` is the left-centre of the text, `width` the font size.
    text: Option<String>,
    /// Non-zero: strokes of one inserted shape / text label. They are erased, undone and moved together.
    group: u64,
}

impl Stroke_ {
    fn new(pts: Vec<Pos2>, color: Color32, width: f32) -> Stroke_ {
        Stroke_ { pts, color, width, dashed: false, fill: false, text: None, group: 0 }
    }
    /// Text centred horizontally on `center`. The two points span the text so the eraser can hit it.
    fn text(center: Pos2, s: &str, size: f32, color: Color32, group: u64) -> Stroke_ {
        let len = s.chars().count() as f32 * size * 0.55;
        let left = Pos2::new(center.x - len / 2.0, center.y);
        Stroke_ { text: Some(s.to_string()), group, ..Stroke_::new(vec![left, Pos2::new(left.x + len, left.y)], color, size) }
    }
}

/// Serializable copy of a stroke, for "Save notes".
#[derive(Serialize, Deserialize)]
struct NoteSave {
    pts: Vec<[f32; 2]>,
    color: [u8; 4],
    width: f32,
    #[serde(default)]
    dashed: bool,
    #[serde(default)]
    fill: bool,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    group: u64,
}

pub struct Board {
    strokes: Vec<Stroke_>,
    redo: Vec<Stroke_>,
    current: Option<Stroke_>,
    shape_from: Pos2,
    next_group: u64,
    text_at: Option<Pos2>,
    text_buf: String,
    text_focus: bool,
    /// Snap Line / Box / Oval / Arrow corners to a grid.
    pub snap: bool,
    /// New lines, boxes, ovals and arrows are dashed.
    pub dashed: bool,
    /// New boxes and ovals get a translucent fill.
    pub fill: bool,
    /// 0 = squares, 1 = ruled lines, 2 = dots.
    paper: u8,
    /// Set by "Show all"; applied on the next frame.
    want_all: bool,
    /// End of the running study timer.
    timer_end: Option<std::time::Instant>,
    pub tool: Tool,
    pub color: Color32,
    pub width: f32,
    pub show_tutor: bool,
    pub show_grid: bool,
    /// Camera follows the tutor (step changes and pen). Turned off by manual pan/zoom.
    pub follow: bool,
    // View: screen = rect.min + offset + board * scale.  The canvas has no edges.
    scale: f32,
    offset: Vec2,
    base_scale: f32,
    inited: bool,
    last_rect: Rect,
    cam_target: Option<(f32, Vec2)>,
    layout: Option<(u64, Layout)>,
    ident: u64,
    last_step: Option<usize>,
    /// Weak-area marks (colour-coded) the student drew on the board.
    pub marks: Vec<crate::history::Area>,
    /// Some = marking mode: drag to mark an area with this colour.
    pub mark_color: Option<crate::history::Mark>,
    /// Document page currently open; used for marks drawn outside any board.
    pub cur_page: usize,
    mark_from: Option<Pos2>,
    mark_to: Option<Pos2>,
}

/// Board <-> screen transform (uniform scale, unbounded).
#[derive(Clone, Copy)]
struct Xf {
    origin: Pos2,
    s: f32,
}

impl Xf {
    fn new(rect: Rect, scale: f32, offset: Vec2) -> Xf {
        Xf { origin: rect.min + offset, s: scale.max(1e-4) }
    }
    fn p(&self, x: f32, y: f32) -> Pos2 {
        self.origin + Vec2::new(x, y) * self.s
    }
    fn to_board(&self, p: Pos2) -> Pos2 {
        Pos2::new((p.x - self.origin.x) / self.s, (p.y - self.origin.y) / self.s)
    }
    /// Same view, shifted by a board-space offset (used to place a step's content).
    fn shifted(&self, off: Vec2) -> Xf {
        Xf { origin: self.origin + off * self.s, s: self.s }
    }
}

impl Default for Board {
    fn default() -> Self {
        Self {
            strokes: vec![],
            redo: vec![],
            current: None,
            shape_from: Pos2::ZERO,
            next_group: 0,
            text_at: None,
            text_buf: String::new(),
            text_focus: false,
            snap: false,
            dashed: false,
            fill: false,
            paper: 0,
            want_all: false,
            timer_end: None,
            tool: Tool::Cursor,
            color: Color32::from_rgb(30, 90, 200),
            width: 3.0,
            show_tutor: true,
            show_grid: true,
            follow: true,
            scale: 1.0,
            offset: Vec2::ZERO,
            base_scale: 1.0,
            inited: false,
            last_rect: Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0)),
            cam_target: None,
            layout: None,
            ident: 0,
            last_step: None,
            marks: vec![],
            mark_color: None,
            cur_page: 0,
            mark_from: None,
            mark_to: None,
        }
    }
}

pub const PALETTE: [(&str, Color32); 6] = [
    ("Black", Color32::from_rgb(25, 25, 30)),
    ("Blue", Color32::from_rgb(30, 90, 200)),
    ("Red", Color32::from_rgb(205, 45, 45)),
    ("Green", Color32::from_rgb(30, 140, 70)),
    ("Orange", Color32::from_rgb(230, 125, 20)),
    ("Purple", Color32::from_rgb(125, 60, 180)),
];

impl Board {
    /// Area covered by the student's own ink, as [left, top, right, bottom].
    pub fn ink_bounds(&self) -> Option<[f32; 4]> {
        let mut r = Rect::NOTHING;
        for p in self.strokes.iter().flat_map(|s| &s.pts) {
            r.extend_with(*p);
        }
        (!self.strokes.is_empty()).then_some([r.min.x, r.min.y, r.max.x, r.max.y])
    }
    pub fn clear_notes(&mut self) {
        self.strokes.clear();
        self.redo.clear();
        self.current = None;
    }
    pub fn has_notes(&self) -> bool {
        !self.strokes.is_empty()
    }
    pub fn undo(&mut self) {
        let Some(s) = self.strokes.pop() else { return };
        let g = s.group;
        self.redo.push(s);
        while g != 0 && self.strokes.last().is_some_and(|l| l.group == g) {
            let s = self.strokes.pop().unwrap();
            self.redo.push(s);
        }
    }
    pub fn redo(&mut self) {
        let Some(s) = self.redo.pop() else { return };
        let g = s.group;
        self.strokes.push(s);
        while g != 0 && self.redo.last().is_some_and(|l| l.group == g) {
            let s = self.redo.pop().unwrap();
            self.strokes.push(s);
        }
    }
    pub fn can_undo(&self) -> bool {
        !self.strokes.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Zoom keeping the board point under `anchor` (screen space) fixed. Counts as manual navigation.
    fn zoom_at(&mut self, anchor: Pos2, factor: f32) {
        let r = self.last_rect;
        let new_s = (self.scale * factor).clamp(MIN_SCALE, MAX_SCALE);
        let b = (anchor - r.min - self.offset) / self.scale;
        self.offset = anchor - r.min - b * new_s;
        self.scale = new_s;
        self.cam_target = None;
        self.follow = false;
    }

    /// Back to the default view and re-attach the camera to the tutor.
    fn refit(&mut self) {
        self.inited = false;
        self.follow = true;
        self.cam_target = None;
        self.last_step = None;
    }

    /// Tool palette. Mutates the board's tool state.
    pub fn toolbar(&mut self, ui: &mut Ui) {
        self.shortcuts(ui.ctx());
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.tool, Tool::Cursor, "↖ Cursor")
                .on_hover_text("Move around: drag to pan, scroll to pan, Ctrl+scroll to zoom. Double-click to reset the view.");
            ui.selectable_value(&mut self.tool, Tool::Pen, "✏ Pen");
            ui.selectable_value(&mut self.tool, Tool::Highlighter, "🖍 Highlight");
            ui.selectable_value(&mut self.tool, Tool::Eraser, "⌫ Eraser");
            ui.selectable_value(&mut self.tool, Tool::Line, "Line");
            ui.selectable_value(&mut self.tool, Tool::Rectangle, "Box");
            ui.selectable_value(&mut self.tool, Tool::Ellipse, "Oval");
            ui.selectable_value(&mut self.tool, Tool::Arrow, "Arrow");
            ui.selectable_value(&mut self.tool, Tool::Text, "T Text").on_hover_text("Click on the board, type, press Enter (T)");
            ui.selectable_value(&mut self.tool, Tool::Laser, "Laser");
            ui.selectable_value(&mut self.tool, Tool::Ruler, "Ruler");
            ui.selectable_value(&mut self.tool, Tool::Spotlight, "Spotlight");
            ui.selectable_value(&mut self.tool, Tool::Curtain, "Curtain");
            if ui.button("Show all").on_hover_text("Zoom out to fit everything on the board").clicked() {
                self.want_all = true;
            }
            ui.separator();
            for (name, c) in PALETTE {
                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                ui.painter().circle_filled(rect.center(), 8.0, c);
                ui.painter().circle_stroke(rect.center(), 8.0, Stroke::new(1.0, Color32::from_gray(150)));
                if self.color == c {
                    ui.painter().circle_stroke(rect.center(), 10.5, Stroke::new(2.0, ui.visuals().text_color()));
                }
                if resp.on_hover_text(name).clicked() {
                    self.color = c;
                    if matches!(self.tool, Tool::Eraser | Tool::Cursor) {
                        self.tool = Tool::Pen;
                    }
                }
            }
            ui.separator();
            ui.add(egui::Slider::new(&mut self.width, 1.0..=12.0).show_value(false)).on_hover_text("Stroke width (also text size)");
            ui.checkbox(&mut self.dashed, "Dashed").on_hover_text("Lines, boxes, ovals and arrows are drawn dashed");
            ui.checkbox(&mut self.fill, "Fill").on_hover_text("Boxes and ovals get a light fill");
            ui.checkbox(&mut self.snap, "Snap")
                .on_hover_text("Snap corners to a grid. Hold Shift for straight lines (15° steps) and perfect squares/circles.");
            ui.separator();
            if ui.add_enabled(self.can_undo(), egui::Button::new("↶")).on_hover_text("Undo").clicked() {
                self.undo();
            }
            if ui.add_enabled(self.can_redo(), egui::Button::new("↷")).on_hover_text("Redo").clicked() {
                self.redo();
            }
            let has = self.has_notes();
            ui.menu_button("Shape ▾", |ui| {
                ui.add_enabled_ui(has, |ui| {
                    ui.label("Acts on the last thing you drew or inserted");
                    if ui.button("Rotate 15°").clicked() {
                        self.rotate_last(15.0);
                        ui.close();
                    }
                    if ui.button("Rotate 90°").clicked() {
                        self.rotate_last(90.0);
                        ui.close();
                    }
                    if ui.button("Flip left-right").clicked() {
                        self.transform_last(|v| Vec2::new(-v.x, v.y), 1.0);
                        ui.close();
                    }
                    if ui.button("Flip up-down").clicked() {
                        self.transform_last(|v| Vec2::new(v.x, -v.y), 1.0);
                        ui.close();
                    }
                    if ui.button("Bigger").clicked() {
                        self.transform_last(|v| v * 1.25, 1.25);
                        ui.close();
                    }
                    if ui.button("Smaller").clicked() {
                        self.transform_last(|v| v * 0.8, 0.8);
                        ui.close();
                    }
                    if ui.button("Duplicate").clicked() {
                        self.duplicate_last();
                        ui.close();
                    }
                });
            });
            if ui.add_enabled(self.has_notes(), egui::Button::new("🗑 Clear my notes")).clicked() {
                self.clear_notes();
            }
            ui.separator();
            let mut font = FONT.load(std::sync::atomic::Ordering::Relaxed) as usize;
            egui::ComboBox::from_id_salt("board_font").selected_text(FONTS[font.min(2)].0).show_ui(ui, |ui| {
                for (i, (name, _)) in FONTS.iter().enumerate() {
                    ui.selectable_value(&mut font, i, *name);
                }
            });
            FONT.store(font as u8, std::sync::atomic::Ordering::Relaxed);
            ui.checkbox(&mut self.show_tutor, "Tutor layer");
            ui.checkbox(&mut self.show_grid, "Grid");
            let names = ["Squares", "Ruled", "Dots"];
            egui::ComboBox::from_id_salt("paper").selected_text(names[self.paper as usize]).show_ui(ui, |ui| {
                for (i, name) in names.iter().enumerate() {
                    ui.selectable_value(&mut self.paper, i as u8, *name);
                }
            });
            let left = self.timer_end.map(|e| e.saturating_duration_since(std::time::Instant::now()).as_secs());
            let label = match left {
                None => "⏱ 25 min".to_string(),
                Some(0) => "⏰ Break time!".to_string(),
                Some(s) => format!("⏱ {:02}:{:02}", s / 60, s % 60),
            };
            if ui.button(label).on_hover_text("Study timer: click to start or reset").clicked() {
                self.timer_end = match self.timer_end {
                    None => Some(std::time::Instant::now() + std::time::Duration::from_secs(25 * 60)),
                    Some(_) => None,
                };
            }
            if left.is_some_and(|s| s > 0) {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            }
            ui.checkbox(&mut self.follow, "Follow tutor")
                .on_hover_text("Camera scrolls along with the tutor. Panning or zooming yourself turns this off.");
            ui.separator();
            let c = self.last_rect.center();
            if ui.small_button("−").on_hover_text("Zoom out").clicked() {
                self.zoom_at(c, 1.0 / 1.15);
            }
            ui.label(format!("{:.0}%", self.scale / self.base_scale.max(1e-6) * 100.0));
            if ui.small_button("+").on_hover_text("Zoom in").clicked() {
                self.zoom_at(c, 1.15);
            }
            if ui.small_button("Fit").on_hover_text("Reset zoom and position, follow the tutor again").clicked() {
                self.refit();
            }
        });
    }

    /// Single-key tool switching, undo/redo and full screen. Ignored while typing.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::Key;
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let (command, shift) = ctx.input(|i| (i.modifiers.command, i.modifiers.shift));
        let pressed = |k| ctx.input(|i| i.key_pressed(k));
        if command {
            if pressed(Key::Y) || (shift && pressed(Key::Z)) {
                self.redo();
            } else if pressed(Key::Z) {
                self.undo();
            }
            return;
        }
        for (key, tool) in [(Key::V, Tool::Cursor), (Key::P, Tool::Pen), (Key::H, Tool::Highlighter), (Key::E, Tool::Eraser),
            (Key::L, Tool::Line), (Key::B, Tool::Rectangle), (Key::O, Tool::Ellipse), (Key::A, Tool::Arrow), (Key::T, Tool::Text), (Key::X, Tool::Laser), (Key::R, Tool::Ruler), (Key::S, Tool::Spotlight), (Key::C, Tool::Curtain)] {
            if pressed(key) {
                self.tool = tool;
            }
        }
        if pressed(Key::F11) {
            let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
        }
    }

    /// Draw the board. `step`/`t` select how much of the lesson is visible: steps before `step`
    /// are complete, step `step` is drawn up to `t` seconds.
    pub fn show(&mut self, ui: &mut Ui, lesson: Option<&Lesson>, step: usize, t: f32, pen_visible: bool) {
        let avail = ui.available_size();
        let (resp, painter) = ui.allocate_painter(avail, Sense::click_and_drag());
        let rect = resp.rect;
        self.last_rect = rect;
        let dt = ui.input(|i| i.stable_dt).min(0.1);

        // First frame (or "Fit"): show the classic page centred.
        if !self.inited && rect.width() > 50.0 && rect.height() > 50.0 {
            let s = (rect.width() / BOARD_W).min(rect.height() / BOARD_H).max(0.01);
            self.scale = s;
            self.base_scale = s;
            self.offset = (rect.size() - Vec2::new(BOARD_W, BOARD_H) * s) / 2.0;
            self.inited = true;
        }
        if std::mem::take(&mut self.want_all) {
            let mut all = Rect::NOTHING;
            if let Some((_, lay)) = &self.layout {
                lay.blocks.iter().flatten().for_each(|b| all = all.union(*b));
            }
            self.strokes.iter().flat_map(|s| &s.pts).for_each(|p| all.extend_with(*p));
            if all.is_positive() {
                let size = all.size() + Vec2::splat(80.0);
                self.scale = (rect.width() / size.x).min(rect.height() / size.y).clamp(MIN_SCALE, MAX_SCALE);
                self.offset = rect.size() / 2.0 - all.center().to_vec2() * self.scale;
                self.cam_target = None;
                self.follow = false;
            }
        }

        // Lesson layout (cached until the lesson changes).
        match lesson {
            Some(l) => {
                let ident = {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    l.title.hash(&mut h);
                    h.finish()
                };
                if ident != self.ident {
                    self.ident = ident;
                    self.last_step = None;
                    self.follow = true;
                }
                let key = layout_key(l);
                if self.layout.as_ref().is_none_or(|(k, _)| *k != key) {
                    self.layout = Some((key, compute_layout(l)));
                }
            }
            None => self.layout = None,
        }

        // Navigation: wheel pans, Ctrl+wheel zooms at the cursor, Shift+wheel pans sideways,
        // middle/right drag always pans, and so does a primary drag with the Cursor tool.
        let pointer = resp.hover_pos();
        let scroll = ui.input(|i| i.smooth_scroll_delta);
        let ctrl = ui.input(|i| i.modifiers.ctrl || i.modifiers.command);
        let shift = ui.input(|i| i.modifiers.shift);
        let scrolled = scroll != Vec2::ZERO && pointer.is_some();
        let mut moved = false;
        if scrolled {
            let anchor = pointer.unwrap();
            if ctrl {
                self.zoom_at(anchor, (scroll.y * 0.0015).exp());
            } else if shift {
                self.offset.x += scroll.y;
            } else {
                self.offset += scroll;
            }
            moved = true;
        }
        let panning = (self.tool == Tool::Cursor && self.mark_color.is_none() && resp.dragged_by(egui::PointerButton::Primary))
            || resp.dragged_by(egui::PointerButton::Middle)
            || resp.dragged_by(egui::PointerButton::Secondary);
        if panning {
            self.offset += ui.input(|i| i.pointer.delta());
            moved = true;
        }
        if moved {
            self.cam_target = None;
            self.follow = false;
        }
        if self.tool == Tool::Cursor && resp.double_clicked() {
            self.refit();
        }
        if resp.hovered() {
            match self.tool {
                Tool::Cursor => ui.ctx().set_cursor_icon(if panning { CursorIcon::Grabbing } else { CursorIcon::Grab }),
                Tool::Pen | Tool::Highlighter | Tool::Line | Tool::Rectangle | Tool::Ellipse | Tool::Arrow
                | Tool::Ruler | Tool::Laser | Tool::Spotlight | Tool::Curtain => ui.ctx().set_cursor_icon(CursorIcon::Crosshair),
                Tool::Text => ui.ctx().set_cursor_icon(CursorIcon::Text),
                Tool::Eraser => {}
            }
        }

        // Camera follows the tutor: when the step changes, bring that step's block into view.
        if self.follow && lesson.is_some() && self.last_step != Some(step) {
            self.last_step = Some(step);
            if let Some((_, lay)) = &self.layout {
                if let Some(b) = lay.block_for(step) {
                    let m = 24.0;
                    let x0 = b.min.x.min(0.0);
                    let x1 = b.max.x.max(BOARD_W);
                    let fit_w = (rect.width() - 2.0 * m) / (x1 - x0).max(1.0);
                    let ts = self.scale.min(fit_w).max(MIN_SCALE);
                    let to = Vec2::new((rect.width() - (x1 - x0) * ts) / 2.0 - x0 * ts, m - b.min.y * ts);
                    self.cam_target = Some((ts, to));
                }
            }
        }
        if let Some((ts, to)) = self.cam_target {
            let k = 1.0 - (-dt * 9.0).exp();
            self.scale += (ts - self.scale) * k;
            self.offset += (to - self.offset) * k;
            if (ts - self.scale).abs() < 0.001 * ts.max(0.01) && (to - self.offset).length() < 0.5 {
                self.scale = ts;
                self.offset = to;
                self.cam_target = None;
            } else {
                ui.ctx().request_repaint();
            }
        }
        let xf = Xf::new(rect, self.scale, self.offset);

        painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(252, 252, 250));
        let clip = painter.with_clip_rect(rect);

        if self.show_grid {
            // Grid spacing coarsens as you zoom out so the canvas stays readable at any scale.
            let mut cell = 50.0;
            while cell * xf.s < 14.0 && cell < 1.0e7 {
                cell *= 5.0;
            }
            let gs = cell * xf.s;
            let faint = Stroke::new(1.0, Color32::from_rgb(232, 234, 239));
            let start_x = ((rect.left() - xf.origin.x) / gs).floor() * gs + xf.origin.x;
            let start_y = ((rect.top() - xf.origin.y) / gs).floor() * gs + xf.origin.y;
            let mut x = start_x;
            while self.paper == 0 && x < rect.right() {
                clip.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], faint);
                x += gs;
            }
            let mut y = start_y;
            while self.paper != 2 && y < rect.bottom() {
                clip.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], faint);
                y += gs;
            }
            if self.paper == 2 {
                let mut y = start_y;
                while y < rect.bottom() {
                    let mut x = start_x;
                    while x < rect.right() {
                        clip.circle_filled(Pos2::new(x, y), 1.4, Color32::from_rgb(190, 195, 208));
                        x += gs;
                    }
                    y += gs;
                }
            }
        }

        let mut pen: Option<Pos2> = None;
        match lesson {
            Some(l) if self.show_tutor && (!l.steps.is_empty() || !l.built.is_empty()) => {
                if let Some((_, lay)) = &self.layout {
                    let idx = step.min(l.built.len().saturating_sub(1));
                    draw_page_marks(&clip, &xf, lay, idx, rect);
                    draw_page_numbers(&clip, &xf, l, lay, idx, &self.marks);
                    pen = draw_lesson(&clip, ui.ctx(), &xf, l, lay, idx, t);
                }
            }
            None if self.strokes.is_empty() && self.current.is_none() => {
                clip.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Open a PDF or image, select a problem, and press “Teach me”.\nUse the Pen to write anywhere — the board has no edges. Cursor tool: drag to move around.",
                    FontId::proportional(18.0 * xf.s.max(0.6).min(1.4)),
                    Color32::from_gray(150),
                );
            }
            _ => {}
        }

        draw_marks(&clip, &xf, &self.marks);

        // Student ink on top.
        for s in self.strokes.iter().chain(self.current.iter()) {
            draw_stroke(&clip, &xf, s);
        }

        // Text entry box for the Text tool.
        if let Some(at) = self.text_at {
            let (mut commit, mut cancel) = (false, false);
            egui::Area::new(egui::Id::new("board_text_entry"))
                .order(egui::Order::Foreground)
                .fixed_pos(xf.p(at.x, at.y))
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        let r = ui.add(egui::TextEdit::singleline(&mut self.text_buf).hint_text("Type, then Enter").desired_width(240.0));
                        if self.text_focus {
                            r.request_focus();
                            self.text_focus = false;
                        }
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            commit = true;
                        }
                        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            cancel = true;
                        }
                    });
                });
            if commit {
                self.commit_text();
            } else if cancel {
                self.text_at = None;
                self.text_buf.clear();
            }
        }

        if let Some(mk) = self.mark_color {
            if !panning && !scrolled {
                self.handle_mark(&resp, &xf, rect, lesson, mk);
            }
        } else if self.tool != Tool::Cursor && !panning && !scrolled {
            self.handle_input(&resp, &xf, rect);
        }

        if let (Some(p), true) = (pen, pen_visible) {
            clip.circle_filled(p + Vec2::new(2.0, 3.0), 7.0, Color32::from_black_alpha(35));
            clip.circle_filled(p, 6.0, Color32::from_rgb(230, 70, 60));
            clip.circle_stroke(p, 6.0, Stroke::new(1.5, Color32::WHITE));
            // Keep the pen on screen while the tutor writes.
            if self.follow && self.cam_target.is_none() {
                let m = 48.0;
                let mut d = Vec2::ZERO;
                if p.y > rect.bottom() - m || p.y < rect.top() + m {
                    d.y = rect.top() + rect.height() * 0.35 - p.y;
                }
                if p.x > rect.right() - m || p.x < rect.left() + m {
                    d.x = rect.center().x - p.x;
                }
                if d != Vec2::ZERO {
                    self.cam_target = Some((self.scale, self.offset + d));
                    ui.ctx().request_repaint();
                }
            }
        }
        if self.tool == Tool::Laser {
            if let Some(p) = resp.hover_pos().or(resp.interact_pointer_pos()).filter(|p| rect.contains(*p)) {
                painter.circle_filled(p, 12.0, Color32::from_rgba_unmultiplied(255, 30, 30, 60));
                painter.circle_filled(p, 5.0, Color32::from_rgb(255, 30, 30));
            }
        }
        if self.tool == Tool::Spotlight {
            if let Some(p) = resp.hover_pos().or(resp.interact_pointer_pos()) {
                let hole = Rect::from_center_size(p, Vec2::new(360.0, 160.0));
                let dim = Color32::from_black_alpha(170);
                for r in [
                    Rect::from_min_max(rect.min, Pos2::new(rect.right(), hole.top())),
                    Rect::from_min_max(Pos2::new(rect.left(), hole.bottom()), rect.max),
                    Rect::from_min_max(Pos2::new(rect.left(), hole.top()), Pos2::new(hole.left(), hole.bottom())),
                    Rect::from_min_max(Pos2::new(hole.right(), hole.top()), Pos2::new(rect.right(), hole.bottom())),
                ] {
                    if r.is_positive() {
                        clip.rect_filled(r, CornerRadius::ZERO, dim);
                    }
                }
            }
        }
        if self.tool == Tool::Ruler && resp.is_pointer_button_down_on() {
            if let (Some(a), Some(b)) = (ui.input(|i| i.pointer.press_origin()), resp.interact_pointer_pos()) {
                let c = Color32::from_rgb(20, 130, 140);
                let d = (b - a) / xf.s;
                clip.line_segment([a, b], Stroke::new(2.0, c));
                clip.circle_filled(a, 4.0, c);
                clip.circle_filled(b, 4.0, c);
                let text = format!("{:.0} units, {:.1}°", d.length(), (-d.y).atan2(d.x).to_degrees());
                clip.text(b + Vec2::new(12.0, -12.0), Align2::LEFT_BOTTOM, text, FontId::proportional(16.0), c);
            }
        }
        if self.tool == Tool::Curtain {
            if let Some(p) = resp.hover_pos().or(resp.interact_pointer_pos()) {
                clip.rect_filled(Rect::from_min_max(Pos2::new(rect.left(), p.y + 8.0), rect.max), CornerRadius::ZERO, Color32::from_rgb(70, 80, 100));
            }
        }
        if self.tool == Tool::Eraser {
            if let Some(p) = resp.hover_pos().filter(|p| rect.contains(*p)) {
                painter.circle_stroke(p, ERASER_R * xf.s, Stroke::new(1.5, Color32::from_gray(120)));
            }
        }
    }

    /// Marking mode: drag a rectangle to colour-mark it; click a mark to recolour it, or to remove
    /// it when it already has the active colour.
    fn handle_mark(&mut self, resp: &egui::Response, xf: &Xf, rect: Rect, lesson: Option<&Lesson>, mk: crate::history::Mark) {
        use egui::PointerButton::Primary;
        let ptr = resp.interact_pointer_pos().filter(|p| rect.contains(*p));
        if resp.drag_started_by(Primary) {
            self.mark_from = ptr.map(|p| xf.to_board(p));
            self.mark_to = self.mark_from;
        }
        if resp.dragged_by(Primary) {
            if let Some(p) = resp.interact_pointer_pos() {
                self.mark_to = Some(xf.to_board(p));
            }
        }
        if let (Some(a), Some(b)) = (self.mark_from, self.mark_to) {
            let [r, g, bl] = mk.rgb();
            let painter = resp.ctx.layer_painter(resp.layer_id).with_clip_rect(rect);
            let rc = Rect::from_two_pos(xf.p(a.x, a.y), xf.p(b.x, b.y));
            painter.rect_filled(rc, CornerRadius::same(4), Color32::from_rgba_unmultiplied(r, g, bl, 45));
            painter.rect_stroke(rc, CornerRadius::same(4), Stroke::new(2.0, Color32::from_rgb(r, g, bl)), egui::StrokeKind::Inside);
        }
        if resp.drag_stopped_by(Primary) {
            if let (Some(a), Some(b)) = (self.mark_from.take(), self.mark_to.take()) {
                let r = Rect::from_two_pos(a, b);
                if r.width() > 12.0 && r.height() > 12.0 {
                    let page = match (lesson, &self.layout) {
                        (Some(l), Some((_, lay))) => page_at(l, lay, r.center()),
                        _ => None,
                    }
                    .unwrap_or(self.cur_page);
                    self.marks.push(crate::history::Area { page, mark: mk, rect: Some([r.min.x, r.min.y, r.max.x, r.max.y]), note: String::new() });
                }
            }
        } else if resp.clicked_by(Primary) {
            if let Some(p) = ptr.map(|p| xf.to_board(p)) {
                let hit = self.marks.iter().rposition(|m| m.rect.is_some_and(|[x0, y0, x1, y1]| Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1)).contains(p)));
                if let Some(i) = hit {
                    if self.marks[i].mark == mk {
                        self.marks.remove(i);
                    } else {
                        self.marks[i].mark = mk;
                    }
                }
            }
        }
    }

    fn handle_input(&mut self, resp: &egui::Response, xf: &Xf, board_rect: Rect) {
        let pos = resp.interact_pointer_pos();
        if self.tool == Tool::Text {
            if resp.clicked_by(egui::PointerButton::Primary) {
                if let Some(p) = pos.filter(|p| board_rect.contains(*p)) {
                    self.commit_text();
                    self.text_at = Some(xf.to_board(p));
                    self.text_focus = true;
                }
            }
            return;
        }
        let shift = resp.ctx.input(|i| i.modifiers.shift);
        if resp.drag_started_by(egui::PointerButton::Primary) {
            if let Some(p) = pos.filter(|p| board_rect.contains(*p)) {
                let b = xf.to_board(p);
                match self.tool {
                    Tool::Eraser => self.erase_at(b),
                    Tool::Cursor | Tool::Laser | Tool::Ruler | Tool::Spotlight | Tool::Curtain => {}
                    _ => {
                        let (color, width) = self.ink();
                        let is_shape = matches!(self.tool, Tool::Line | Tool::Rectangle | Tool::Ellipse | Tool::Arrow);
                        let b = if is_shape { self.snap_pt(b) } else { b };
                        self.shape_from = b;
                        self.current = Some(Stroke_ {
                            dashed: self.dashed && is_shape,
                            fill: self.fill && matches!(self.tool, Tool::Rectangle | Tool::Ellipse),
                            ..Stroke_::new(vec![b], color, width)
                        });
                    }
                }
            }
        } else if resp.dragged_by(egui::PointerButton::Primary) {
            if let Some(p) = pos {
                let b = xf.to_board(p);
                match self.tool {
                    Tool::Eraser => self.erase_at(b),
                    Tool::Cursor | Tool::Laser | Tool::Ruler | Tool::Spotlight | Tool::Curtain => {}
                    Tool::Line | Tool::Rectangle | Tool::Ellipse | Tool::Arrow => {
                        let end = self.constrain(self.shape_from, b, shift);
                        let (tool, from) = (self.tool, self.shape_from);
                        if let Some(c) = &mut self.current {
                            c.pts = shape_points(tool, from, end);
                        }
                    }
                    _ => {
                        if let Some(c) = &mut self.current {
                            if c.pts.last().is_none_or(|l| l.distance(b) > 1.2) {
                                c.pts.push(b);
                            }
                        }
                    }
                }
            }
        }
        if resp.drag_stopped() {
            if let Some(c) = self.current.take() {
                if c.pts.len() == 1 {
                    // A dot.
                    let p = c.pts[0];
                    let mut c = c;
                    c.pts.push(p + Vec2::new(0.01, 0.0));
                    self.strokes.push(c);
                } else {
                    self.strokes.push(c);
                }
                self.redo.clear();
            }
        }
    }

    fn ink(&self) -> (Color32, f32) {
        match self.tool {
            Tool::Highlighter => {
                let c = self.color;
                (Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 80), self.width * 4.0 + 8.0)
            }
            _ => (self.color, self.width),
        }
    }

    /// Erases the student's own ink only. The tutor's drawing lives in the lesson layer and is
    /// never touched. Touching any part of an inserted shape removes the whole shape.
    fn erase_at(&mut self, p: Pos2) {
        let hit = |s: &Stroke_| s.pts.windows(2).any(|w| dist_to_segment(p, w[0], w[1]) < ERASER_R + s.width * 0.5);
        let groups: HashSet<u64> = self.strokes.iter().filter(|s| s.group != 0 && hit(s)).map(|s| s.group).collect();
        let before = self.strokes.len();
        self.strokes.retain(|s| !hit(s) && !(s.group != 0 && groups.contains(&s.group)));
        if self.strokes.len() != before {
            self.redo.clear();
        }
    }

    fn new_group(&mut self) -> u64 {
        self.next_group += 1;
        self.next_group
    }

    fn snap_pt(&self, p: Pos2) -> Pos2 {
        if !self.snap {
            return p;
        }
        Pos2::new((p.x / GRID).round() * GRID, (p.y / GRID).round() * GRID)
    }

    /// End point of a dragged shape: snapped to the grid and, with Shift, straightened.
    fn constrain(&self, a: Pos2, b: Pos2, shift: bool) -> Pos2 {
        let b = self.snap_pt(b);
        if !shift {
            return b;
        }
        let d = b - a;
        match self.tool {
            Tool::Rectangle | Tool::Ellipse => {
                let m = d.x.abs().max(d.y.abs());
                a + Vec2::new(m * d.x.signum(), m * d.y.signum())
            }
            Tool::Line | Tool::Arrow => {
                let step = std::f32::consts::PI / 12.0;
                let ang = (d.y.atan2(d.x) / step).round() * step;
                a + Vec2::new(ang.cos(), ang.sin()) * d.length()
            }
            _ => b,
        }
    }

    fn commit_text(&mut self) {
        let s = std::mem::take(&mut self.text_buf);
        if let Some(at) = self.text_at.take() {
            let t = s.trim();
            if !t.is_empty() {
                let size = 14.0 + self.width * 3.0;
                let half = t.chars().count() as f32 * size * 0.55 / 2.0;
                self.strokes.push(Stroke_::text(Pos2::new(at.x + half, at.y), t, size, self.color, 0));
                self.redo.clear();
            }
        }
    }

    /// Insert a ready-made shape in the middle of the current view, as the student's own ink:
    /// the Eraser removes it (all of it at once), Undo removes it, and Shape ▾ can turn it.
    pub fn insert_symbol(&mut self, kind: &str) -> bool {
        let r = self.last_rect;
        let c = (r.center() - r.min - self.offset) / self.scale.max(1e-4);
        let w = (260.0 / self.scale.max(1e-4)).clamp(40.0, 2000.0);
        let h = w * 0.8;
        let Some(d) = crate::symbols::draw(kind, c.x, c.y, w, h) else { return false };
        let g = self.new_group();
        let (color, width) = (self.color, self.width.max(2.0));
        for (pts, dashed) in d.lines {
            let pts: Vec<Pos2> = pts.into_iter().map(|p| Pos2::new(p[0], p[1])).collect();
            self.strokes.push(Stroke_ { dashed, group: g, ..Stroke_::new(pts, color, width) });
        }
        let fs = (w * 0.1).clamp(12.0, 40.0);
        for (p, t) in d.texts {
            self.strokes.push(Stroke_::text(Pos2::new(p[0], p[1]), t, fs * 1.4, color, g));
        }
        let label = kind.replace('_', " ");
        self.strokes.push(Stroke_::text(Pos2::new(c.x, c.y + h / 2.0 + fs * 1.3), &label, fs, color, g));
        self.redo.clear();
        true
    }

    /// The last thing drawn: all strokes of the last inserted shape, or the last stroke.
    fn last_span(&self) -> Option<std::ops::Range<usize>> {
        let n = self.strokes.len();
        if n == 0 {
            return None;
        }
        let g = self.strokes[n - 1].group;
        let mut i = n - 1;
        if g != 0 {
            while i > 0 && self.strokes[i - 1].group == g {
                i -= 1;
            }
        }
        Some(i..n)
    }

    /// Apply `f` to every point of the last drawn thing, relative to its centre. `size` scales text.
    fn transform_last(&mut self, f: impl Fn(Vec2) -> Vec2, size: f32) {
        let Some(span) = self.last_span() else { return };
        let mut r = Rect::NOTHING;
        for s in &self.strokes[span.clone()] {
            for p in &s.pts {
                r.extend_with(*p);
            }
        }
        let c = r.center();
        for s in &mut self.strokes[span] {
            if let Some(t) = &s.text {
                let m = Pos2::new((s.pts[0].x + s.pts[1].x) / 2.0, (s.pts[0].y + s.pts[1].y) / 2.0);
                let nm = c + f(m - c);
                s.width *= size;
                let half = t.chars().count() as f32 * s.width * 0.55 / 2.0;
                s.pts = vec![Pos2::new(nm.x - half, nm.y), Pos2::new(nm.x + half, nm.y)];
            } else {
                s.pts.iter_mut().for_each(|p| *p = c + f(*p - c));
            }
        }
        self.redo.clear();
    }

    fn rotate_last(&mut self, degrees: f32) {
        let (sn, cs) = degrees.to_radians().sin_cos();
        self.transform_last(|v| Vec2::new(v.x * cs - v.y * sn, v.x * sn + v.y * cs), 1.0);
    }

    fn duplicate_last(&mut self) {
        let Some(span) = self.last_span() else { return };
        let g = if self.strokes[span.start].group != 0 { self.new_group() } else { 0 };
        let copies: Vec<Stroke_> = self.strokes[span]
            .iter()
            .cloned()
            .map(|mut s| {
                s.pts.iter_mut().for_each(|p| *p += Vec2::splat(30.0));
                if s.group != 0 {
                    s.group = g;
                }
                s
            })
            .collect();
        self.strokes.extend(copies);
        self.redo.clear();
    }

    // ---- notes: save / load / export

    pub fn notes_json(&self) -> String {
        let v: Vec<NoteSave> = self.strokes.iter().map(|s| NoteSave {
            pts: s.pts.iter().map(|p| [p.x, p.y]).collect(),
            color: s.color.to_array(),
            width: s.width,
            dashed: s.dashed,
            fill: s.fill,
            text: s.text.clone(),
            group: s.group,
        }).collect();
        serde_json::to_string_pretty(&v).unwrap_or_default()
    }

    /// Adds saved notes to the board; returns how many strokes were added.
    pub fn load_notes_json(&mut self, json: &str) -> Result<usize, String> {
        let v: Vec<NoteSave> = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let base = self.next_group;
        let mut top = 0;
        let n = v.len();
        for s in v {
            if s.pts.len() < 2 {
                continue;
            }
            top = top.max(s.group);
            self.strokes.push(Stroke_ {
                pts: s.pts.iter().map(|p| Pos2::new(p[0], p[1])).collect(),
                color: Color32::from_rgba_premultiplied(s.color[0], s.color[1], s.color[2], s.color[3]),
                width: s.width,
                dashed: s.dashed,
                fill: s.fill,
                text: s.text,
                group: if s.group == 0 { 0 } else { base + s.group },
            });
        }
        self.next_group = base + top;
        self.redo.clear();
        Ok(n)
    }

    /// SVG elements for the weak-area marks and the student's notes inside `area` ([x0, y0, x1, y1]).
    pub fn overlay_svg_in(&self, area: [f32; 4]) -> String {
        let a = Rect::from_min_max(Pos2::new(area[0], area[1]), Pos2::new(area[2], area[3]));
        let mut out = String::new();
        for m in &self.marks {
            if let Some([x0, y0, x1, y1]) = m.rect {
                if Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1)).intersects(a) {
                    let [r, g, b] = m.mark.rgb();
                    out.push_str(&format!(
                        "<rect x=\"{x0}\" y=\"{y0}\" width=\"{}\" height=\"{}\" fill=\"#{r:02x}{g:02x}{b:02x}\" fill-opacity=\"0.18\" stroke=\"#{r:02x}{g:02x}{b:02x}\" stroke-width=\"3\"/>\n",
                        x1 - x0, y1 - y0
                    ));
                }
            }
        }
        for s in &self.strokes {
            if !s.pts.iter().any(|p| a.contains(*p)) {
                continue;
            }
            let [r, g, bl, al] = s.color.to_srgba_unmultiplied();
            let paint = format!("#{r:02x}{g:02x}{bl:02x}");
            if let Some(t) = &s.text {
                let esc = t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
                out.push_str(&format!(
                    "<text x=\"{}\" y=\"{}\" font-size=\"{}\" dominant-baseline=\"middle\" fill=\"{paint}\">{esc}</text>\n",
                    s.pts[0].x, s.pts[0].y, s.width
                ));
                continue;
            }
            let list: Vec<String> = s.pts.iter().map(|p| format!("{},{}", p.x, p.y)).collect();
            let fill = if s.fill { format!("{paint}\" fill-opacity=\"0.2") } else { "none".into() };
            let dash = if s.dashed { " stroke-dasharray=\"8 6\"" } else { "" };
            out.push_str(&format!(
                "<polyline points=\"{}\" stroke=\"{paint}\" stroke-opacity=\"{:.2}\" stroke-width=\"{}\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"{fill}\"{dash}/>\n",
                list.join(" "), al as f32 / 255.0, s.width
            ));
        }
        out
    }

    /// The student's notes alone as an SVG picture.
    pub fn notes_svg(&self) -> Option<String> {
        let b = self.ink_bounds()?;
        let (x0, y0) = (b[0] - 30.0, b[1] - 30.0);
        let (w, h) = (b[2] - b[0] + 60.0, b[3] - b[1] + 60.0);
        let mut out = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{x0} {y0} {w} {h}\" width=\"{w}\" height=\"{h}\" font-family=\"sans-serif\">\n<rect x=\"{x0}\" y=\"{y0}\" width=\"{w}\" height=\"{h}\" fill=\"#fff\"/>\n"
        );
        for s in &self.strokes {
            let [r, g, bl, a] = s.color.to_srgba_unmultiplied();
            let paint = format!("#{r:02x}{g:02x}{bl:02x}");
            if let Some(t) = &s.text {
                let esc = t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
                out.push_str(&format!(
                    "<text x=\"{}\" y=\"{}\" font-size=\"{}\" dominant-baseline=\"middle\" fill=\"{paint}\">{esc}</text>\n",
                    s.pts[0].x, s.pts[0].y, s.width
                ));
                continue;
            }
            let list: Vec<String> = s.pts.iter().map(|p| format!("{},{}", p.x, p.y)).collect();
            let fill = if s.fill { format!("{paint}\" fill-opacity=\"0.2") } else { "none".into() };
            let dash = if s.dashed { " stroke-dasharray=\"8 6\"" } else { "" };
            out.push_str(&format!(
                "<polyline points=\"{}\" stroke=\"{paint}\" stroke-opacity=\"{:.2}\" stroke-width=\"{}\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"{fill}\"{dash}/>\n",
                list.join(" "), a as f32 / 255.0, s.width
            ));
        }
        out.push_str("</svg>\n");
        Some(out)
    }
}

const ERASER_R: f32 = 16.0;

fn dist_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let l2 = ab.length_sq();
    if l2 < 1e-6 {
        return p.distance(a);
    }
    let t = (((p - a).dot(ab)) / l2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

fn draw_stroke(painter: &egui::Painter, xf: &Xf, s: &Stroke_) {
    if let Some(t) = &s.text {
        if let Some(p) = s.pts.first() {
            painter.text(xf.p(p.x, p.y), Align2::LEFT_CENTER, t, board_font((s.width * xf.s).max(1.0)), s.color);
        }
        return;
    }
    let pts: Vec<Pos2> = s.pts.iter().map(|p| xf.p(p.x, p.y)).collect();
    let w = (s.width * xf.s).max(1.0);
    if s.fill && pts.len() > 2 {
        let c = s.color;
        painter.add(Shape::convex_polygon(pts.clone(), Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 50), Stroke::NONE));
    }
    if s.dashed && pts.len() >= 2 {
        painter.extend(Shape::dashed_line(&pts, Stroke::new(w, s.color), (w * 3.0).max(6.0), (w * 2.0).max(4.0)));
    } else {
        draw_ink(painter, &pts, s.color, s.width * xf.s);
    }
}

fn draw_ink(painter: &egui::Painter, pts: &[Pos2], color: Color32, width: f32) {
    if pts.len() < 2 {
        return;
    }
    painter.add(Shape::Path(PathShape {
        points: pts.to_vec(),
        closed: false,
        fill: Color32::TRANSPARENT,
        stroke: PathStroke::new(width.max(1.0), color),
    }));
    // Round caps so strokes look like pen ink.
    if color.a() == 255 {
        painter.circle_filled(pts[0], width.max(1.0) * 0.5, color);
        painter.circle_filled(*pts.last().unwrap(), width.max(1.0) * 0.5, color);
    }
}

// ---------------------------------------------------------------------------------------------
// Lesson rendering
// ---------------------------------------------------------------------------------------------

fn col(c: &Option<String>) -> Color32 {
    c.as_deref()
        .and_then(parse_color)
        .map(|[r, g, b]| Color32::from_rgb(r, g, b))
        .unwrap_or(INK)
}

// ---------------------------------------------------------------------------------------------
// Infinite-canvas layout: where does each object of the lesson live?
// ---------------------------------------------------------------------------------------------

/// Placement of lesson content on the canvas (board units). Objects are addressed by the id the
/// scene layer gives them, so erases and re-draws in later steps cannot confuse the bookkeeping.
struct Layout {
    /// For every step: the shift applied to each object visible after that step.
    shifts: Vec<HashMap<String, Vec2>>,
    /// Placed bounds of what each step introduced (None if it added nothing visible).
    blocks: Vec<Option<Rect>>,
    /// A step with `clear` starts a new board, placed below the earlier ones (which stay visible).
    page_of: Vec<usize>,
    page_last: Vec<usize>,
    /// Top-left corner of each board, for its label.
    page_sep: Vec<Pos2>,
}

impl Layout {
    /// The placed block of `step`, or of the closest earlier step that drew something.
    fn block_for(&self, step: usize) -> Option<Rect> {
        let top = step.min(self.blocks.len().saturating_sub(1));
        (0..=top).rev().find_map(|i| self.blocks.get(i).copied().flatten())
    }

    fn shift_of(&self, step: usize, id: &str) -> Vec2 {
        self.shifts
            .get(step)
            .and_then(|m| m.get(id))
            // erased later in this same step: it still existed before the step began
            .or_else(|| step.checked_sub(1).and_then(|s| self.shifts.get(s)).and_then(|m| m.get(id)))
            .copied()
            .unwrap_or(Vec2::ZERO)
    }
}

fn layout_key(l: &Lesson) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    l.title.hash(&mut h);
    l.built.len().hash(&mut h);
    for s in &l.built {
        s.ops.len().hash(&mut h);
        s.clear.hash(&mut h);
        s.place.hash(&mut h);
        s.narration.len().hash(&mut h);
    }
    h.finish()
}

fn bbox_rect(b: [f32; 4]) -> Rect {
    Rect::from_min_max(Pos2::new(b[0], b[1]), Pos2::new(b[2], b[3]))
}

#[cfg(test)]
/// Rectangles of the text/fraction primitives inside `op` (what must not be written over).
fn collect_text(op: &Op, out: &mut Vec<Rect>) {
    match op {
        Op::Text { .. } | Op::Frac { .. } => {
            if let Some(b) = op.bbox() {
                out.push(bbox_rect(b));
            }
        }
        Op::Group { ops, .. } => ops.iter().for_each(|c| collect_text(c, out)),
        _ => {}
    }
}

#[cfg(test)]
fn text_rects_of(o: &Obj, shift: Vec2) -> Vec<Rect> {
    let mut v = vec![];
    o.ops.iter().for_each(|op| collect_text(op, &mut v));
    v.iter().map(|r| r.translate(shift)).collect()
}

fn is_textual(op: &Op) -> bool {
    match op {
        Op::Text { .. } | Op::Frac { .. } => true,
        Op::Group { ops, .. } => !ops.is_empty() && ops.iter().all(is_textual),
        _ => false,
    }
}

/// Pieces that only make sense on something else (a plot on its graph, a connector between nodes).
fn is_dependent(o: &Obj) -> bool {
    matches!(o.kind.as_str(), "plot" | "param" | "area" | "point" | "segment" | "label" | "connect" | "angle" | "dimension" | "highlight" | "line" | "arrow" | "component" | "hatch")
}

/// Free-standing writing that may be moved without breaking a diagram.
fn nudgeable(o: &Obj) -> bool {
    matches!(o.kind.as_str(), "text" | "frac" | "math" | "label" | "table") || (!o.ops.is_empty() && o.ops.iter().all(is_textual))
}

/// Canvas rectangles already taken, one per area, as [left, top, right, bottom].
pub fn filled_areas(l: &Lesson) -> Vec<[f32; 4]> {
    let lay = compute_layout(l);
    let mut areas = vec![Rect::NOTHING; lay.page_last.len()];
    for (block, &page) in lay.blocks.iter().zip(&lay.page_of) {
        if let (Some(b), Some(a)) = (block, areas.get_mut(page)) {
            *a = a.union(*b);
        }
    }
    areas.iter().filter(|a| a.is_positive()).map(|a| [a.min.x, a.min.y, a.max.x, a.max.y]).collect()
}

fn compute_layout(l: &Lesson) -> Layout {
    let n = l.built.len();
    let mut lay = Layout { shifts: Vec::with_capacity(n), blocks: vec![None; n], page_of: vec![0; n], page_last: vec![], page_sep: vec![Pos2::ZERO] };
    let mut cur: HashMap<String, Vec2> = HashMap::new();
    let mut page = 0usize;
    let mut page_off = Vec2::ZERO;
    let mut all = Rect::NOTHING; // bounds of everything placed so far, over all boards

    for i in 0..n {
        let objs = scene_at(l, i, BIG_T);
        if i > 0 && l.built[i].clear {
            page += 1;
            cur.clear();
            // Size of the new board before it is moved anywhere.
            let mut own = Rect::NOTHING;
            for j in (i..n).take_while(|&j| j == i || !l.built[j].clear) {
                for b in scene_at(l, j, BIG_T).iter().filter_map(Obj::bbox) {
                    own = own.union(bbox_rect(b));
                }
            }
            if !own.is_positive() {
                own = Rect::from_min_size(Pos2::new(MARGIN_X, MARGIN_Y), Vec2::new(BOARD_W, BOARD_H));
            }
            let used = if all.is_positive() { all } else { Rect::from_min_size(Pos2::ZERO, Vec2::ZERO) };
            // "x,y" is a top-left corner chosen by the AI; it is used only if that spot is free.
            let chosen = l.built[i].place.split_once(',').and_then(|(x, y)| {
                let at = Pos2::new(x.trim().parse().ok()?, y.trim().parse().ok()?);
                let target = Rect::from_min_size(at, own.size());
                let free = lay.blocks.iter().flatten().all(|b| !b.intersects(target));
                (at.x.is_finite() && at.y.is_finite() && free).then_some(at - own.min)
            });
            page_off = chosen.unwrap_or_else(|| match l.built[i].place.as_str() {
                "right" | "note" => Vec2::new(used.max.x + PAGE_GAP - own.min.x, used.min.y - own.min.y),
                "left" => Vec2::new(used.min.x - PAGE_GAP - own.max.x, used.min.y - own.min.y),
                "above" => Vec2::new(used.min.x - own.min.x, used.min.y - PAGE_GAP - own.max.y),
                _ => Vec2::new(used.min.x.min(0.0), used.max.y + PAGE_GAP - MARGIN_Y),
            });
            lay.page_sep.push(own.min + page_off - Vec2::new(0.0, PAGE_GAP * 0.4));
        }
        // Objects erased by this step are gone; everything else keeps its place.
        let live: HashSet<&str> = objs.iter().map(|o| o.id.as_str()).collect();
        cur.retain(|id, _| live.contains(id.as_str()));
        // Everything already on the canvas (figures as well as text) is occupied space.
        // `placed` pairs each object's own bounds with the shift it was given.
        let mut placed: Vec<(Rect, Vec2, String)> = objs.iter()
            .filter_map(|o| Some((bbox_rect(o.bbox()?), *cur.get(&o.id)?, o.kind.clone())))
            .collect();
        let mut block: Option<Rect> = None;
        let new: Vec<&Obj> = objs.iter().filter(|o| !cur.contains_key(&o.id)).collect();
        let own: Vec<Option<Rect>> = new.iter().map(|o| o.bbox().map(bbox_rect)).collect();
        let anchor = |o: &Obj| matches!(o.kind.as_str(), "graph" | "table" | "bar" | "pie" | "number_line" | "venn" | "timeline" | "beam" | "forces" | "mohr" | "bode" | "timing" | "kmap" | "smith" | "mech");
        // Parts of one figure (graph and plot, circuit pieces, box and its words) move together.
        let mut group: Vec<usize> = (0..new.len()).collect();
        for a in 0..new.len() {
            for b in 0..a {
                let (Some(ra), Some(rb)) = (own[a], own[b]) else { continue };
                let (wa, wb) = (nudgeable(new[a]) && !anchor(new[a]), nudgeable(new[b]) && !anchor(new[b]));
                let joined = if wa && wb {
                    false
                } else if wa {
                    !anchor(new[b]) && rb.contains_rect(ra)
                } else if wb {
                    !anchor(new[a]) && ra.contains_rect(rb)
                } else {
                    !(anchor(new[a]) && anchor(new[b])) && ra.expand(4.0).intersects(rb)
                };
                if joined {
                    let (from, to) = (group[a], group[b]);
                    group.iter_mut().filter(|g| **g == from).for_each(|g| *g = to);
                }
            }
        }
        // A circuit is a figure of its own, and the short labels written beside it travel with it.
        let electric = |o: &Obj| matches!(o.kind.as_str(), "component" | "device");
        for a in 0..new.len() {
            if !nudgeable(new[a]) || anchor(new[a]) {
                continue;
            }
            let Some(ra) = own[a].filter(|r| r.width() < 320.0 && r.height() < 70.0) else { continue };
            let circuit = (0..new.len()).find(|&b| {
                electric(new[b]) && {
                    let parts = (0..new.len()).filter(|&k| group[k] == group[b] && !nudgeable(new[k]));
                    parts.filter_map(|k| own[k]).reduce(|x, y| x.union(y)).is_some_and(|r| r.expand(40.0).intersects(ra))
                }
            });
            if let Some(b) = circuit {
                let (from, to) = (group[a], group[b]);
                group.iter_mut().filter(|g| **g == from).for_each(|g| *g = to);
            }
        }
        for g in 0..new.len() {
            let members: Vec<usize> = (0..new.len()).filter(|&k| group[k] == g).collect();
            if members.is_empty() {
                continue;
            }
            // Does any part belong to something drawn earlier?
            // A group with a self-standing part (a node, a shape, text) is its own figure. Its
            // connectors and arrows may cross earlier text or tables without belonging to them;
            // such a figure must be moved clear instead of being pinned on top of the writing.
            let own_figure = members.iter().any(|&k| !is_dependent(new[k]));
            let circuit = members.iter().any(|&k| electric(new[k]));
            let host = members.iter().find_map(|&k| {
                let o = new[k];
                if let Some(s) = o.attached.as_ref().and_then(|a| cur.get(a)) {
                    return Some(*s);
                }
                let r = own[k]?;
                let dependent = is_dependent(o);
                placed.iter()
                    .find(|(p, _, kind)| {
                        // a circuit only continues an earlier circuit; it never lands on writing or charts
                        if circuit {
                            return matches!(kind.as_str(), "component" | "device" | "line" | "arrow") && p.intersects(r);
                        }
                        // a chart may carry short notes, but not a heading
                        if nudgeable(o) && matches!(kind.as_str(), "bar" | "pie" | "timeline" | "number_line") && r.width() > p.width() * 0.35 {
                            return false;
                        }
                        (dependent && p.intersects(r) && !(own_figure && matches!(kind.as_str(), "text" | "frac" | "math" | "table" | "label")))
                            || (kind == "graph" && !anchor(o) && !nudgeable(o) && p.contains(r.center()))
                            || (!matches!(kind.as_str(), "text" | "frac" | "math" | "table" | "label") && !anchor(o) && p.contains_rect(r))
                            || (matches!(o.kind.as_str(), "rect" | "ellipse") && r.contains_rect(*p))
                    })
                    .map(|h| h.1)
            });
            // Loose writing pinned to a figure still must not land on earlier writing.
            let loose = members.iter().all(|&k| nudgeable(new[k]) && new[k].attached.is_none());
            let host = host.map(|h| {
                if !loose {
                    return h;
                }
                let Some(r) = members.iter().filter_map(|&k| own[k]).reduce(|a, b| a.union(b)) else { return h };
                let start = r.translate(h);
                let mut moved = start;
                while let Some(low) = placed.iter()
                    .filter(|(_, _, kind)| matches!(kind.as_str(), "text" | "frac" | "math" | "table" | "label"))
                    .map(|(p, s, _)| p.translate(*s))
                    .filter(|p| p.intersects(moved.expand(5.0)))
                    .map(|p| p.max.y)
                    .reduce(f32::max)
                {
                    moved = moved.translate(Vec2::new(0.0, low + 10.0 - moved.min.y));
                }
                h + (moved.min - start.min)
            });
            let shift = host.unwrap_or_else(|| {
                let Some(mut r) = members.iter().filter_map(|&k| own[k]).reduce(|a, b| a.union(b)) else { return page_off };
                // Handwriting can run wider than the estimate.
                if members.iter().all(|&k| nudgeable(new[k])) {
                    r.max.x += r.width() * 0.08;
                }
                let start = r.translate(page_off);
                let mut moved = start;
                while let Some(low) = placed.iter()
                    .map(|(p, s, _)| p.translate(*s))
                    // earlier boards are occupied space too
                    .chain(lay.blocks.iter().zip(&lay.page_of).take(i).filter(|x| *x.1 != page).filter_map(|(b, _)| *b))
                    .filter(|p| p.intersects(moved.expand(5.0)))
                    .map(|p| p.max.y)
                    .reduce(f32::max)
                {
                    moved = moved.translate(Vec2::new(0.0, low + 10.0 - moved.min.y));
                }
                page_off + (moved.min - start.min)
            });
            for &k in &members {
                if let Some(r) = own[k] {
                    placed.push((r, shift, new[k].kind.clone()));
                    let r = r.translate(shift);
                    block = Some(block.map_or(r, |a| a.union(r)));
                    all = all.union(r);
                }
                cur.insert(new[k].id.clone(), shift);
            }
        }
        lay.blocks[i] = block;
        lay.page_of[i] = page;
        if lay.page_last.len() <= page {
            lay.page_last.push(i);
        } else {
            lay.page_last[page] = i;
        }
        lay.shifts.push(cur.clone());
    }
    lay
}

/// Faint divider + label above every board after the first, so stacked boards read as pages.
/// One board of a lesson, as needed for the printable handout.
pub struct BoardExport {
    /// Document page the board was taught from.
    pub page: Option<usize>,
    /// Placed bounds [x0, y0, x1, y1] on the canvas.
    pub bounds: [f32; 4],
    /// Finished objects with the canvas shift to apply to their ops.
    pub objects: Vec<([f32; 2], Vec<Op>)>,
    /// Steps that were taught on this board.
    pub steps: std::ops::Range<usize>,
}

/// Every board of the lesson in its finished state, in canvas coordinates.
pub fn export_boards(l: &Lesson) -> Vec<BoardExport> {
    let lay = compute_layout(l);
    let n = l.built.len();
    (0..lay.page_last.len())
        .filter_map(|q| {
            let first = (0..n).find(|&i| lay.page_of.get(i) == Some(&q))?;
            let last = *lay.page_last.get(q)?;
            let r = board_rect(&lay, q)?;
            let objects = scene_at(l, last, BIG_T)
                .into_iter()
                .filter(|o| o.prog > 0.0)
                .map(|o| {
                    let s = lay.shift_of(last, &o.id);
                    ([s.x, s.y], o.ops)
                })
                .collect();
            Some(BoardExport { page: l.built[first].page, bounds: [r.min.x, r.min.y, r.max.x, r.max.y], objects, steps: first..last + 1 })
        })
        .collect()
}

/// Placed rectangle of board `q` (all content of that board).
fn board_rect(lay: &Layout, q: usize) -> Option<Rect> {
    let mut r = Rect::NOTHING;
    for (b, &pg) in lay.blocks.iter().zip(&lay.page_of) {
        if let (Some(b), true) = (b, pg == q) {
            r = r.union(*b);
        }
    }
    r.is_positive().then_some(r)
}

/// Document page that the board nearest to `pt` was taught from.
fn page_at(l: &Lesson, lay: &Layout, pt: Pos2) -> Option<usize> {
    let (_, q) = (0..lay.page_last.len())
        .filter_map(|q| Some((board_rect(lay, q)?.distance_to_pos(pt), q)))
        .filter(|(d, _)| *d < 120.0)
        .min_by(|a, b| a.0.total_cmp(&b.0))?;
    (0..l.built.len()).find(|&i| lay.page_of.get(i) == Some(&q)).and_then(|i| l.built[i].page)
}

/// Small "p. N" watermark in the corner of every board (the document page it came from),
/// plus a colour dot when the whole page was marked.
fn draw_page_numbers(p: &egui::Painter, xf: &Xf, l: &Lesson, lay: &Layout, idx: usize, marks: &[crate::history::Area]) {
    let cur = lay.page_of.get(idx).copied().unwrap_or(0);
    for q in 0..=cur {
        let Some(r) = board_rect(lay, q) else { continue };
        let Some(page) = (0..l.built.len()).find(|&i| lay.page_of.get(i) == Some(&q)).and_then(|i| l.built[i].page) else { continue };
        let size = (12.0 * xf.s.clamp(0.7, 1.6)).max(9.0);
        let at = xf.p(r.max.x, r.min.y) + Vec2::new(-6.0, 4.0);
        p.text(at, Align2::RIGHT_TOP, format!("p. {}", page + 1), FontId::proportional(size), Color32::from_rgba_unmultiplied(110, 118, 138, 150));
        if let Some(m) = marks.iter().find(|a| a.rect.is_none() && a.page == page) {
            let [cr, cg, cb] = m.mark.rgb();
            p.circle_filled(at - Vec2::new(size * 2.8, -size * 0.55), size * 0.45, Color32::from_rgb(cr, cg, cb));
        }
    }
}

/// Colour-coded weak-area rectangles.
fn draw_marks(p: &egui::Painter, xf: &Xf, marks: &[crate::history::Area]) {
    for a in marks {
        if let Some([x0, y0, x1, y1]) = a.rect {
            let [r, g, b] = a.mark.rgb();
            let rc = Rect::from_min_max(xf.p(x0, y0), xf.p(x1, y1));
            p.rect_filled(rc, CornerRadius::same(4), Color32::from_rgba_unmultiplied(r, g, b, 45));
            p.rect_stroke(rc, CornerRadius::same(4), Stroke::new(2.0, Color32::from_rgb(r, g, b)), egui::StrokeKind::Inside);
        }
    }
}

fn draw_page_marks(p: &egui::Painter, xf: &Xf, lay: &Layout, idx: usize, rect: Rect) {
    let cur = lay.page_of.get(idx).copied().unwrap_or(0);
    for q in 1..=cur {
        let Some(&at) = lay.page_sep.get(q) else { continue };
        let pos = xf.p(at.x, at.y);
        if !rect.expand(40.0).contains(pos) {
            continue;
        }
        p.text(pos, Align2::LEFT_BOTTOM, format!("board {}", q + 1), FontId::proportional(12.0), Color32::from_rgb(140, 148, 165));
    }
}

/// Draw everything visible at (`upto`, `t`): earlier boards complete, the current one animated.
fn draw_lesson(p: &egui::Painter, ctx: &egui::Context, xf: &Xf, l: &Lesson, lay: &Layout, upto: usize, t: f32) -> Option<Pos2> {
    if l.built.is_empty() {
        return None;
    }
    let upto = upto.min(l.built.len() - 1);
    let cur_page = lay.page_of.get(upto).copied().unwrap_or(0);
    for q in 0..cur_page {
        if let Some(&last) = lay.page_last.get(q) {
            draw_scene(p, ctx, xf, l, lay, last, BIG_T);
        }
    }
    draw_scene(p, ctx, xf, l, lay, upto, t)
}

fn draw_scene(p: &egui::Painter, ctx: &egui::Context, xf: &Xf, l: &Lesson, lay: &Layout, step: usize, t: f32) -> Option<Pos2> {
    // Render the compiled scene (scene.rs applies erase/move/scale/recolor/set_text/mark), moving
    // each object to its place on the canvas.
    let mut pen = None;
    for object in scene_at(l, step, t) {
        if object.prog <= 0.0 {
            continue;
        }
        let xo = xf.shifted(lay.shift_of(step, &object.id));
        for op in &object.ops {
            pen = draw_op(p, ctx, &xo, op, object.prog);
        }
    }
    pen
}

// ---------------------------------------------------------------------------------------------
// Primitive rendering
// ---------------------------------------------------------------------------------------------

/// `"blue@40"`, `"#1e5ac8"`, ... -> translucent fill colour (default opacity ~35%); `none` -> no fill.
fn fill_color(fill: &Option<String>) -> Option<Color32> {
    let name = fill.as_deref()?;
    if name.eq_ignore_ascii_case("none") {
        return None;
    }
    let (rgb, alpha) = parse_color_alpha(name)?;
    Some(Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], alpha.unwrap_or(90)))
}

fn draw_seg(p: &egui::Painter, a: Pos2, b: Pos2, stroke: Stroke, dashed: bool) {
    if dashed {
        p.extend(Shape::dashed_line(&[a, b], stroke, (stroke.width * 3.0).max(6.0), (stroke.width * 2.0).max(4.0)));
    } else {
        p.line_segment([a, b], stroke);
    }
}

fn draw_op(p: &egui::Painter, ctx: &egui::Context, xf: &Xf, op: &Op, prog: f32) -> Option<Pos2> {
    match op {
        Op::Text { x, y, text, size, color, bold, align } => {
            let c = col(color);
            let (x, y) = (x.unwrap_or(MARGIN_X), y.unwrap_or(MARGIN_Y));
            let n = text.chars().count();
            let k = ((n as f32) * prog).ceil() as usize;
            let shown: String = text.chars().take(k).collect();
            let px = size.clamp(8.0, 90.0) * xf.s;
            let font = board_font(px);
            // Alignment uses the width of the *whole* text so it does not slide while being written.
            let full_w = p.layout_no_wrap(text.clone(), font.clone(), c).size().x;
            let mut pos = xf.p(x, y);
            match align.as_deref() {
                Some("center") => pos.x -= full_w / 2.0,
                Some("right") => pos.x -= full_w,
                _ => {}
            }
            let galley = p.layout_no_wrap(shown, font, c);
            let end = pos + Vec2::new(galley.size().x, galley.size().y * 0.8);
            if *bold {
                p.galley(pos + Vec2::new(px * 0.025, 0.0), galley.clone(), c);
            }
            p.galley(pos, galley, c);
            Some(end)
        }
        Op::Frac { x, y, num, den, size, color } => {
            let c = col(color);
            let (x, y) = (x.unwrap_or(MARGIN_X), y.unwrap_or(MARGIN_Y));
            let px = size.clamp(8.0, 90.0) * xf.s;
            let font = board_font(px);
            let full_n = p.layout_no_wrap(num.clone(), font.clone(), c);
            let full_d = p.layout_no_wrap(den.clone(), font.clone(), c);
            let w = full_n.size().x.max(full_d.size().x) + px * 0.4;
            let base = xf.p(x, y);
            let bar_y = base.y + px * 1.25;
            let reveal = |s: &str, f: f32| -> String {
                let k = ((s.chars().count() as f32) * f.clamp(0.0, 1.0)).ceil() as usize;
                s.chars().take(k).collect()
            };
            let top = reveal(num, prog / 0.4);
            let tg = p.layout_no_wrap(top, font.clone(), c);
            p.galley(Pos2::new(base.x + (w - full_n.size().x) / 2.0, base.y), tg, c);
            let mut tip = base + Vec2::new(w / 2.0, px * 1.2);
            if prog > 0.4 {
                let f = ((prog - 0.4) / 0.2).clamp(0.0, 1.0);
                p.line_segment([Pos2::new(base.x, bar_y), Pos2::new(base.x + w * f, bar_y)], Stroke::new((px * 0.07).max(1.5), c));
                tip = Pos2::new(base.x + w * f, bar_y);
            }
            if prog > 0.6 {
                let bot = reveal(den, (prog - 0.6) / 0.4);
                let bg = p.layout_no_wrap(bot, font, c);
                p.galley(Pos2::new(base.x + (w - full_d.size().x) / 2.0, bar_y + px * 0.12), bg, c);
            }
            Some(tip)
        }
        Op::Line { x1, y1, x2, y2, color, width, dashed } => {
            let (a, b) = (xf.p(*x1, *y1), xf.p(*x2, *y2));
            let e = a + (b - a) * prog;
            draw_seg(p, a, e, Stroke::new(width * xf.s, col(color)), *dashed);
            Some(e)
        }
        Op::Arrow { x1, y1, x2, y2, color, width, dashed } => {
            let c = col(color);
            let w = width * xf.s;
            let (a, b) = (xf.p(*x1, *y1), xf.p(*x2, *y2));
            let e = a + (b - a) * prog;
            draw_seg(p, a, e, Stroke::new(w, c), *dashed);
            if prog > 0.8 {
                let dir = (b - a).normalized();
                if dir.is_finite() {
                    let head = (14.0 * xf.s).max(w * 3.0);
                    let n = Vec2::new(-dir.y, dir.x);
                    p.line_segment([b, b - dir * head + n * head * 0.45], Stroke::new(w, c));
                    p.line_segment([b, b - dir * head - n * head * 0.45], Stroke::new(w, c));
                }
            }
            Some(e)
        }
        Op::Rect { x, y, w, h, color, width, fill, dashed } => {
            if prog >= 1.0 {
                if let Some(fc) = fill_color(fill) {
                    p.rect_filled(Rect::from_two_pos(xf.p(*x, *y), xf.p(x + w, y + h)), CornerRadius::ZERO, fc);
                }
            }
            let pts = [(*x, *y), (x + w, *y), (x + w, y + h), (*x, y + h), (*x, *y)];
            let pts: Vec<Pos2> = pts.iter().map(|&(a, b)| xf.p(a, b)).collect();
            Some(draw_partial(p, &pts, prog, Stroke::new(width * xf.s, col(color)), *dashed))
        }
        Op::Ellipse { cx, cy, rx, ry, color, width, fill, dashed } => {
            let pts: Vec<Pos2> = (0..=72)
                .map(|i| {
                    let a = i as f32 / 72.0 * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                    xf.p(cx + rx * a.cos(), cy + ry * a.sin())
                })
                .collect();
            if prog >= 1.0 {
                if let Some(fc) = fill_color(fill) {
                    p.add(Shape::convex_polygon(pts.clone(), fc, Stroke::NONE));
                }
            }
            Some(draw_partial(p, &pts, prog, Stroke::new(width * xf.s, col(color)), *dashed))
        }
        Op::Path { points, color, width, closed, fill, dashed, .. } => {
            let mut pts: Vec<Pos2> = points.iter().map(|q| xf.p(q[0], q[1])).collect();
            if pts.len() < 2 {
                return None;
            }
            // Ear-clipping supports concave lesson polygons, unlike a convex-only fill.
            if *closed && prog >= 1.0 {
                if let Some(fc) = fill_color(fill) {
                    let model_points: Vec<crate::geom::P2> = pts.iter().map(|q| [q.x, q.y]).collect();
                    // One mesh: separate feathered triangles make spikes on thin slivers.
                    let mut mesh = egui::epaint::Mesh::default();
                    for q in &pts {
                        mesh.colored_vertex(*q, fc);
                    }
                    for tri in crate::geom::triangulate(&model_points) {
                        mesh.add_triangle(tri[0] as u32, tri[1] as u32, tri[2] as u32);
                    }
                    p.add(Shape::mesh(mesh));
                }
            }
            if *closed {
                if let Some(first) = pts.first().copied() {
                    pts.push(first);
                }
            }
            Some(draw_partial(p, &pts, prog, Stroke::new(width * xf.s, col(color)), *dashed))
        }
        Op::Arc { cx, cy, r, start, end, color, width } => {
            let span = end - start;
            let segments = ((span.abs() / 5.0).ceil() as usize).clamp(8, 96);
            let count = ((segments as f32 * prog.clamp(0.0, 1.0)).ceil() as usize).max(1);
            let pts: Vec<Pos2> = (0..=count)
                .map(|i| {
                    let a = (start + span * i as f32 / segments as f32).to_radians();
                    xf.p(cx + r * a.cos(), cy - r * a.sin())
                })
                .collect();
            Some(draw_partial(p, &pts, 1.0, Stroke::new(width * xf.s, col(color)), false))
        }
        Op::Group { ops, .. } => {
            let mut tip = None;
            let mut elapsed = 0.0;
            let total: f32 = ops.iter().map(Op::duration).sum::<f32>().max(0.001);
            let available = total * prog.clamp(0.0, 1.0);
            for child in ops {
                let duration = child.duration().max(0.001);
                let child_prog = ((available - elapsed) / duration).clamp(0.0, 1.0);
                if child_prog > 0.0 {
                    tip = draw_op(p, ctx, xf, child, child_prog);
                }
                elapsed += duration;
                if available < elapsed {
                    break;
                }
            }
            tip
        }
        Op::Highlight { x, y, w, h, color } => {
            let c = if color.is_some() { col(color) } else { Color32::from_rgb(240, 200, 20) };
            let r = Rect::from_min_size(xf.p(*x, *y), Vec2::new(w * xf.s * prog, h * xf.s));
            p.rect_filled(r, CornerRadius::same(3), Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 85));
            Some(r.right_center())
        }
        // Edits and high-level ops are resolved by scene.rs / compile.rs before drawing.
        _ => None,
    }
}

/// Draw the first `prog` fraction (by length) of a polyline; returns the tip.
fn draw_partial(p: &egui::Painter, pts: &[Pos2], prog: f32, stroke: Stroke, dashed: bool) -> Pos2 {
    let total: f32 = pts.windows(2).map(|w| w[0].distance(w[1])).sum();
    let mut left = total * prog.clamp(0.0, 1.0);
    let mut out = vec![pts[0]];
    for w in pts.windows(2) {
        let seg = w[0].distance(w[1]);
        if seg <= left {
            out.push(w[1]);
            left -= seg;
        } else {
            let f = if seg > 0.0 { left / seg } else { 0.0 };
            out.push(w[0] + (w[1] - w[0]) * f);
            break;
        }
    }
    let tip = *out.last().unwrap();
    if out.len() >= 2 {
        if dashed {
            p.extend(Shape::dashed_line(&out, stroke, (stroke.width * 3.0).max(6.0), (stroke.width * 2.0).max(4.0)));
        } else {
            p.add(Shape::Path(PathShape { points: out, closed: false, fill: Color32::TRANSPARENT, stroke: PathStroke::new(stroke.width, stroke.color) }));
        }
    }
    tip
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lesson::parse_lesson;

    #[test]
    fn eraser_geometry() {
        let d = dist_to_segment(Pos2::new(5.0, 3.0), Pos2::new(0.0, 0.0), Pos2::new(10.0, 0.0));
        assert!((d - 3.0).abs() < 1e-4);
        let d = dist_to_segment(Pos2::new(-4.0, 3.0), Pos2::new(0.0, 0.0), Pos2::new(10.0, 0.0));
        assert!((d - 5.0).abs() < 1e-4);
    }

    #[test]
    fn undo_redo() {
        let mut b = Board::default();
        b.strokes.push(Stroke_::new(vec![Pos2::ZERO, Pos2::new(1.0, 1.0)], INK, 2.0));
        b.undo();
        assert!(!b.can_undo() && b.can_redo());
        b.redo();
        assert!(b.can_undo());
    }

    #[test]
    fn inserted_shape_is_erasable_as_a_whole() {
        let mut b = Board::default();
        assert!(b.insert_symbol("beam"));
        assert!(!b.insert_symbol("no_such_shape"));
        let n = b.strokes.len();
        assert!(n > 2 && b.strokes.iter().all(|s| s.group == 1));
        let p = b.strokes[0].pts[0];
        b.erase_at(p);
        assert!(b.strokes.is_empty());
        b.undo();
        assert!(b.strokes.is_empty()); // erasing is not undoable, like before
    }

    #[test]
    fn undo_removes_whole_shape_and_redo_restores_it() {
        let mut b = Board::default();
        b.insert_symbol("gear");
        let n = b.strokes.len();
        b.undo();
        assert!(b.strokes.is_empty() && b.redo.len() == n);
        b.redo();
        assert_eq!(b.strokes.len(), n);
    }

    #[test]
    fn notes_round_trip() {
        let mut b = Board::default();
        b.insert_symbol("spring");
        let json = b.notes_json();
        let mut c = Board::default();
        assert_eq!(c.load_notes_json(&json).unwrap(), b.strokes.len());
        assert!(c.notes_svg().unwrap().contains("<polyline"));
    }

    #[test]
    fn rotate_keeps_centre() {
        let mut b = Board::default();
        b.strokes.push(Stroke_::new(vec![Pos2::new(0.0, 0.0), Pos2::new(10.0, 0.0)], INK, 2.0));
        b.rotate_last(90.0);
        let p = &b.strokes[0].pts;
        assert!((p[0].x - 5.0).abs() < 1e-3 && (p[0].y + 5.0).abs() < 1e-3);
    }

    #[test]
    fn zoom_keeps_anchor() {
        let mut b = Board::default();
        b.last_rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(800.0, 600.0));
        b.scale = 1.0;
        b.offset = Vec2::new(30.0, 40.0);
        let anchor = Pos2::new(300.0, 250.0);
        let before = Xf::new(b.last_rect, b.scale, b.offset).to_board(anchor);
        b.zoom_at(anchor, 2.0);
        let after = Xf::new(b.last_rect, b.scale, b.offset).to_board(anchor);
        assert!((before - after).length() < 1e-3);
        assert!((b.scale - 2.0).abs() < 1e-6);
        assert!(!b.follow);
    }

    fn lesson(steps: &str) -> Lesson {
        parse_lesson(&format!(r#"{{"title":"t","steps":[{steps}]}}"#)).unwrap().lesson
    }

    #[test]
    fn overlapping_text_is_nudged_apart() {
        let l = lesson(
            r#"{"narration":"a","ops":[{"type":"text","text":"Hello world","x":100,"y":100}]},
               {"narration":"b","ops":[{"type":"text","text":"Another line","x":100,"y":100}]}"#,
        );
        let lay = compute_layout(&l);
        let objs = scene_at(&l, 1, BIG_T);
        assert_eq!(objs.len(), 2);
        let s0 = lay.shift_of(1, &objs[0].id);
        let s1 = lay.shift_of(1, &objs[1].id);
        assert_eq!(s0, Vec2::ZERO);
        assert!(s1.y > 20.0, "second line must move down, got {s1:?}");
        let r0 = text_rects_of(&objs[0], s0);
        let r1 = text_rects_of(&objs[1], s1);
        assert!(!r0[0].intersects(r1[0]));
    }

    #[test]
    fn flow_diagram_is_not_drawn_over_text_and_table() {
        let l = lesson(
            r#"{"narration":"a","ops":[
                {"type":"text","id":"t1","text":"Start point: school algebra, trig, basic differentiation and integration","x":120,"y":250},
                {"type":"table","id":"tb","rows":[["Week","Theme"],["1","Matrices"]],"x":120,"y":265}]},
               {"narration":"b","ops":[
                {"type":"node","id":"w1","x":120,"y":235,"text":"W1"},
                {"type":"node","id":"w2","x":260,"y":235,"text":"W2"},
                {"type":"connect","from":"w1","to":"w2"}]}"#,
        );
        let lay = compute_layout(&l);
        let objs = scene_at(&l, 1, BIG_T);
        let rect = |id: &str| {
            let o = objs.iter().find(|o| o.id == id).unwrap_or_else(|| panic!("no object {id}"));
            bbox_rect(o.bbox().unwrap()).translate(lay.shift_of(1, id))
        };
        for fig in ["w1", "w2"] {
            for old in ["t1", "tb"] {
                assert!(!rect(fig).intersects(rect(old)), "{fig} overlaps {old}");
            }
        }
    }

    #[test]
    fn circuits_and_headings_are_not_drawn_over_earlier_work() {
        let l = lesson(
            r#"{"narration":"a","ops":[
                {"type":"text","id":"t1","text":"Straight across the supply: I = V / R = 5 / 0.1 = 50 A","x":80,"y":100},
                {"type":"text","id":"t2","text":"Time constant: L / R = 330 uH / 22.1 ohm = 15 us, settled in 75 us","x":80,"y":220},
                {"type":"text","id":"t3","text":"With 10 ohm instead: twice the current, half the margin","x":80,"y":300}]},
               {"narration":"b","ops":[
                {"type":"component","id":"r","kind":"resistor","x1":200,"y1":130,"x2":380,"y2":130,"label":"22 ohm"},
                {"type":"line","id":"w1","x1":200,"y1":130,"x2":200,"y2":340},
                {"type":"component","id":"c","kind":"inductor","x1":380,"y1":130,"x2":380,"y2":340,"label":"330 uH coil"},
                {"type":"line","id":"w2","x1":200,"y1":340,"x2":380,"y2":340},
                {"type":"text","id":"n","text":"5 V","x":210,"y":220,"size":18}]},
               {"narration":"c","ops":[{"type":"bar","id":"bar","labels":["a","b"],"values":[1.1,2.5],"title":"Power","x":150,"y":560,"w":700,"h":380}]},
               {"narration":"d","ops":[{"type":"text","id":"h","text":"Minimum flyback-protected coil drive","x":180,"y":640}]}"#,
        );
        let lay = compute_layout(&l);
        let objs = scene_at(&l, 3, BIG_T);
        let rect = |id: &str| {
            let o = objs.iter().find(|o| o.id == id).unwrap_or_else(|| panic!("no object {id}"));
            bbox_rect(o.bbox().unwrap()).translate(lay.shift_of(3, id))
        };
        for part in ["r", "w1", "c", "w2", "n"] {
            for old in ["t1", "t2", "t3"] {
                assert!(!rect(part).intersects(rect(old)), "{part} overlaps {old}");
            }
        }
        // the circuit stays in one piece
        let s = lay.shift_of(3, "r");
        for part in ["w1", "c", "w2", "n"] {
            assert_eq!(lay.shift_of(3, part), s, "{part} came apart from the circuit");
        }
        assert!(!rect("h").intersects(rect("bar")), "heading is on the chart");
    }

    #[test]
    fn clear_starts_a_new_board_below() {
        let l = lesson(
            r#"{"narration":"a","ops":[{"type":"text","text":"first board","x":100,"y":100}]},
               {"narration":"b","clear":true,"ops":[{"type":"text","text":"second board","x":100,"y":100}]}"#,
        );
        let lay = compute_layout(&l);
        assert_eq!(lay.page_of, vec![0, 1]);
        let first = scene_at(&l, 0, BIG_T);
        let second = scene_at(&l, 1, BIG_T);
        let y0 = lay.shift_of(0, &first[0].id).y;
        let y1 = lay.shift_of(1, &second[0].id).y;
        assert!(y1 > y0 + PAGE_GAP - MARGIN_Y, "new board should sit below the first: {y0} vs {y1}");
        assert!(lay.block_for(1).unwrap().min.y > lay.block_for(0).unwrap().max.y);
    }

    #[test]
    fn writing_inside_an_earlier_box_does_not_stack() {
        let l = lesson(
            r#"{"narration":"a","ops":[{"type":"rect","id":"box","x":100,"y":100,"w":500,"h":300}]},
               {"narration":"b","ops":[{"type":"text","id":"one","text":"first","x":150,"y":150}]},
               {"narration":"c","ops":[{"type":"text","id":"two","text":"second","x":150,"y":150}]}"#,
        );
        let lay = compute_layout(&l);
        let objs = scene_at(&l, 2, BIG_T);
        let rect = |id: &str| {
            let o = objs.iter().find(|o| o.id == id).unwrap();
            bbox_rect(o.bbox().unwrap()).translate(lay.shift_of(2, id))
        };
        assert!(!rect("one").intersects(rect("two")));
    }

    #[test]
    fn non_overlapping_content_stays_put() {
        let l = lesson(
            r#"{"narration":"a","ops":[{"type":"text","text":"one","x":100,"y":100},{"type":"text","text":"two","x":100,"y":300}]}"#,
        );
        let lay = compute_layout(&l);
        for o in scene_at(&l, 0, BIG_T) {
            assert_eq!(lay.shift_of(0, &o.id), Vec2::ZERO);
        }
    }
}
