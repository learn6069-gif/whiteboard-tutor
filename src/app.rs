use crate::audio::Audio;
use crate::board::Board;
use crate::config::Config;
use crate::document::{CropRect, Document, Rendered};
use crate::lesson::{self, Lesson};
use crate::tutor::{self, ChatRequest, Event, LessonRequest, Notifier, PageRef};
use crate::tools::ToolStatus;
use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, StrokeKind, Vec2};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Instant;

struct PageView {
    tex: egui::TextureHandle,
}

struct ChatMsg {
    user: bool,
    text: String,
    /// Page the student was on (0-based).
    page: usize,
    failed: bool,
}

/// One-click questions about the current page.
const QUICK: [(&str, &str); 5] = [
    ("Summarise", "Summarise this page in a few short points."),
    ("Explain simply", "Explain this page in simple words, with an example."),
    ("Key terms", "List the key terms and formulas on this page and what each means."),
    ("Solve", "Solve the problems on this page step by step."),
    ("Quiz me", "Ask me 3 questions about this page, one at a time. Start with the first and wait for my answer."),
];

struct Ocr {
    total: usize,
    done: usize,
    cancel: Arc<AtomicBool>,
}

pub struct App {
    cfg: Config,
    draft: Config,
    show_settings: bool,
    // model picker (Settings)
    models: Vec<String>,
    models_req: Option<u64>,
    model_filter: String,
    model_test_req: Option<u64>,
    model_status: Option<(bool, String)>,
    tools_req: Option<u64>,
    tool_status: Vec<ToolStatus>,

    rx: Receiver<Event>,
    notifier: Notifier,
    next_id: u64,

    // document
    doc: Option<Document>,
    doc_id: u64,
    loading: bool,
    page: usize,
    pages: HashMap<usize, PageView>,
    rendering: HashSet<usize>,
    crop: Option<CropRect>,
    drag_from: Option<(f32, f32)>,
    zoom: f32,
    ocr: Option<Ocr>,

    // whiteboard + lesson
    board: Board,
    lesson: Option<Lesson>,
    lesson_id: u64,
    lesson_req: Option<u64>,
    lesson_continue_req: Option<u64>,
    lesson_stream: String,
    focus: String,
    step: usize,
    step_t: f32,
    hold: f32,
    playing: bool,
    finished: bool,

    // narration
    audio: Option<Audio>,
    audio_bytes: HashMap<(u64, usize), Vec<u8>>,
    audio_pending: HashSet<(u64, usize)>,
    audio_failed: HashSet<(u64, usize)>,
    audio_started: Option<(u64, usize)>,
    audio_wait: f32,

    // chat
    chat: Vec<ChatMsg>,
    chat_input: String,
    chat_req: Option<u64>,
    whole_document: bool,
    chat_cancel: Arc<AtomicBool>,
    lesson_cancel: Arc<AtomicBool>,
    /// Focus and "continue" flag of the last lesson request, for Retry.
    last_lesson: Option<(String, bool)>,
    lesson_failed: bool,
    /// "Page text" window: the page being shown and its editable text.
    text_view: Option<(usize, String)>,
    rereading: bool,

    // feedback
    error: Option<String>,
    toast: Option<(String, Instant)>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, startup: Vec<std::path::PathBuf>) -> Self {
        install_fonts(&cc.egui_ctx);
        let cfg = Config::load();
        let (tx, rx) = channel();
        let notifier = Notifier::new(tx.clone(), cc.egui_ctx.clone());
        let show_settings = !cfg.is_ready() && startup.is_empty();
        let mut app = Self {
            draft: cfg.clone(),
            cfg,
            show_settings,
            models: vec![],
            models_req: None,
            model_filter: String::new(),
            model_test_req: None,
            model_status: None,
            tools_req: None,
            tool_status: vec![],
            rx,
            notifier,
            next_id: 1,
            doc: None,
            doc_id: 0,
            loading: false,
            page: 0,
            pages: HashMap::new(),
            rendering: HashSet::new(),
            crop: None,
            drag_from: None,
            zoom: 1.0,
            ocr: None,
            board: Board::default(),
            lesson: None,
            lesson_id: 0,
            lesson_req: None,
            lesson_continue_req: None,
            lesson_stream: String::new(),
            focus: String::new(),
            step: 0,
            step_t: 0.0,
            hold: 0.0,
            playing: false,
            finished: false,
            audio: Audio::new(),
            audio_bytes: HashMap::new(),
            audio_pending: HashSet::new(),
            audio_failed: HashSet::new(),
            audio_started: None,
            audio_wait: 0.0,
            chat: vec![],
            chat_input: String::new(),
            chat_req: None,
            whole_document: false,
            chat_cancel: Arc::default(),
            lesson_cancel: Arc::default(),
            last_lesson: None,
            lesson_failed: false,
            text_view: None,
            rereading: false,
            error: None,
            toast: None,
        };
        // Command-line arguments: *.json = saved lesson, anything else = document(s).
        let (lessons, docs): (Vec<_>, Vec<_>) = startup
            .into_iter()
            .partition(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")));
        for l in lessons {
            app.load_lesson_file(&l);
        }
        app.open_paths(docs);
        app
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn say(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    // ------------------------------------------------------------------ documents

    fn open_dialog(&mut self) {
        let files = rfd::FileDialog::new()
            .set_title("Open a PDF or images")
            .add_filter("PDF or images", &["pdf", "png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff"])
            .pick_files();
        if let Some(f) = files {
            self.open_paths(f);
        }
    }

    fn open_paths(&mut self, paths: Vec<std::path::PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if let Some(o) = &self.ocr {
            o.cancel.store(true, Ordering::Relaxed);
        }
        self.ocr = None;
        self.loading = true;
        self.error = None;
        self.doc_id = self.id();
        tutor::spawn_load(&self.notifier, self.cfg.clone(), self.doc_id, paths);
    }

    fn ensure_page(&mut self, i: usize) {
        let Some(doc) = &self.doc else { return };
        if i >= doc.page_count() || self.pages.contains_key(&i) || self.rendering.contains(&i) {
            return;
        }
        self.rendering.insert(i);
        tutor::spawn_render(&self.notifier, self.doc_id, doc.source(), i);
    }

    fn goto_page(&mut self, i: usize) {
        let Some(doc) = &self.doc else { return };
        let i = i.min(doc.page_count().saturating_sub(1));
        if i != self.page {
            self.page = i;
            self.crop = None;
        }
    }

    fn install_page(&mut self, ctx: &egui::Context, page: usize, r: Rendered) {
        let img = match image::load_from_memory(&r.png) {
            Ok(i) => i.to_rgba8(),
            Err(e) => {
                self.error = Some(format!("Could not decode page {}: {e}", page + 1));
                return;
            }
        };
        let size = [img.width() as usize, img.height() as usize];
        let tex = ctx.load_texture(
            format!("page{}-{}", self.doc_id, page),
            egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()),
            egui::TextureOptions::LINEAR,
        );
        self.pages.insert(page, PageView { tex });
        // Keep memory bounded.
        while self.pages.len() > 10 {
            let cur = self.page;
            if let Some(&far) = self.pages.keys().max_by_key(|&&k| k.abs_diff(cur)) {
                self.pages.remove(&far);
            }
        }
    }

    // ------------------------------------------------------------------ events

    fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Event::Loaded { id, result } => {
                    if id != self.doc_id {
                        continue;
                    }
                    self.loading = false;
                    match result {
                        Ok(doc) => {
                            let scanned = doc.scanned.iter().filter(|s| **s).count();
                            let msg = format!(
                                "Opened {} — {} page(s){}{}",
                                doc.name,
                                doc.page_count(),
                                if scanned > 0 { format!(", {scanned} scanned") } else { String::new() },
                                if doc.truncated { " (truncated to the page limit)" } else { "" }
                            );
                            self.doc = Some(doc);
                            self.page = 0;
                            self.pages.clear();
                            self.rendering.clear();
                            self.crop = None;
                            self.stop_chat();
                            self.stop_lesson();
                            self.chat.clear();
                            self.text_view = None;
                            self.rereading = false;
                            self.say(msg);
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                Event::PageRendered { doc, page, result } => {
                    if doc != self.doc_id {
                        continue;
                    }
                    self.rendering.remove(&page);
                    match result {
                        Ok(r) => self.install_page(ctx, page, r),
                        Err(e) => self.error = Some(e),
                    }
                }
                Event::LessonProgress { req, delta } => {
                    if self.lesson_req == Some(req) {
                        self.lesson_stream.push_str(&delta);
                    }
                }
                Event::Lesson { req, result } => {
                    if self.lesson_req != Some(req) {
                        continue;
                    }
                    self.lesson_req = None;
                    self.lesson_stream.clear();
                    let continuing = self.lesson_continue_req == Some(req);
                    self.lesson_continue_req = None;
                    match result {
                        Ok(p) => {
                            if !p.warnings.is_empty() {
                                let summary = p.warnings.iter().take(4).cloned().collect::<Vec<_>>().join("; ");
                                self.say(format!("Lesson loaded with {} warning(s): {}", p.warnings.len(), summary));
                            } else if p.skipped_ops > 0 {
                                self.say(format!("{} drawing instruction(s) were skipped", p.skipped_ops));
                            }
                            if continuing {
                                let first_new_step = self.lesson.as_ref().map_or(0, Lesson::step_count);
                                self.start_lesson_at(p.lesson, first_new_step);
                            } else {
                                self.start_lesson(p.lesson);
                            }
                            self.autosave();
                        }
                        Err(e) => {
                            self.lesson_failed = true;
                            self.error = Some(format!("Could not make a lesson: {e}"));
                        }
                    }
                }
                Event::ToolsChecked { req, result } => {
                    if self.tools_req != Some(req) { continue; }
                    self.tools_req = None;
                    self.tool_status = result;
                    let failed = self.tool_status.iter().filter(|s| !s.ok).count();
                    self.say(if failed == 0 { "All document tools are available".into() } else { format!("{} document tool check(s) need attention", failed) });
                }
                Event::ChatDelta { req, delta } => {
                    if self.chat_req == Some(req) {
                        if let Some(m) = self.chat.iter_mut().rev().find(|m| !m.user) {
                            m.text.push_str(&delta);
                        }
                    }
                }
                Event::Chat { req, result } => {
                    if self.chat_req != Some(req) { continue; }
                    self.chat_req = None;
                    if let Err(e) = result {
                        if let Some(m) = self.chat.iter_mut().rev().find(|m| !m.user) {
                            m.failed = true;
                            if m.text.is_empty() { m.text = format!("⚠ {e}"); }
                            else { m.text.push_str(&format!("\n\n⚠ Stream ended: {e}")); }
                        }
                    }
                }
                Event::Ocr { doc, page, result } => {
                    if doc != self.doc_id {
                        continue;
                    }
                    match result {
                        Ok(t) => {
                            if let Some(d) = &mut self.doc {
                                if page < d.ocr.len() {
                                    d.ocr[page] = Some(t);
                                }
                            }
                            if let Some(o) = &mut self.ocr {
                                o.done += 1;
                            }
                        }
                        Err(e) => self.error = Some(format!("Transcription stopped: {e}")),
                    }
                }
                Event::PageText { doc, page, result } => {
                    if doc != self.doc_id {
                        continue;
                    }
                    self.rereading = false;
                    match result {
                        Ok(t) => {
                            if let Some((p, shown)) = &mut self.text_view {
                                if *p == page {
                                    *shown = t.clone();
                                }
                            }
                            self.set_page_text(page, t);
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                Event::OcrDone { doc } => {
                    if doc == self.doc_id {
                        self.ocr = None;
                    }
                }
                Event::Models { req, result } => {
                    if self.models_req != Some(req) {
                        continue;
                    }
                    self.models_req = None;
                    match result {
                        Ok(m) => {
                            self.model_status = Some((true, format!("Found {} model(s) — pick one below", m.len())));
                            self.models = m;
                        }
                        Err(e) => {
                            self.models.clear();
                            self.model_status = Some((false, e));
                        }
                    }
                }
                Event::ModelTest { req, result } => {
                    if self.model_test_req != Some(req) {
                        continue;
                    }
                    self.model_test_req = None;
                    self.model_status = Some(match result {
                        Ok(r) => (true, format!("Model works — it replied: {r}")),
                        Err(e) => (false, e),
                    });
                }
                Event::Audio { lesson, step, result } => {
                    self.audio_pending.remove(&(lesson, step));
                    match result {
                        Ok(b) => {
                            self.audio_bytes.insert((lesson, step), b);
                        }
                        Err(e) => {
                            self.audio_failed.insert((lesson, step));
                            if self.audio_failed.len() == 1 {
                                self.error = Some(format!("Narration unavailable: {e}"));
                            }
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------ lesson playback

    fn start_lesson(&mut self, l: Lesson) {
        self.start_lesson_at(l, 0);
    }

    fn start_lesson_at(&mut self, l: Lesson, start_step: usize) {
        if let Some(a) = &self.audio { a.stop(); }
        self.lesson_id = self.id();
        self.audio_bytes.clear();
        self.audio_pending.clear();
        self.audio_failed.clear();
        self.lesson = Some(l);
        self.finished = false;
        self.playing = true;
        self.begin_step(start_step);
    }

    fn tts_on(&self) -> bool {
        self.cfg.tts_enabled && self.audio.is_some() && self.cfg.is_ready()
    }

    fn request_audio(&mut self, step: usize) {
        if !self.tts_on() {
            return;
        }
        let key = (self.lesson_id, step);
        if self.audio_bytes.contains_key(&key) || self.audio_pending.contains(&key) || self.audio_failed.contains(&key) {
            return;
        }
        let Some(text) = self
            .lesson
            .as_ref()
            .map(|l| l.narration(step).trim().to_string())
            .filter(|t| !t.is_empty())
        else {
            return;
        };
        self.audio_pending.insert(key);
        tutor::spawn_tts(&self.notifier, self.cfg.clone(), self.lesson_id, step, text);
    }

    fn begin_step(&mut self, i: usize) {
        let Some(n) = self.lesson.as_ref().map(|l| l.steps.len()) else { return };
        self.step = i.min(n.saturating_sub(1));
        self.step_t = 0.0;
        self.hold = 0.0;
        self.audio_wait = 0.0;
        self.audio_started = None;
        if let Some(a) = &self.audio {
            a.stop();
        }
        for k in 0..3 {
            if self.step + k < n {
                self.request_audio(self.step + k);
            }
        }
    }

    fn advance(&mut self, ctx: &egui::Context) {
        let Some(l) = &self.lesson else { return };
        let n = l.step_count();
        let dur = l.duration(self.step);
        let key = (self.lesson_id, self.step);
        let dt = ctx.input(|i| i.stable_dt).min(0.1);

        // Start narration for this step as soon as the audio is available.
        if self.playing && self.audio_started != Some(key) {
            if let (Some(bytes), Some(a)) = (self.audio_bytes.get(&key), &self.audio) {
                if self.cfg.tts_enabled {
                    if let Err(e) = a.play(bytes.clone()) {
                        self.error = Some(format!("Audio playback failed: {e}"));
                    }
                    self.audio_started = Some(key);
                }
            }
        }
        if !self.playing {
            return;
        }
        ctx.request_repaint();

        if self.step_t < dur {
            self.step_t += dt * self.cfg.board_speed;
            return;
        }
        // Drawing is done; let the narration finish.
        let speaking = self.audio.as_ref().is_some_and(|a| a.is_playing());
        let awaiting_audio = self.tts_on() && self.audio_pending.contains(&key) && self.audio_wait < 12.0;
        if awaiting_audio {
            self.audio_wait += dt;
        }
        if speaking || awaiting_audio {
            return;
        }
        self.hold += dt * self.cfg.board_speed;
        if self.hold >= 0.8 {
            if self.step + 1 < n {
                let next = self.step + 1;
                self.begin_step(next);
            } else {
                self.playing = false;
                self.finished = true;
            }
        }
    }

    fn toggle_play(&mut self) {
        if self.lesson.is_none() {
            return;
        }
        if self.finished {
            self.finished = false;
            self.playing = true;
            self.begin_step(0);
            return;
        }
        self.playing = !self.playing;
        if let Some(a) = &self.audio {
            a.pause(!self.playing);
        }
    }

    // ------------------------------------------------------------------ AI requests

    fn page_ref(&self, page: usize, crop: Option<CropRect>) -> Option<PageRef> {
        let doc = self.doc.as_ref()?;
        Some(PageRef { doc: self.doc_id, src: doc.source(), page, crop, known: doc.page_text(page).map(str::to_string) })
    }

    fn set_page_text(&mut self, page: usize, text: String) {
        if let Some(d) = &mut self.doc {
            if page < d.ocr.len() {
                d.texts[page].clear();
                d.ocr[page] = Some(text);
            }
        }
    }

    fn teach(&mut self, focus: String) {
        self.request_lesson(focus, false);
    }

    fn continue_lesson(&mut self, focus: String) {
        self.request_lesson(focus, true);
    }

    fn request_lesson(&mut self, focus: String, continuing: bool) {
        if !self.cfg.is_ready() {
            self.show_settings = true;
            return;
        }
        if self.lesson_req.is_some() {
            return;
        }
        // Earlier work is never replaced: a new lesson is added in its own area.
        let existing = self.lesson.clone();
        let new_area = !continuing && existing.is_some();
        let skip = self.chat.len().saturating_sub(8);
        let mut chat: String = self.chat.iter().skip(skip)
            .map(|m| format!("{}: {}\n", if m.user { "Student" } else { "Tutor" }, m.text.chars().take(300).collect::<String>()))
            .collect();
        if let Some([l, t, r, b]) = self.board.ink_bounds() {
            chat.push_str(&format!("The student's handwritten notes also occupy canvas x {l:.0} to {r:.0}, y {t:.0} to {b:.0}. Do not place anything there.\n"));
        }
        let (Some(page), Some(doc)) = (self.page_ref(self.page, self.crop), &self.doc) else {
            self.error = Some("Open a document first.".into());
            return;
        };
        if continuing && existing.is_none() {
            self.error = Some("Create or load a lesson before continuing.".into());
            return;
        }
        let doc_name = doc.name.clone();
        let id = self.id();
        self.lesson_req = Some(id);
        self.lesson_continue_req = existing.is_some().then_some(id);
        self.lesson_cancel = Arc::default();
        self.last_lesson = Some((focus.clone(), continuing));
        self.lesson_failed = false;
        self.lesson_stream.clear();
        self.error = None;
        if continuing {
            self.playing = false;
        }
        let r = LessonRequest { req: id, page, focus, doc_name, existing, new_area, chat, cancel: self.lesson_cancel.clone() };
        tutor::spawn_lesson(&self.notifier, self.cfg.clone(), r);
    }

    fn stop_lesson(&mut self) {
        self.lesson_cancel.store(true, Ordering::Relaxed);
        self.lesson_req = None;
        self.lesson_continue_req = None;
        self.lesson_stream.clear();
    }

    fn stop_chat(&mut self) {
        self.chat_cancel.store(true, Ordering::Relaxed);
        if self.chat_req.take().is_some() {
            if let Some(m) = self.chat.iter_mut().rev().find(|m| !m.user) {
                m.failed = true;
                m.text.push_str(if m.text.is_empty() { "⚠ Stopped" } else { "\n\n⚠ Stopped" });
            }
        }
    }

    fn ask(&mut self) {
        let q = self.chat_input.trim().to_string();
        if q.is_empty() {
            return;
        }
        if self.send_question(q) {
            self.chat_input.clear();
        }
    }

    /// Returns false if nothing was sent.
    fn send_question(&mut self, q: String) -> bool {
        if self.chat_req.is_some() {
            return false;
        }
        if !self.cfg.is_ready() {
            self.show_settings = true;
            return false;
        }
        let (Some(page), Some(doc)) = (self.page_ref(self.page, self.crop), &self.doc) else {
            self.error = Some("Open a document first.".into());
            return false;
        };
        let cur = self.page;
        // Keep complete, successful exchanges; in page mode, only those about this page.
        let history: Vec<(bool, String)> = self
            .chat
            .chunks(2)
            .filter(|t| t.len() == 2 && !t[1].failed && (self.whole_document || t[0].page == cur))
            .flatten()
            .map(|m| (m.user, m.text.clone()))
            .collect();
        let doc_context = self.whole_document.then(|| doc.context_text(cur, 60_000));
        let doc_name = doc.name.clone();
        self.chat.push(ChatMsg { user: true, text: q.clone(), page: cur, failed: false });
        self.chat.push(ChatMsg { user: false, text: String::new(), page: cur, failed: false });
        let id = self.id();
        self.chat_req = Some(id);
        self.chat_cancel = Arc::default();
        let covered = self.lesson.as_ref().map_or(String::new(), |l| {
            let steps: String = l.steps.iter().enumerate().map(|(i, s)| format!("{}. {}\n", i + 1, s.narration.chars().take(100).collect::<String>())).collect();
            format!("\n\n--- ALREADY TAUGHT ON THE WHITEBOARD ({}) ---\n{steps}", l.title)
        });
        let r = ChatRequest { req: id, covered, doc_name, doc_context, history, question: q, page, cancel: self.chat_cancel.clone() };
        tutor::spawn_chat(&self.notifier, self.cfg.clone(), r);
        true
    }

    fn export_chat(&mut self) {
        let mut out = String::new();
        for m in &self.chat {
            let who = if m.user { "You" } else { "Tutor" };
            out.push_str(&format!("## {who} (p. {})\n\n{}\n\n", m.page + 1, m.text));
        }
        if let Some(p) = rfd::FileDialog::new().set_file_name("chat.md").add_filter("Markdown", &["md"]).save_file() {
            match std::fs::write(&p, out) {
                Ok(()) => self.say(format!("Saved {}", p.display())),
                Err(e) => self.error = Some(format!("Save failed: {e}")),
            }
        }
    }

    fn text_window(&mut self, ctx: &egui::Context) {
        let Some((page, mut text)) = self.text_view.take() else { return };
        let mut open = true;
        let mut save = false;
        let mut reread = false;
        egui::Window::new(format!("📄 Text of page {}", page + 1)).id(egui::Id::new("page_text")).open(&mut open).default_width(520.0).show(ctx, |ui| {
            ui.label(RichText::new("This text is what the AI receives. Fix any OCR mistakes, then save.").small().weak());
            egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                ui.add(egui::TextEdit::multiline(&mut text).desired_width(f32::INFINITY).desired_rows(16));
            });
            ui.horizontal(|ui| {
                save = ui.button("Save").clicked();
                reread = ui.add_enabled(!self.rereading, egui::Button::new("Read again with OCR")).clicked();
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(text.clone());
                }
                if self.rereading {
                    ui.spinner();
                }
            });
        });
        if save {
            self.set_page_text(page, text.clone());
            self.say(format!("Saved the text of page {}", page + 1));
        }
        if reread {
            if let Some(p) = self.page_ref(page, None) {
                self.rereading = true;
                tutor::spawn_reread(&self.notifier, self.cfg.clone(), p);
            }
        }
        if open {
            self.text_view = Some((page, text));
        }
    }

    fn start_ocr(&mut self) {
        let Some(doc) = &self.doc else { return };
        let mut pages = doc.scanned_pages_without_ocr();
        if pages.is_empty() {
            return;
        }
        let cur = self.page;
        pages.sort_by_key(|&p| p.abs_diff(cur));
        let cancel = Arc::new(AtomicBool::new(false));
        self.ocr = Some(Ocr { total: pages.len(), done: 0, cancel: cancel.clone() });
        tutor::spawn_ocr(&self.notifier, self.cfg.clone(), self.doc_id, doc.source(), pages, cancel);
    }

    // ------------------------------------------------------------------ UI pieces

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("🎓 Whiteboard Tutor");
                ui.separator();
                if ui.button("📂 Open…").on_hover_text("Open a PDF (text or scanned) or images — you can also drop files here").clicked() {
                    self.open_dialog();
                }
                ui.menu_button("Lesson", |ui| {
                    if ui.add_enabled(self.lesson.is_some(), egui::Button::new("Save lesson…")).clicked() {
                        self.save_lesson();
                        ui.close();
                    }
                    if ui.button("Load saved lesson…").clicked() {
                        self.load_lesson();
                        ui.close();
                    }
                    if ui.add_enabled(self.lesson.is_some(), egui::Button::new("Export drawing (SVG)…")).clicked() {
                        self.export_svg();
                        ui.close();
                    }
                });
                ui.menu_button("Insert shape", |ui| {
                    for &(group, kinds) in crate::extras::SHAPES {
                        ui.menu_button(group, |ui| {
                            for kind in kinds.split_whitespace() {
                                if ui.button(kind.replace('_', " ")).clicked() {
                                    self.insert_shape(kind);
                                    ui.close();
                                }
                            }
                        });
                    }
                });
                ui.menu_button("My notes", |ui| {
                    let has = self.board.has_notes();
                    if ui.add_enabled(has, egui::Button::new("Save my notes…")).clicked() {
                        self.save_notes();
                        ui.close();
                    }
                    if ui.button("Load notes…").clicked() {
                        self.load_notes();
                        ui.close();
                    }
                    if ui.add_enabled(has, egui::Button::new("Export my notes (SVG)…")).clicked() {
                        self.export_notes_svg();
                        ui.close();
                    }
                });
                if let Some(d) = &self.doc {
                    ui.label(RichText::new(&d.name).strong());
                }
                if self.loading {
                    ui.spinner();
                    ui.label("Reading document…");
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("⚙ Settings").clicked() {
                        self.draft = self.cfg.clone();
                        self.show_settings = true;
                    }
                    if let Some((t, at)) = &self.toast {
                        if at.elapsed().as_secs() < 8 {
                            ui.label(RichText::new(t).weak());
                        }
                    }
                });
            });
            if let Some(e) = self.error.clone() {
                egui::Frame::new()
                    .fill(Color32::from_rgb(120, 30, 30))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(format!("⚠ {e}")).color(Color32::WHITE));
                            if self.lesson_failed && e.starts_with("Could not make a lesson") && ui.small_button("↻ Retry").clicked() {
                                if let Some((focus, continuing)) = self.last_lesson.clone() {
                                    self.request_lesson(focus, continuing);
                                }
                            }
                            if ui.small_button("✖").clicked() {
                                self.error = None;
                            }
                        });
                    });
            }
        });
    }

    fn doc_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("doc").default_size(360.0).min_size(260.0).resizable(true).show(ui, |ui| {
            let Some(doc) = &self.doc else {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("📄").size(48.0));
                    ui.label("No document yet");
                    ui.label(RichText::new("Open or drop a PDF, a scanned PDF, or photos of a worksheet.").weak());
                    if ui.button("📂 Open…").clicked() {
                        self.open_dialog();
                    }
                });
                return;
            };
            let count = doc.page_count();
            let scanned = doc.scanned.get(self.page).copied().unwrap_or(false);
            let has_text = doc.page_text(self.page).is_some();
            let missing = doc.scanned_pages_without_ocr().len();

            let mut goto = None;
            let mut show_text = false;
            ui.horizontal(|ui| {
                if ui.add_enabled(self.page > 0, egui::Button::new("◀")).clicked() {
                    goto = Some(self.page - 1);
                }
                let mut p = self.page + 1;
                if ui.add(egui::DragValue::new(&mut p).range(1..=count).speed(0.2)).changed() {
                    goto = Some(p - 1);
                }
                ui.label(format!("/ {count}"));
                if ui.add_enabled(self.page + 1 < count, egui::Button::new("▶")).clicked() {
                    goto = Some(self.page + 1);
                }
                ui.separator();
                ui.add(egui::Slider::new(&mut self.zoom, 0.5..=3.0).show_value(false)).on_hover_text("Zoom");
                if scanned {
                    let tag = if has_text { "scan · transcribed" } else { "scan" };
                    ui.label(RichText::new(tag).small().color(Color32::from_rgb(230, 150, 40)));
                }
            });
            if ui.button("📄 Page text").on_hover_text("See and correct what the AI will read").clicked() {
                show_text = true;
            }
            if show_text {
                let text = doc.page_text(self.page).unwrap_or_default().to_string();
                self.text_view = Some((self.page, text));
            }
            if let Some(g) = goto {
                self.goto_page(g);
            }

            if let Some(o) = &self.ocr {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Running OCR on scans… {}/{}", o.done, o.total));
                    if ui.small_button("Cancel").clicked() {
                        o.cancel.store(true, Ordering::Relaxed);
                    }
                });
            } else if missing > 0 {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("{missing} scanned page(s) have no text.")).small());
                    if ui
                        .small_button("Run local OCR")
                        .on_hover_text("Extract page text locally with Tesseract so chat can search and cite these pages")
                        .clicked()
                    {
                        self.start_ocr();
                    }
                });
            }
            if self.crop.is_some() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("▭ Region selected — Teach/Ask will use only this area").small());
                    if ui.small_button("Clear").clicked() {
                        self.crop = None;
                    }
                });
            } else {
                ui.label(RichText::new("Tip: drag on the page to select one problem.").small().weak());
            }
            ui.separator();
            ui.heading("🎓 Teach a lesson");
            ui.add(egui::TextEdit::singleline(&mut self.focus).desired_width(f32::INFINITY)
                .hint_text("Optional focus: solve question 3, explain the diagram…"));
            let busy = self.lesson_req.is_some();
            let mut teach_now = false;
            let mut continue_now = false;
            let mut teach_page_now = false;
            let mut stop_now = false;
            ui.horizontal_wrapped(|ui| {
                if busy {
                    ui.spinner();
                    ui.label("Making the lesson…");
                    stop_now = ui.button("⏹ Stop").clicked();
                } else {
                    teach_page_now = ui.add_enabled(self.doc.is_some(), egui::Button::new("✨ Teach me this page")).clicked();
                    teach_now = ui.add_enabled(self.doc.is_some(), egui::Button::new("🎓 Teach lesson")).clicked();
                    continue_now = ui.add_enabled(self.doc.is_some() && self.lesson.is_some(), egui::Button::new("Continue lesson")).clicked();
                }
            });
            if busy && !self.lesson_stream.is_empty() {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.label(RichText::new("Live AI response").small().strong());
                    egui::ScrollArea::vertical().max_height(110.0).stick_to_bottom(true).show(ui, |ui| {
                        ui.label(egui::RichText::new(&self.lesson_stream).monospace().small());
                    });
                });
            }
            self.page_view(ui);
            if stop_now { self.stop_lesson(); }
            if teach_page_now { self.teach("Teach me this entire page from the basics. Explain the key ideas, diagrams, and worked examples step by step, checking understanding as you go.".into()); }
            let (mut save, mut load, mut fresh, mut restore) = (false, false, false, false);
            ui.horizontal_wrapped(|ui| {
                save = ui.add_enabled(self.lesson.is_some(), egui::Button::new("💾 Save")).clicked();
                load = ui.button("📂 Load").clicked();
                restore = ui.add_enabled(self.lesson_req.is_none(), egui::Button::new("Restore last"))
                    .on_hover_text("Open the automatically saved copy of your latest lesson").clicked();
                fresh = ui.add_enabled(self.lesson.is_some() && self.lesson_req.is_none(), egui::Button::new("New board"))
                    .on_hover_text("Remove the lesson from the board. Save it first to keep it.").clicked();
            });
            if save { self.save_lesson(); }
            if load { self.load_lesson(); }
            if restore {
                match Self::autosave_path().filter(|p| p.exists()) {
                    Some(p) => self.load_lesson_file(&p),
                    None => self.error = Some("No auto-saved lesson yet.".into()),
                }
            }
            if fresh {
                if let Some(a) = &self.audio { a.stop(); }
                self.lesson = None;
                self.playing = false;
                self.step = 0;
            }
            let (mut quiz, mut simpler, mut practice, mut sheet, mut jump) = (false, false, false, false, None);
            if let Some(l) = &self.lesson {
                ui.horizontal_wrapped(|ui| {
                    quiz = ui.button("❓ Quiz this lesson").clicked();
                    simpler = ui.button("Explain simpler").clicked();
                    practice = ui.button("Practice problem").clicked();
                    sheet = ui.button("Formula sheet").clicked();
                });
                ui.collapsing("Lesson outline", |ui| {
                    egui::ScrollArea::vertical().id_salt("outline").max_height(160.0).show(ui, |ui| {
                        for i in 0..l.steps.len() {
                            let short: String = l.narration(i).chars().take(48).collect();
                            if ui.selectable_label(i == self.step, format!("{}. {short}…", i + 1)).clicked() {
                                jump = Some(i);
                            }
                        }
                    });
                });
            }
            if quiz {
                self.send_question("Quiz me with 5 questions on what the whiteboard lesson covered. Ask one at a time and wait for my answer.".into());
            }
            if simpler {
                self.continue_lesson("Explain the last idea again more simply, with an everyday example.".into());
            }
            if practice {
                self.continue_lesson("Give me one new practice problem like those covered. Show only the problem and a hint, not the answer.".into());
            }
            if sheet {
                self.send_question("Make a short revision sheet of the key formulas, definitions and units from the whiteboard lesson.".into());
            }
            if let Some(i) = jump {
                self.finished = false;
                self.begin_step(i);
            }
            if teach_now { let f = self.focus.clone(); self.teach(f); }
            if continue_now { let f = self.focus.clone(); self.continue_lesson(f); }
        });
    }

    fn page_view(&mut self, ui: &mut egui::Ui) {
        let page = self.page;
        self.ensure_page(page);
        self.ensure_page(page + 1);
        let Some(pv) = self.pages.get(&page) else {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.label("Rendering page…");
            });
            return;
        };
        let tex = pv.tex.clone();
        let res = tex.resolution_vec2();
        let aspect = res.y / res.x;
        let w = (ui.available_width() - 14.0).max(100.0) * self.zoom;
        let size = Vec2::new(w, w * aspect);
        let mut new_crop = None;
        let mut drag_from = self.drag_from;
        let crop = self.crop;
        egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
            ui.painter().image(tex.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            ui.painter().rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0, Color32::from_gray(120)), StrokeKind::Outside);
            let norm = |p: egui::Pos2| {
                (((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0), ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0))
            };
            if resp.drag_started() {
                drag_from = resp.interact_pointer_pos().map(norm);
            }
            if resp.dragged() {
                if let (Some(a), Some(p)) = (drag_from, resp.interact_pointer_pos()) {
                    let b = norm(p);
                    new_crop = Some(Some(CropRect { x0: a.0, y0: a.1, x1: b.0, y1: b.1 }));
                }
            }
            if resp.drag_stopped() {
                drag_from = None;
                if let Some(Some(c)) = &new_crop {
                    if (c.x1 - c.x0).abs() < 0.01 || (c.y1 - c.y0).abs() < 0.01 {
                        new_crop = Some(None);
                    }
                }
            }
            if resp.clicked() {
                new_crop = Some(None);
            }
            let shown = match &new_crop {
                Some(c) => *c,
                None => crop,
            };
            if let Some(c) = shown {
                let r = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + c.x0.min(c.x1) * rect.width(), rect.top() + c.y0.min(c.y1) * rect.height()),
                    egui::pos2(rect.left() + c.x0.max(c.x1) * rect.width(), rect.top() + c.y0.max(c.y1) * rect.height()),
                );
                ui.painter().rect_filled(r, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(60, 120, 255, 40));
                ui.painter().rect_stroke(r, CornerRadius::ZERO, Stroke::new(2.0, Color32::from_rgb(60, 120, 255)), StrokeKind::Inside);
            }
        });
        self.drag_from = drag_from;
        if let Some(c) = new_crop {
            self.crop = c;
        }
    }

    fn chat_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::right("chat").default_size(340.0).min_size(260.0).resizable(true).show(ui, |ui| {
            ui.heading("💬 Chat");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.whole_document, false, format!("This page (p. {})", self.page + 1));
                ui.selectable_value(&mut self.whole_document, true, "Whole document");
            });
            let mut quick: Option<&str> = None;
            ui.add_enabled_ui(self.doc.is_some() && self.chat_req.is_none(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (label, question) in QUICK {
                        if ui.small_button(label).clicked() {
                            quick = Some(question);
                        }
                    }
                });
            });
            if self.crop.is_some() {
                ui.label(RichText::new("▭ Using the selected region").small());
            }
            ui.separator();

            let input_h = 118.0;
            let avail = ui.available_height() - input_h;
            let mut teach_from: Option<usize> = None;
            egui::ScrollArea::vertical().max_height(avail.max(80.0)).auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
                if self.chat.is_empty() {
                    ui.label(
                        RichText::new("Ask about the page you are reading, or switch to Whole document. The AI reads extracted text, not pictures.")
                            .weak(),
                    );
                }
                for (i, m) in self.chat.iter().enumerate() {
                    let (fill, who) = if m.user {
                        (ui.visuals().selection.bg_fill.gamma_multiply(0.35), "You")
                    } else {
                        (ui.visuals().faint_bg_color, "Tutor")
                    };
                    egui::Frame::new().fill(fill).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(8)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(format!("{who} · p. {}", m.page + 1)).small().strong());
                        ui.label(clean_markdown(&m.text));
                        if !m.user && !m.failed && !m.text.is_empty() {
                            ui.horizontal(|ui| {
                                if ui.small_button("📝 Show on whiteboard").clicked() {
                                    teach_from = Some(i);
                                }
                                if ui.small_button("Copy").clicked() {
                                    ui.ctx().copy_text(m.text.clone());
                                }
                            });
                        }
                    });
                    ui.add_space(4.0);
                }
                if self.chat_req.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(if self.chat.last().is_some_and(|m| !m.user && !m.text.is_empty()) { "Receiving live response…" } else { "Connecting to AI…" });
                    });
                }
            });
            if let Some(i) = teach_from {
                // Teach from the page the answer was about.
                self.goto_page(self.chat[i].page);
                let q = self.chat[..i].iter().rev().find(|m| m.user).map(|m| m.text.clone()).unwrap_or_default();
                let a: String = self.chat[i].text.chars().take(1500).collect();
                self.teach(format!("Teach this on the whiteboard. Question: {q}\n\nAnswer to base it on:\n{a}"));
            }

            ui.separator();
            let te = ui.add(
                egui::TextEdit::multiline(&mut self.chat_input)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY)
                    .hint_text("Ask a question…  (Enter to send, Shift+Enter for a new line)"),
            );
            let enter = te.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
            if enter {
                // Remove the newline the editor just inserted.
                while self.chat_input.ends_with('\n') {
                    self.chat_input.pop();
                }
            }
            let mut export = false;
            ui.horizontal(|ui| {
                if ui.add_enabled(!self.chat.is_empty(), egui::Button::new("New chat")).clicked() {
                    self.stop_chat();
                    self.chat.clear();
                }
                export = ui.add_enabled(!self.chat.is_empty(), egui::Button::new("Export…")).clicked();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.chat_req.is_some() {
                        if ui.button("⏹ Stop").clicked() {
                            self.stop_chat();
                        }
                    } else {
                        let can = !self.chat_input.trim().is_empty() && self.doc.is_some();
                        if ui.add_enabled(can, egui::Button::new("Send ➤")).clicked() || (enter && can) {
                            self.ask();
                        }
                    }
                });
            });
            if export {
                self.export_chat();
            }
            if let Some(q) = quick {
                self.send_question(q.to_string());
            }
        });
    }

    fn center(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::default().show(ui, |ui| {
            self.board.toolbar(ui);
            ui.add_space(2.0);

            // Reserve space below the board for controls and caption.
            let below = 150.0;
            let board_h = (ui.available_height() - below).max(160.0);
            let step = self.step;
            let t = self.step_t;
            let playing = self.playing;
            ui.allocate_ui(Vec2::new(ui.available_width(), board_h), |ui| {
                self.board.show(ui, self.lesson.as_ref(), step, t, playing);
            });

            // Narration caption.
            if let Some(l) = &self.lesson {
                let s = &l.steps[self.step];
                egui::Frame::new()
                    .fill(ui.visuals().faint_bg_color)
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.set_min_height(62.0);
                        ui.label(RichText::new(format!("{}  ·  step {}/{}", l.title, self.step + 1, l.steps.len())).small().weak());
                        ui.label(RichText::new(&s.narration).size(16.0));
                    });
            } else {
                ui.add_space(4.0);
            }

            self.playback_controls(ui);
        });
    }

    fn playback_controls(&mut self, ui: &mut egui::Ui) {
        let n = self.lesson.as_ref().map_or(0, Lesson::step_count);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(n > 0, |ui| {
                if ui.button("⏮").on_hover_text("Previous step").clicked() && self.step > 0 {
                    let s = self.step - 1;
                    self.finished = false;
                    self.begin_step(s);
                }
                if ui.button("📋 Notes").on_hover_text("Copy this lesson's explanation as study notes").clicked() {
                    if let Some(l) = &self.lesson {
                        let mut notes = format!("# {}\n\n", l.title);
                        for i in 0..l.steps.len() {
                            notes.push_str(&format!("{}. {}\n", i + 1, l.narration(i)));
                        }
                        ui.ctx().copy_text(notes);
                    }
                }
                let label = if self.finished { "↻ Replay" } else if self.playing { "⏸ Pause" } else { "▶ Play" };
                if ui.button(label).on_hover_text("Space").clicked() {
                    self.toggle_play();
                }
                if ui.button("⏭").on_hover_text("Next step").clicked() && self.step + 1 < n {
                    let s = self.step + 1;
                    self.finished = false;
                    self.begin_step(s);
                }
                let mut s = self.step as f32;
                if n > 1
                    && ui
                        .add(egui::Slider::new(&mut s, 0.0..=(n - 1) as f32).step_by(1.0).show_value(false).trailing_fill(true))
                        .changed()
                {
                    self.finished = false;
                    self.begin_step(s as usize);
                }
            });
            ui.separator();
            ui.label("Speed");
            ui.add(egui::Slider::new(&mut self.cfg.board_speed, 0.5..=3.0).show_value(false).fixed_decimals(1));
            if self.audio.is_some() {
                if ui.selectable_label(self.cfg.tts_enabled, "🔊").on_hover_text("Narration on/off").clicked() {
                    self.cfg.tts_enabled = !self.cfg.tts_enabled;
                    if !self.cfg.tts_enabled {
                        if let Some(a) = &self.audio {
                            a.stop();
                        }
                    } else if self.lesson.is_some() {
                        let s = self.step;
                        self.request_audio(s);
                    }
                }
            }
            if !self.audio_pending.is_empty() {
                ui.spinner();
            }
        });
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        egui::Window::new("⚙ Settings").anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).open(&mut open).collapsible(false).resizable(false).default_width(460.0).show(ctx, |ui| {
            ui.collapsing("Document tools (Poppler / Tesseract)", |ui| {
                ui.horizontal(|ui| {
                    let checking = self.tools_req.is_some();
                    if ui.add_enabled(!checking, egui::Button::new(if checking { "Checking tools…" } else { "Check installed tools" })).clicked() {
                        let req = self.id();
                        self.tools_req = Some(req);
                        self.tool_status.clear();
                        tutor::spawn_tool_check(&self.notifier, self.draft.clone(), req);
                    }
                    if self.tool_status.is_empty() { ui.label("Check PDF rendering and OCR availability."); }
                });
                for status in &self.tool_status {
                    ui.horizontal(|ui| {
                        let (symbol, color) = if status.ok { ("✓", Color32::from_rgb(70, 170, 100)) } else { ("!", Color32::from_rgb(220, 150, 50)) };
                        ui.label(RichText::new(symbol).color(color).strong());
                        ui.label(RichText::new(status.name).strong());
                        ui.label(RichText::new(&status.detail).small().weak());
                    });
                }
            });
            ui.separator();
            egui::Grid::new("settings").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                ui.label("Presets");
                ui.horizontal(|ui| {
                    if ui.small_button("OpenAI").clicked() {
                        self.draft.base_url = "https://api.openai.com/v1".into();
                        self.draft.chat_model = "gpt-4o".into();
                        self.models.clear();
                    }
                    if ui.small_button("Ollama (local)").clicked() {
                        self.draft.base_url = "http://localhost:11434/v1".into();
                        self.draft.chat_model = "llama3.2".into();
                        self.draft.tts_enabled = false;
                        self.models.clear();
                    }
                    if ui.small_button("LM Studio").clicked() {
                        self.draft.base_url = "http://localhost:1234/v1".into();
                        self.models.clear();
                    }
                });
                ui.end_row();
                ui.label("Base URL");
                ui.add(egui::TextEdit::singleline(&mut self.draft.base_url).desired_width(300.0));
                ui.end_row();
                ui.label("API key");
                ui.add(egui::TextEdit::singleline(&mut self.draft.api_key).password(true).desired_width(300.0).hint_text("or set OPENAI_API_KEY"));
                ui.end_row();
                ui.label("Text chat model");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.draft.chat_model).desired_width(205.0));
                    let busy = self.models_req.is_some();
                    if ui.add_enabled(!busy, egui::Button::new(if busy { "Checking…" } else { "Check models" })).clicked() {
                        let req = self.id();
                        self.models_req = Some(req);
                        self.model_status = None;
                        tutor::spawn_list_models(&self.notifier, self.draft.clone(), req);
                    }
                });
                ui.end_row();
                if !self.models.is_empty() {
                    ui.label("Available models");
                    ui.vertical(|ui| {
                        egui::ComboBox::from_id_salt("model_pick")
                            .width(300.0)
                            .selected_text(if self.models.contains(&self.draft.chat_model) { self.draft.chat_model.clone() } else { "Select a model…".to_string() })
                            .show_ui(ui, |ui| {
                                ui.add(egui::TextEdit::singleline(&mut self.model_filter).hint_text("filter…").desired_width(280.0));
                                let f = self.model_filter.trim().to_ascii_lowercase();
                                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                                    for m in &self.models {
                                        if f.is_empty() || m.to_ascii_lowercase().contains(&f) {
                                            ui.selectable_value(&mut self.draft.chat_model, m.clone(), m);
                                        }
                                    }
                                });
                            });
                    });
                    ui.end_row();
                }
                ui.label("");
                ui.horizontal(|ui| {
                    let busy = self.model_test_req.is_some();
                    if ui.add_enabled(!busy && !self.draft.chat_model.trim().is_empty(), egui::Button::new(if busy { "Testing…" } else { "Test selected model" })).clicked() {
                        let req = self.id();
                        self.model_test_req = Some(req);
                        self.model_status = None;
                        tutor::spawn_test_model(&self.notifier, self.draft.clone(), req);
                    }
                    if let Some((ok, msg)) = &self.model_status {
                        let col = if *ok { Color32::from_rgb(60, 160, 80) } else { Color32::from_rgb(210, 70, 60) };
                        ui.label(RichText::new(msg).small().color(col));
                    }
                });
                ui.end_row();
                ui.label("");
                for (label, side) in [("New lessons go", &mut self.draft.lesson_side), ("Side notes go", &mut self.draft.notes_side)] {
                    egui::ComboBox::from_label(label).selected_text(side.clone()).show_ui(ui, |ui| {
                        for s in ["right", "below", "left", "above"] {
                            ui.selectable_value(side, s.to_string(), s);
                        }
                    });
                }
                ui.checkbox(&mut self.draft.web_search, "Allow web search when needed (sends a short query online)");
                if self.draft.web_search {
                    ui.add(egui::TextEdit::singleline(&mut self.draft.search_api_key).password(true).desired_width(300.0).hint_text("Tavily key (blank = Wikipedia only)"));
                }
                ui.checkbox(&mut self.draft.json_mode, "Request JSON mode for lessons (turn off if your server rejects it)");
                ui.end_row();
            });
            ui.separator();
            ui.label(RichText::new("Local document extraction (no vision model required)").strong());
            egui::Grid::new("ocr_settings").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                ui.label("Tesseract path");
                ui.add(egui::TextEdit::singleline(&mut self.draft.tesseract_path).desired_width(300.0).hint_text(r#"blank = use PATH; or C:\Program Files\Tesseract-OCR"#));
                ui.end_row();
                ui.label("Poppler bin folder");
                ui.add(egui::TextEdit::singleline(&mut self.draft.poppler_path).desired_width(300.0).hint_text(r#"blank = use PATH; e.g. C:\poppler\Library\bin"#));
                ui.end_row();
                ui.label("OCR languages");
                ui.add(egui::TextEdit::singleline(&mut self.draft.ocr_language).desired_width(300.0).hint_text("eng or eng+mal"));
                ui.end_row();
                ui.label("OCR DPI");
                ui.add(egui::Slider::new(&mut self.draft.ocr_dpi, 150..=600));
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut self.draft.ocr_keep_layout, "Preserve PDF columns and table layout");
                ui.end_row();
            });
            ui.label(RichText::new("Tesseract handles scanned pages and images. Poppler (pdfinfo/pdftotext/pdftoppm) handles PDF metadata and text extraction. Leave paths blank when both tools are already on PATH.").small().weak());
            ui.separator();
            ui.label(RichText::new("Narration (text-to-speech)").strong());
            egui::Grid::new("tts").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                ui.label("");
                ui.checkbox(&mut self.draft.tts_enabled, "Speak each step");
                ui.end_row();
                ui.label("TTS model");
                ui.add(egui::TextEdit::singleline(&mut self.draft.tts_model).desired_width(300.0));
                ui.end_row();
                ui.label("Voice");
                ui.add(egui::TextEdit::singleline(&mut self.draft.tts_voice).desired_width(300.0).hint_text("alloy, nova, shimmer, …"));
                ui.end_row();
                ui.label("Speech speed");
                ui.add(egui::Slider::new(&mut self.draft.tts_speed, 0.5..=2.0));
                ui.end_row();
                ui.label("TTS base URL");
                ui.add(egui::TextEdit::singleline(&mut self.draft.tts_base_url).desired_width(300.0).hint_text("blank = same as above"));
                ui.end_row();
                ui.label("TTS API key");
                ui.add(egui::TextEdit::singleline(&mut self.draft.tts_api_key).password(true).desired_width(300.0).hint_text("blank = same as above"));
                ui.end_row();
            });
            if self.audio.is_none() {
                ui.label(RichText::new("No audio output device available — narration is disabled.").small().color(Color32::from_rgb(230, 150, 40)));
            }
            ui.add_space(6.0);
            ui.label(RichText::new("The key is stored in your user config folder (plain text, owner-only permissions).").small().weak());
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    save = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if save {
            self.draft.board_speed = self.cfg.board_speed;
            self.cfg = self.draft.clone();
            if let Err(e) = self.cfg.save() {
                self.error = Some(format!("Could not save settings: {e}"));
            }
            self.show_settings = false;
        }
        if cancel || !open {
            self.show_settings = false;
        }
    }

    /// Add a shape in its own area of the board, without asking the AI.
    /// Inserted shapes are the student's own ink (erasable), not part of the AI lesson.
    fn insert_shape(&mut self, kind: &str) {
        if self.board.insert_symbol(kind) {
            self.say(format!("Added {} to the board. Erase it with the Eraser, or turn it with Shape ▾.", kind.replace('_', " ")));
        }
    }

    fn save_notes(&mut self) {
        if !self.board.has_notes() {
            return;
        }
        if let Some(p) = rfd::FileDialog::new().set_file_name("my-notes.notes.json").add_filter("Notes", &["json"]).save_file() {
            match std::fs::write(&p, self.board.notes_json()) {
                Ok(()) => self.say(format!("Saved {}", p.display())),
                Err(e) => self.error = Some(format!("Save failed: {e}")),
            }
        }
    }

    fn load_notes(&mut self) {
        if let Some(p) = rfd::FileDialog::new().add_filter("Notes", &["json"]).pick_file() {
            match std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|s| self.board.load_notes_json(&s)) {
                Ok(n) => self.say(format!("Loaded {n} strokes from {}", p.display())),
                Err(e) => self.error = Some(format!("Could not load notes: {e}")),
            }
        }
    }

    fn export_notes_svg(&mut self) {
        let Some(svg) = self.board.notes_svg() else { return };
        if let Some(p) = rfd::FileDialog::new().set_file_name("my-notes.svg").add_filter("SVG picture", &["svg"]).save_file() {
            match std::fs::write(&p, svg) {
                Ok(()) => self.say(format!("Saved {}", p.display())),
                Err(e) => self.error = Some(format!("Export failed: {e}")),
            }
        }
    }

    fn export_svg(&mut self) {
        let Some(l) = &self.lesson else { return };
        let svg = crate::extras::to_svg(l);
        if let Some(p) = rfd::FileDialog::new().set_file_name("drawing.svg").add_filter("SVG picture", &["svg"]).save_file() {
            match std::fs::write(&p, svg) {
                Ok(()) => self.say(format!("Saved {}", p.display())),
                Err(e) => self.error = Some(format!("Export failed: {e}")),
            }
        }
    }

    fn save_lesson(&mut self) {
        let Some(l) = &self.lesson else { return };
        let name = format!("{}.lesson.json", l.title.replace(|c: char| !c.is_alphanumeric() && c != ' ', "").trim());
        if let Some(p) = rfd::FileDialog::new().set_file_name(name).add_filter("Lesson", &["json"]).save_file() {
            match serde_json::to_string_pretty(l).map_err(|e| e.to_string()).and_then(|s| std::fs::write(&p, s).map_err(|e| e.to_string())) {
                Ok(()) => self.say(format!("Saved {}", p.display())),
                Err(e) => self.error = Some(format!("Save failed: {e}")),
            }
        }
    }

    fn autosave_path() -> Option<std::path::PathBuf> {
        Some(dirs::config_dir()?.join("whiteboard-tutor").join("autosave.lesson.json"))
    }

    /// Keeps a copy of the latest lesson so closing the app does not lose it.
    fn autosave(&mut self) {
        let (Some(l), Some(p)) = (&self.lesson, Self::autosave_path()) else { return };
        let saved = serde_json::to_string(l).map_err(|e| e.to_string()).and_then(|s| {
            if let Some(dir) = p.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::write(&p, s).map_err(|e| e.to_string())
        });
        if let Err(e) = saved {
            self.error = Some(format!("Auto-save failed: {e}"));
        }
    }

    fn load_lesson(&mut self) {
        if let Some(p) = rfd::FileDialog::new().add_filter("Lesson", &["json"]).pick_file() {
            self.load_lesson_file(&p);
        }
    }

    fn load_lesson_file(&mut self, p: &std::path::Path) {
        {
            match std::fs::read_to_string(p).map_err(|e| e.to_string()).and_then(|s| lesson::parse_lesson(&s).map_err(|e| e.to_string())) {
                Ok(parsed) => self.start_lesson(parsed.lesson),
                Err(e) => self.error = Some(format!("Could not load lesson: {e}")),
            }
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events(ctx);

        // Drag & drop.
        let dropped: Vec<_> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() {
            self.open_paths(dropped);
        }

        // Space toggles playback unless typing.
        if !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            self.toggle_play();
        }
        // Left/Right turn pages unless typing.
        if !ctx.egui_wants_keyboard_input() {
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
                self.goto_page(self.page + 1);
            }
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
                self.goto_page(self.page.saturating_sub(1));
            }
        }

        self.advance(ctx);

        if self.loading || self.lesson_req.is_some() || self.chat_req.is_some() || self.ocr.is_some() || self.rereading || self.tools_req.is_some() || !self.audio_pending.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.top_bar(ui);
        self.doc_panel(ui);
        self.chat_panel(ui);
        self.center(ui);
        self.settings_window(&ctx);
        self.text_window(&ctx);
    }
}

/// Models love markdown; the chat view is plain text, so tidy the most common markup.
pub fn clean_markdown(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.lines() {
        let l = line.trim_end();
        let l = l.trim_start_matches('#').trim_start();
        let l = if let Some(rest) = l.strip_prefix("* ") { format!("• {rest}") } else if let Some(rest) = l.strip_prefix("- ") { format!("• {rest}") } else { l.to_string() };
        out.push_str(&l);
        out.push('\n');
    }
    out.replace("**", "").replace("__", "").replace('`', "").replace("\\(", "").replace("\\)", "").replace("\\[", "").replace("\\]", "").replace('$', "").trim().to_string()
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "dejavu".into(),
        Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/DejaVuSans.ttf"))),
    );
    // Fallback after the defaults: covers math symbols, Greek, arrows, super/subscripts.
    for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(fam).or_default().push("dejavu".into());
    }
    let fallback = fonts.families[&egui::FontFamily::Proportional].clone();
    for (name, bytes) in [
        ("patrick", &include_bytes!("../assets/fonts/PatrickHand-Regular.ttf")[..]),
        ("kalam", &include_bytes!("../assets/fonts/Kalam-Regular.ttf")[..]),
    ] {
        fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_static(bytes)));
        let mut chain = vec![name.to_string()];
        chain.extend(fallback.clone()); // math symbols the handwriting font lacks
        fonts.families.insert(egui::FontFamily::Name(name.into()), chain);
    }
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::clean_markdown;

    #[test]
    fn markdown_is_tidied() {
        let s = "### Title\n**Bold** and `code`\n- item\n* other\n$x^2$";
        let c = clean_markdown(s);
        assert!(c.contains("Title") && !c.contains('#') && !c.contains("**") && !c.contains('`'));
        assert!(c.contains("• item") && c.contains("• other") && c.contains("x^2") && !c.contains('$'));
    }
}
