//! What is on the whiteboard at a given moment of a lesson.
//!
//! `Lesson::built` is a list of steps. Each step holds *objects* (a top-level `Op::Group` with an
//! id, made by `compile.rs`) and *edits* (`erase`, `move`, `scale`, `recolor`, `set_text`, `mark`)
//! that change objects drawn earlier, addressed by id. [`scene_at`] plays the steps forward and
//! returns the objects that are visible, already transformed by the edits, so the renderer only
//! has to draw primitives.
//!
//! The same machinery powers [`check`], which finds edits that point at ids that do not exist so the
//! AI can be told about them, and [`final_scene`], which is what the AI is told is on the board when
//! it is asked to continue a lesson.

use crate::lesson::{parse_color_alpha, union_bbox, Lesson, Op, Step};

/// One drawn object: a group of primitives with an id the AI can refer to.
#[derive(Clone, Debug)]
pub struct Obj {
    pub id: String,
    pub kind: String,
    pub ops: Vec<Op>,
    /// How much of the object is drawn, 0..=1 (the pen is still working on it when below 1).
    pub prog: f32,
    /// Set for marks: the object they decorate. They move, scale and vanish with it.
    pub attached: Option<String>,
}

impl Obj {
    pub fn bbox(&self) -> Option<[f32; 4]> {
        union_bbox(self.ops.iter().filter_map(Op::bbox))
    }
}

/// Index of the first step that is still visible at `upto` (steps with `clear` wipe the board).
pub fn first_visible_step(l: &Lesson, upto: usize) -> usize {
    (0..=upto.min(l.built.len().saturating_sub(1)))
        .rev()
        .find(|&i| l.built[i].clear)
        .unwrap_or(0)
}

/// The board while step `upto` has been drawing for `t` seconds (`f32::INFINITY` = finished).
pub fn scene_at(l: &Lesson, upto: usize, t: f32) -> Vec<Obj> {
    if l.built.is_empty() {
        return vec![];
    }
    let upto = upto.min(l.built.len() - 1);
    let mut objs = Vec::new();
    for i in first_visible_step(l, upto)..upto {
        run_step(&mut objs, &l.built[i], f32::INFINITY, None, i + 1);
    }
    run_step(&mut objs, &l.built[upto], t, None, upto + 1);
    objs
}

/// Everything on the board after the last step.
pub fn final_scene(l: &Lesson) -> Vec<Obj> {
    if l.built.is_empty() {
        return vec![];
    }
    scene_at(l, l.built.len() - 1, f32::INFINITY)
}

/// Replay the whole lesson and report edits whose target does not exist.
pub fn check(l: &Lesson) -> Vec<String> {
    let mut problems = Vec::new();
    let mut objs = Vec::new();
    for (i, s) in l.built.iter().enumerate() {
        run_step(&mut objs, s, f32::INFINITY, Some(&mut problems), i + 1);
    }
    problems
}

/// Play one step on `objs` up to `t` seconds. Objects that are being drawn get `prog < 1`.
fn run_step(objs: &mut Vec<Obj>, step: &Step, t: f32, mut errs: Option<&mut Vec<String>>, step_no: usize) {
    if step.clear {
        objs.clear();
    }
    let mut start = 0.0f32;
    for (oi, op) in step.ops.iter().enumerate() {
        let d = op.duration().max(1e-3);
        let prog = if t.is_infinite() { 1.0 } else { ((t - start) / d).clamp(0.0, 1.0) };
        if prog <= 0.0 {
            break;
        }
        match classify(op) {
            Kind::Edit(edit, wrapper_id) => {
                if let Err(msg) = apply_edit(objs, edit, wrapper_id, prog) {
                    if let Some(e) = errs.as_deref_mut() {
                        e.push(format!("step {step_no}: {msg}"));
                    }
                }
            }
            Kind::Draw(id, kind, ops) => {
                objs.retain(|o| o.id != id); // re-using an id replaces the old object
                objs.push(Obj { id, kind, ops, prog, attached: None });
            }
            Kind::Other(op) => {
                objs.push(Obj { id: format!("s{step_no}.{}", oi + 1), kind: op.kind().into(), ops: vec![op.clone()], prog, attached: None });
            }
        }
        start += d;
        if prog < 1.0 {
            break;
        }
    }
}

enum Kind<'a> {
    Edit(&'a Op, Option<&'a str>),
    Draw(String, String, Vec<Op>),
    Other(&'a Op),
}

fn classify(op: &Op) -> Kind<'_> {
    match op {
        o if o.is_edit() => Kind::Edit(o, None),
        Op::Group { id, ops, .. } if ops.len() == 1 && ops[0].is_edit() => Kind::Edit(&ops[0], id.as_deref()),
        Op::Group { id, kind, ops, .. } => Kind::Draw(id.clone().unwrap_or_default(), kind.clone().unwrap_or_else(|| "group".into()), ops.clone()),
        other => Kind::Other(other),
    }
}

// ---------------------------------------------------------------------------------------------
// Edits
// ---------------------------------------------------------------------------------------------

fn known_ids(objs: &[Obj]) -> String {
    let ids: Vec<&str> = objs.iter().filter(|o| o.attached.is_none()).map(|o| o.id.as_str()).take(14).collect();
    if ids.is_empty() {
        "the board is empty".into()
    } else {
        format!("ids on the board: {}", ids.join(", "))
    }
}

fn missing(what: &str, target: &str, objs: &[Obj]) -> String {
    format!("{what} target \"{target}\" does not exist ({}); give objects an \"id\" when you draw them", known_ids(objs))
}

/// Apply one edit. `prog` (0..=1) animates moves, scales and marks. Unknown targets are an error.
pub fn apply_edit(objs: &mut Vec<Obj>, op: &Op, wrapper_id: Option<&str>, prog: f32) -> Result<(), String> {
    match op {
        Op::Erase { target, area, all } => {
            if *all {
                objs.clear();
            } else if let Some(t) = target {
                if !objs.iter().any(|o| &o.id == t) {
                    return Err(missing("erase", t, objs));
                }
                objs.retain(|o| &o.id != t && o.attached.as_ref() != Some(t));
            } else if let Some([x, y, w, h]) = area {
                let (x0, y0, x1, y1) = (x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h));
                objs.retain(|o| match o.bbox() {
                    Some(b) => !(b[0] >= x0 - 1.0 && b[1] >= y0 - 1.0 && b[2] <= x1 + 1.0 && b[3] <= y1 + 1.0),
                    None => true,
                });
            } else {
                return Err("erase needs a \"target\" id, an \"area\" [x, y, w, h] or \"all\": true".into());
            }
            Ok(())
        }
        Op::Move { target, dx, dy } => {
            if !objs.iter().any(|o| &o.id == target) {
                return Err(missing("move", target, objs));
            }
            let xf = Xform::translate(dx * prog, dy * prog);
            for o in objs.iter_mut().filter(|o| &o.id == target || o.attached.as_ref() == Some(target)) {
                o.ops.iter_mut().for_each(|p| xf.apply(p));
            }
            Ok(())
        }
        Op::Scale { target, factor, cx, cy } => {
            let Some(obj) = objs.iter().find(|o| &o.id == target) else {
                return Err(missing("scale", target, objs));
            };
            let f = 1.0 + (factor.clamp(0.05, 10.0) - 1.0) * prog;
            let b = obj.bbox().unwrap_or([0.0, 0.0, 0.0, 0.0]);
            let (cx, cy) = (cx.unwrap_or((b[0] + b[2]) / 2.0), cy.unwrap_or((b[1] + b[3]) / 2.0));
            let xf = Xform::scale_about(f, cx, cy);
            for o in objs.iter_mut().filter(|o| &o.id == target || o.attached.as_ref() == Some(target)) {
                o.ops.iter_mut().for_each(|p| xf.apply(p));
            }
            Ok(())
        }
        Op::Recolor { target, color, fill } => {
            if !objs.iter().any(|o| &o.id == target) {
                return Err(missing("recolor", target, objs));
            }
            if color.as_deref().is_some_and(|c| parse_color_alpha(c).is_none()) {
                return Err(format!("recolor color {:?} is not a color name or #rrggbb", color.as_deref().unwrap_or("")));
            }
            for o in objs.iter_mut().filter(|o| &o.id == target) {
                o.ops.iter_mut().for_each(|p| recolor(p, color, fill));
            }
            Ok(())
        }
        Op::SetText { target, text } => {
            let Some(o) = objs.iter_mut().find(|o| &o.id == target) else {
                return Err(missing("set_text", target, objs));
            };
            if !o.ops.iter_mut().any(|p| set_first_text(p, text)) {
                return Err(format!("set_text target \"{target}\" has no text to change"));
            }
            Ok(())
        }
        Op::Mark { target, style, color } => {
            let Some(obj) = objs.iter().find(|o| &o.id == target) else {
                return Err(missing("mark", target, objs));
            };
            let Some(b) = obj.bbox() else {
                return Err(format!("mark target \"{target}\" has no size to mark"));
            };
            let id = wrapper_id.map(str::to_string).unwrap_or_else(|| format!("{target}~mark"));
            let ops = mark_ops(b, style.as_deref().unwrap_or("circle"), color.as_deref());
            objs.retain(|o| o.id != id);
            objs.push(Obj { id, kind: "mark".into(), ops, prog, attached: Some(target.clone()) });
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The shapes of a mark around a bounding box `b` = [x0, y0, x1, y1].
fn mark_ops(b: [f32; 4], style: &str, color: Option<&str>) -> Vec<Op> {
    let (w, h) = (b[2] - b[0], b[3] - b[1]);
    let (cx, cy) = (b[0] + w / 2.0, b[1] + h / 2.0);
    let style = style.to_ascii_lowercase();
    let default = if style == "highlight" { "yellow" } else { "red" };
    let c = color.filter(|c| parse_color_alpha(c).is_some()).unwrap_or(default).to_string();
    match style.as_str() {
        "box" | "rect" | "rectangle" => vec![Op::Rect { x: b[0] - 8.0, y: b[1] - 6.0, w: w + 16.0, h: h + 12.0, color: Some(c), width: 3.0, fill: None, dashed: false }],
        "underline" => vec![Op::Line { x1: b[0], y1: b[3] + 4.0, x2: b[2], y2: b[3] + 4.0, color: Some(c), width: 4.0, dashed: false }],
        "strike" | "strikethrough" | "cross" => vec![Op::Line { x1: b[0] - 4.0, y1: cy, x2: b[2] + 4.0, y2: cy, color: Some(c), width: 4.0, dashed: false }],
        "highlight" => vec![Op::Highlight { x: b[0] - 4.0, y: b[1] - 3.0, w: w + 8.0, h: h + 6.0, color: Some(c) }],
        _ => vec![Op::Ellipse { cx, cy, rx: w / 2.0 * 1.2 + 14.0, ry: h / 2.0 * 1.2 + 10.0, color: Some(c), width: 3.0, fill: None, dashed: false }],
    }
}

// ---------------------------------------------------------------------------------------------
// Transforms on primitives
// ---------------------------------------------------------------------------------------------

/// p' = p * s + t (a uniform scale followed by a shift).
#[derive(Clone, Copy)]
struct Xform {
    s: f32,
    tx: f32,
    ty: f32,
}

impl Xform {
    fn translate(dx: f32, dy: f32) -> Self {
        Xform { s: 1.0, tx: dx, ty: dy }
    }
    fn scale_about(f: f32, cx: f32, cy: f32) -> Self {
        Xform { s: f, tx: cx * (1.0 - f), ty: cy * (1.0 - f) }
    }
    fn px(&self, x: f32) -> f32 {
        x * self.s + self.tx
    }
    fn py(&self, y: f32) -> f32 {
        y * self.s + self.ty
    }

    fn apply(&self, op: &mut Op) {
        match op {
            Op::Text { x, y, size, .. } | Op::Frac { x, y, size, .. } => {
                if let Some(x) = x {
                    *x = self.px(*x);
                }
                if let Some(y) = y {
                    *y = self.py(*y);
                }
                *size = (*size * self.s).clamp(6.0, 200.0);
            }
            Op::Line { x1, y1, x2, y2, .. } | Op::Arrow { x1, y1, x2, y2, .. } => {
                (*x1, *y1, *x2, *y2) = (self.px(*x1), self.py(*y1), self.px(*x2), self.py(*y2));
            }
            Op::Rect { x, y, w, h, .. } | Op::Highlight { x, y, w, h, .. } => {
                (*x, *y, *w, *h) = (self.px(*x), self.py(*y), *w * self.s, *h * self.s);
            }
            Op::Ellipse { cx, cy, rx, ry, .. } => {
                (*cx, *cy, *rx, *ry) = (self.px(*cx), self.py(*cy), *rx * self.s, *ry * self.s);
            }
            Op::Arc { cx, cy, r, .. } => {
                (*cx, *cy, *r) = (self.px(*cx), self.py(*cy), *r * self.s);
            }
            Op::Path { points, .. } => {
                for p in points {
                    *p = [self.px(p[0]), self.py(p[1])];
                }
            }
            Op::Group { ops, .. } => ops.iter_mut().for_each(|o| self.apply(o)),
            _ => {}
        }
    }
}

/// Replace `color` (and, when asked, `fill`) of a primitive. A filled shape recoloured without an
/// explicit `fill` takes the new colour and keeps its old opacity.
fn recolor(op: &mut Op, color: &Option<String>, fill: &Option<String>) {
    fn apply_fill(f: &mut Option<String>, color: &Option<String>, fill: &Option<String>) {
        if let Some(nf) = fill {
            *f = Some(nf.clone());
        } else if let (Some(c), Some(old)) = (color, f.as_ref()) {
            let alpha = old.split_once('@').map(|(_, a)| a.to_string());
            let base = c.split('@').next().unwrap_or(c);
            *f = Some(match alpha {
                Some(a) => format!("{base}@{a}"),
                None => c.clone(),
            });
        }
    }
    match op {
        Op::Text { color: c, .. } | Op::Frac { color: c, .. } | Op::Line { color: c, .. } | Op::Arrow { color: c, .. } | Op::Highlight { color: c, .. } | Op::Arc { color: c, .. } => {
            if color.is_some() {
                *c = color.clone();
            }
        }
        Op::Rect { color: c, fill: f, .. } | Op::Ellipse { color: c, fill: f, .. } | Op::Path { color: c, fill: f, .. } => {
            apply_fill(f, color, fill);
            if color.is_some() {
                *c = color.clone();
            }
        }
        Op::Group { ops, .. } => ops.iter_mut().for_each(|o| recolor(o, color, fill)),
        _ => {}
    }
}

/// Change the first text primitive found (depth first). Returns whether there was one.
fn set_first_text(op: &mut Op, new: &str) -> bool {
    match op {
        Op::Text { text, .. } => {
            *text = new.to_string();
            true
        }
        Op::Group { ops, .. } => ops.iter_mut().any(|o| set_first_text(o, new)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lesson::parse_lesson;

    fn lesson(steps: &str) -> Lesson {
        parse_lesson(&format!(r#"{{"title":"t","steps":{steps}}}"#)).unwrap().lesson
    }

    fn first_rect(objs: &[Obj], id: &str) -> Option<(f32, f32, f32, f32)> {
        fn find(op: &Op) -> Option<(f32, f32, f32, f32)> {
            match op {
                Op::Rect { x, y, w, h, .. } => Some((*x, *y, *w, *h)),
                Op::Group { ops, .. } => ops.iter().find_map(find),
                _ => None,
            }
        }
        objs.iter().find(|o| o.id == id).and_then(|o| o.ops.iter().find_map(find))
    }

    #[test]
    fn clear_hides_earlier_steps() {
        let l = lesson(
            r#"[{"narration":"a","ops":[{"type":"text","text":"a","id":"a"}]},
                {"narration":"b","clear":true,"ops":[{"type":"text","text":"b","id":"b"}]},
                {"narration":"c","ops":[{"type":"text","text":"c","id":"c"}]}]"#,
        );
        assert_eq!(first_visible_step(&l, 0), 0);
        assert_eq!(first_visible_step(&l, 1), 1);
        assert_eq!(first_visible_step(&l, 2), 1);
        let ids: Vec<_> = scene_at(&l, 2, f32::INFINITY).into_iter().map(|o| o.id).collect();
        assert_eq!(ids, ["b", "c"]);
    }

    #[test]
    fn move_scale_and_erase_by_id() {
        let l = lesson(
            r#"[{"narration":"a","ops":[{"type":"rect","id":"r","x":100,"y":100,"w":50,"h":20}]},
                {"narration":"b","ops":[{"type":"move","target":"r","dx":30,"dy":-10},{"type":"scale","target":"r","factor":2,"cx":0,"cy":0}]},
                {"narration":"c","ops":[{"type":"erase","target":"r"}]}]"#,
        );
        assert!(l.built.len() == 3);
        let s1 = scene_at(&l, 0, f32::INFINITY);
        assert_eq!(first_rect(&s1, "r"), Some((100.0, 100.0, 50.0, 20.0)));
        let s2 = scene_at(&l, 1, f32::INFINITY);
        assert_eq!(first_rect(&s2, "r"), Some((260.0, 180.0, 100.0, 40.0)));
        assert!(scene_at(&l, 2, f32::INFINITY).is_empty());
    }

    #[test]
    fn edits_animate_with_time() {
        let l = lesson(r#"[{"narration":"a","ops":[{"type":"rect","id":"r","x":0,"y":0,"w":10,"h":10},{"type":"move","target":"r","dx":100}]}]"#);
        let d0 = l.built[0].ops[0].duration();
        let half = scene_at(&l, 0, d0 + 0.4); // the move takes 0.8s
        let x = first_rect(&half, "r").unwrap().0;
        assert!(x > 30.0 && x < 70.0, "{x}");
        let before = scene_at(&l, 0, d0 * 0.5);
        assert!(before[0].prog < 1.0);
    }

    #[test]
    fn recolor_set_text_and_mark() {
        let l = lesson(
            r#"[{"narration":"a","ops":[{"type":"text","id":"t","text":"x = 3","x":100,"y":100},{"type":"rect","id":"r","x":10,"y":10,"w":50,"h":50,"fill":"blue@40"}]},
                {"narration":"b","ops":[{"type":"set_text","target":"t","text":"x = 4"},{"type":"recolor","target":"r","color":"red"},{"type":"mark","target":"t","style":"box"}]}]"#,
        );
        let s = scene_at(&l, 1, f32::INFINITY);
        let t = s.iter().find(|o| o.id == "t").unwrap();
        assert!(matches!(&t.ops[0], Op::Text { text, .. } if text == "x = 4"));
        let r = s.iter().find(|o| o.id == "r").unwrap();
        match &r.ops[0] {
            Op::Rect { color, fill, .. } => {
                assert_eq!(color.as_deref(), Some("red"));
                assert_eq!(fill.as_deref(), Some("red@40"), "opacity is kept");
            }
            o => panic!("{o:?}"),
        }
        let m = s.iter().find(|o| o.kind == "mark").unwrap();
        assert_eq!(m.attached.as_deref(), Some("t"));
        assert!(matches!(m.ops[0], Op::Rect { .. }));
        // moving the target drags the mark along
        let mut objs = s.clone();
        apply_edit(&mut objs, &Op::Move { target: "t".into(), dx: 50.0, dy: 0.0 }, None, 1.0).unwrap();
        let (a, b) = (s.iter().find(|o| o.kind == "mark").unwrap().bbox().unwrap(), objs.iter().find(|o| o.kind == "mark").unwrap().bbox().unwrap());
        assert!((b[0] - a[0] - 50.0).abs() < 1e-3);
    }

    #[test]
    fn erase_area_and_all() {
        let l = lesson(
            r#"[{"narration":"a","ops":[{"type":"rect","id":"a","x":10,"y":10,"w":20,"h":20},{"type":"rect","id":"b","x":500,"y":300,"w":20,"h":20}]},
                {"narration":"b","ops":[{"type":"erase","area":[0,0,100,100]}]},
                {"narration":"c","ops":[{"type":"erase","all":true}]}]"#,
        );
        let ids = |i| scene_at(&l, i, f32::INFINITY).into_iter().map(|o| o.id).collect::<Vec<_>>();
        assert_eq!(ids(0), ["a", "b"]);
        assert_eq!(ids(1), ["b"]);
        assert!(ids(2).is_empty());
    }

    #[test]
    fn unknown_targets_are_reported() {
        let l = lesson(r#"[{"narration":"a","ops":[{"type":"rect","id":"a","x":1,"y":1,"w":5,"h":5},{"type":"move","target":"zzz","dx":1},{"type":"recolor","target":"a","color":"notacolor"}]}]"#);
        let p = check(&l);
        assert!(p.iter().any(|m| m.contains("zzz") && m.contains("ids on the board: a")), "{p:?}");
        assert!(p.iter().any(|m| m.contains("notacolor")), "{p:?}");
        // a clean lesson has no problems
        let ok = lesson(r#"[{"narration":"a","ops":[{"type":"rect","id":"a","x":1,"y":1,"w":5,"h":5},{"type":"mark","target":"a"}]}]"#);
        assert!(check(&ok).is_empty());
    }

    #[test]
    fn compiled_objects_can_be_edited() {
        // a graph and a node drawn by the compiler are addressable and movable like primitives
        let l = lesson(
            r#"[{"narration":"a","ops":[{"type":"graph","id":"g"},{"type":"node","id":"n","x":100,"y":100,"text":"Hi"}]},
                {"narration":"b","ops":[{"type":"move","target":"n","dx":200,"dy":0},{"type":"erase","target":"g"}]}]"#,
        );
        assert!(check(&l).is_empty(), "{:?}", check(&l));
        let s = scene_at(&l, 1, f32::INFINITY);
        assert_eq!(s.len(), 1);
        assert!(s[0].bbox().unwrap()[0] > 290.0);
    }
}