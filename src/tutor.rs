//! Background jobs. Each `spawn_*` runs on its own thread and reports back with an [`Event`].

use crate::ai::{self, Msg};
use crate::config::Config;
use crate::history::Fingerprint;
use crate::document::{prepare_for_ocr, CropRect, Document, PageSource, Rendered};
use crate::tools;
use crate::lesson::{self, Parsed};
use crate::prompt::{board_summary, repair_message, CONTINUE_SYSTEM_PROMPT, LESSON_SYSTEM_PROMPT};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

pub enum Event {
    Loaded { id: u64, result: Result<Document, String> },
    /// File hash and PDF metadata of the opened document, for matching saved history.
    Fingerprint { doc: u64, result: Result<Fingerprint, String> },
    PageRendered { doc: u64, page: usize, result: Result<Rendered, String> },
    Lesson { req: u64, result: Result<Parsed, String> },
    LessonProgress { req: u64, delta: String },
    ToolsChecked { req: u64, result: Vec<tools::ToolStatus> },
    Chat { req: u64, result: Result<String, String> },
    ChatDelta { req: u64, delta: String },
    Ocr { doc: u64, page: usize, result: Result<String, String> },
    OcrDone { doc: u64 },
    /// Text read from one whole page while answering a request, or by "Read again".
    PageText { doc: u64, page: usize, result: Result<String, String> },
    Audio { lesson: u64, step: usize, result: Result<Vec<u8>, String> },
    Models { req: u64, result: Result<Vec<String>, String> },
    ModelTest { req: u64, result: Result<String, String> },
}

/// Sends events to the UI thread and wakes it up.
#[derive(Clone)]
pub struct Notifier {
    tx: Sender<Event>,
    ctx: egui::Context,
}

impl Notifier {
    pub fn new(tx: Sender<Event>, ctx: egui::Context) -> Self {
        Self { tx, ctx }
    }
    fn send(&self, ev: Event) {
        let _ = self.tx.send(ev);
        self.ctx.request_repaint();
    }
}

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

pub fn spawn_load(n: &Notifier, cfg: Config, id: u64, paths: Vec<PathBuf>) {
    let n = n.clone();
    std::thread::spawn(move || {
        let result = Document::load(&paths, &cfg.tool_cfg()).map_err(err);
        n.send(Event::Loaded { id, result });
    });
}

/// Hash the opened file(s) and read their PDF metadata. Reads the whole file, so it runs on a thread.
pub fn spawn_fingerprint(n: &Notifier, cfg: Config, doc: u64, paths: Vec<PathBuf>, pages: usize) {
    let n = n.clone();
    std::thread::spawn(move || {
        let result = Fingerprint::of_files(&paths, pages)
            .map(|fp| {
                let pdf = paths.first().filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")));
                match pdf {
                    Some(p) => fp.with_pdfinfo(&tools::pdf_info_text(&cfg.tool_cfg(), p)),
                    None => fp,
                }
            })
            .map_err(|e| e.to_string());
        n.send(Event::Fingerprint { doc, result });
    });
}

pub fn spawn_render(n: &Notifier, doc: u64, src: PageSource, page: usize) {
    let n = n.clone();
    std::thread::spawn(move || {
        let result = src.render(page).map_err(err);
        n.send(Event::PageRendered { doc, page, result });
    });
}

pub fn spawn_list_models(n: &Notifier, cfg: Config, req: u64) {
    let n = n.clone();
    std::thread::spawn(move || {
        let result = ai::list_models(&cfg).map_err(err);
        n.send(Event::Models { req, result });
    });
}

pub fn spawn_test_model(n: &Notifier, cfg: Config, req: u64) {
    let n = n.clone();
    std::thread::spawn(move || {
        let result = ai::test_model(&cfg).map_err(err);
        n.send(Event::ModelTest { req, result });
    });
}

pub fn spawn_tool_check(n: &Notifier, cfg: Config, req: u64) {
    let n = n.clone();
    std::thread::spawn(move || {
        let result = tools::check(&cfg.tool_cfg());
        n.send(Event::ToolsChecked { req, result });
    });
}

// ---------------------------------------------------------------- page text

/// Everything a worker needs to read one page (or a selected region of it) as text.
#[derive(Clone)]
pub struct PageRef {
    pub doc: u64,
    pub src: PageSource,
    pub page: usize,
    pub crop: Option<CropRect>,
    /// Text layer, earlier OCR or the student's corrections, if any.
    pub known: Option<String>,
}

fn ocr_page(cfg: &Config, p: &PageRef) -> anyhow::Result<String> {
    let png = p.src.render_for_ocr(p.page)?;
    let (img, _) = prepare_for_ocr(&png, p.crop, 3600)?;
    let psm = if p.crop.is_some() { 6 } else { 3 };
    let text = tools::ocr_image_bytes(&cfg.tool_cfg(), &img, "jpg", psm)?;
    if text.trim().is_empty() {
        anyhow::bail!(
            "no readable text found on {} of page {}. The model only receives text, so check the OCR language and DPI in Settings, or type the text under \"Page text\"",
            if p.crop.is_some() { "the selected region" } else { "the whole" },
            p.page + 1
        );
    }
    Ok(text)
}

/// Known text if there is any, else OCR. A selected region is always read by OCR.
fn read_page(n: &Notifier, cfg: &Config, p: &PageRef) -> anyhow::Result<String> {
    if p.crop.is_none() {
        if let Some(t) = &p.known {
            return Ok(t.clone());
        }
    }
    let text = ocr_page(cfg, p)?;
    if p.crop.is_none() {
        n.send(Event::PageText { doc: p.doc, page: p.page, result: Ok(text.clone()) });
    }
    Ok(text)
}

pub fn spawn_reread(n: &Notifier, cfg: Config, p: PageRef) {
    let n = n.clone();
    std::thread::spawn(move || {
        let result = ocr_page(&cfg, &p).map_err(err);
        n.send(Event::PageText { doc: p.doc, page: p.page, result });
    });
}

/// Positions of labels, shapes and lines. Only a hint, so a failure never stops the request.
fn figure_hint(cfg: &Config, p: &PageRef) -> String {
    if !cfg.figure_layout {
        return String::new();
    }
    p.src
        .render_for_ocr(p.page)
        .and_then(|png| prepare_for_ocr(&png, p.crop, 3600))
        .and_then(|(img, _)| crate::figure::from_image(&cfg.tool_cfg(), &img))
        .unwrap_or_default()
}

// ---------------------------------------------------------------- lessons

pub struct LessonRequest {
    pub req: u64,
    pub page: PageRef,
    pub focus: String,
    pub doc_name: String,
    /// Existing lesson when the student asks the tutor to continue on the current board.
    pub existing: Option<lesson::Lesson>,
    /// Start the new material in its own area (Teach lesson with work already on the board).
    pub new_area: bool,
    /// Recent chat, so the lesson builds on it.
    pub chat: String,
    /// Weak areas and time spent from the saved history (may be empty).
    pub progress: String,
    pub cancel: Arc<AtomicBool>,
}

pub fn spawn_lesson(n: &Notifier, cfg: Config, r: LessonRequest) {
    let n = n.clone();
    std::thread::spawn(move || {
        let progress = n.clone();
        let req = r.req;
        let result = read_page(&n, &cfg, &r.page)
            .and_then(|extracted| {
                run_lesson(&cfg, &r, &extracted, |delta| {
                    progress.send(Event::LessonProgress { req, delta: delta.to_string() });
                })
            })
            .map_err(err);
        n.send(Event::Lesson { req, result });
    });
}

fn run_lesson<F>(cfg: &Config, r: &LessonRequest, extracted: &str, mut on_delta: F) -> anyhow::Result<Parsed>
where F: FnMut(&str) {
    let mut text = format!("Document: {} — page {}.\n", r.doc_name, r.page.page + 1);
    if r.focus.trim().is_empty() {
        text.push_str("Student request: solve/explain the main problem shown, step by step.");
    } else {
        text.push_str(&format!("Student request: {}", r.focus.trim()));
    }
    let t: String = extracted.chars().take(12000).collect();
    text.push_str(&format!("\n\n--- EXTRACTED PAGE TEXT (text layer/OCR; may contain recognition errors) ---\n{t}\n--- END PAGE TEXT ---\nYou have no image of the page. If a figure or symbol seems to be missing from this text, say so instead of guessing."));
    text.push_str(&figure_hint(cfg, &r.page));
    text.push_str(&crate::search::gather(cfg, &r.focus, &t));
    text.push_str(&r.progress);
    if !r.chat.is_empty() {
        text.push_str(&format!("\n\n--- RECENT CHAT (already discussed) ---\n{}", r.chat));
    }
    if r.new_area {
        text.push_str("\n\nThis is a new lesson beside the earlier one. Cover the request without re-teaching what is listed as covered.");
    }
    if let Some(existing) = &r.existing {
        text.push_str("\n\n--- CURRENT WHITEBOARD STATE ---\n");
        text.push_str(&board_summary(existing));
        text.push_str("\nContinue the existing lesson. Return only the NEW steps to append; do not duplicate earlier steps.");
    }
    let system = if r.existing.is_some() {
        format!("{LESSON_SYSTEM_PROMPT}\n\n{CONTINUE_SYSTEM_PROMPT}")
    } else { LESSON_SYSTEM_PROMPT.to_string() };
    let mut msgs = vec![Msg::system(system), Msg::user_text(text)];
    let first = ai::chat_stream(cfg, &msgs, true, &r.cancel, |d| on_delta(d))?;
    let mut parsed = match lesson::parse_lesson(&first) {
        Ok(p) => p,
        Err(e) => {
            msgs.push(Msg::assistant(first));
            msgs.push(Msg::user_text(format!("That reply could not be parsed ({e}). Reply with ONLY the required JSON object.")));
            lesson::parse_lesson(&ai::chat_stream(cfg, &msgs, true, &r.cancel, |d| on_delta(d))?)?
        }
    };
    // A continuation may quote variables of the lesson on the board, so check it together with that.
    let joined_problems = |parsed: &Parsed| -> Vec<String> {
        let Some(existing) = &r.existing else { return parsed.warnings.clone() };
        let before = existing.clone().rebuild();
        let mut joined = existing.clone();
        let mut problems: Vec<String> = parsed.warnings.iter().filter(|w| w.contains("was skipped")).cloned().collect();
        problems.extend(joined.append(parsed.lesson.steps.clone()).into_iter().filter(|w| !before.contains(w)));
        problems
    };
    let mut problems = joined_problems(&parsed);
    // For a continuation, edit operations may intentionally target ids from the old lesson.
    // Validate those only after appending to the existing scene.
    if r.existing.is_none() {
        problems.extend(crate::scene::check(&parsed.lesson));
    }
    if !problems.is_empty() {
        msgs.push(Msg::assistant(serde_json::to_string(&parsed.lesson)?));
        msgs.push(Msg::user_text(repair_message(&problems)));
        let repaired = ai::chat_stream(cfg, &msgs, true, &r.cancel, |d| on_delta(d))?;
        if let Ok(repaired) = lesson::parse_lesson(&repaired) { parsed = repaired; }
    }
    if r.existing.is_none() {
        // Remember which document page each board was taught from (shown as a small watermark).
        parsed.lesson.steps.iter_mut().for_each(|s| s.page = Some(r.page.page));
        let _ = parsed.lesson.rebuild();
    }
    if let Some(mut existing) = r.existing.clone() {
        let skipped = parsed.skipped_ops;
        let mut warnings: Vec<String> = parsed.warnings.into_iter().filter(|w| w.contains("was skipped")).collect();
        let mut steps = parsed.lesson.steps;
        if r.new_area {
            if let Some(first) = steps.first_mut() {
                first.clear = true;
            }
        }
        for s in &mut steps {
            s.page = Some(r.page.page);
            if s.place == "note" {
                s.clear = true;
                s.place = cfg.notes_side.clone();
            } else if s.clear && s.place.is_empty() {
                s.place = cfg.lesson_side.clone();
            }
        }
        warnings.extend(existing.append(steps));
        warnings.extend(crate::scene::check(&existing));
        parsed = Parsed { lesson: existing, skipped_ops: skipped, warnings };
    }
    Ok(parsed)
}

// ---------------------------------------------------------------- chat

const CHAT_SYSTEM: &str = "You are a friendly, precise tutor helping a student understand a document they have open. \
You receive only text extracted from the document (PDF text layer or OCR, which may contain mistakes); you cannot see pictures or diagrams, so say so when an answer depends on one. \
Cite pages like (p. 3). If the answer is not in the supplied text, say so, then help from general knowledge and make clear which is which. \
Explain step by step when solving problems. Be concise. There is no LaTeX rendering: write math in plain Unicode (x², √, π, ≤, ÷) and keep formatting simple (short paragraphs, '-' bullets). \
Reply in the language the student writes in.";

pub struct ChatRequest {
    pub req: u64,
    pub doc_name: String,
    /// Text of other pages for "Whole document" questions; `None` = current page only.
    pub doc_context: Option<String>,
    /// (is_user, text) – earlier turns, oldest first.
    pub history: Vec<(bool, String)>,
    pub question: String,
    /// What the whiteboard lesson has covered so far.
    pub covered: String,
    pub page: PageRef,
    pub cancel: Arc<AtomicBool>,
}

pub fn spawn_chat(n: &Notifier, cfg: Config, r: ChatRequest) {
    let n = n.clone();
    std::thread::spawn(move || {
        let progress = n.clone();
        let req = r.req;
        let result = run_chat(&n, &cfg, &r, |delta| {
            progress.send(Event::ChatDelta { req, delta: delta.to_string() });
        }).map_err(err);
        n.send(Event::Chat { req, result });
    });
}

fn run_chat<F>(n: &Notifier, cfg: &Config, r: &ChatRequest, mut on_delta: F) -> anyhow::Result<String>
where F: FnMut(&str) {
    let page_no = r.page.page + 1;
    let what = if r.page.crop.is_some() { "SELECTED REGION OF PAGE" } else { "CURRENT PAGE" };
    // A page question needs the page; a document question can go on without it.
    let current = match read_page(n, cfg, &r.page) {
        Ok(t) => t.chars().take(20_000).collect::<String>(),
        Err(e) if r.doc_context.is_some() => format!("[not readable: {e:#}]"),
        Err(e) => return Err(e),
    };
    let mut system = format!("{CHAT_SYSTEM}\n\nDocument: {}\nThe student is currently looking at page {page_no}.", r.doc_name);
    if let Some(ctx) = &r.doc_context {
        system.push_str(&format!("\n\n--- DOCUMENT TEXT ---\n{ctx}"));
    } else {
        system.push_str("\nAnswer about this page. You were not given the other pages.");
    }
    system.push_str(&format!("\n\n--- {what} {page_no} ---\n{current}\n--- END ---"));
    system.push_str(&figure_hint(cfg, &r.page));
    system.push_str(&crate::search::gather(cfg, &r.question, &current));
    system.push_str(&r.covered);
    let mut msgs = vec![Msg::system(system)];
    let skip = r.history.len().saturating_sub(12);
    for (is_user, t) in r.history.iter().skip(skip) {
        msgs.push(if *is_user { Msg::user_text(t.clone()) } else { Msg::assistant(t.clone()) });
    }
    msgs.push(Msg::user_text(r.question.clone()));
    ai::chat_stream(cfg, &msgs, false, &r.cancel, |d| on_delta(d))
}

// ---------------------------------------------------------------- OCR

/// Transcribe scanned pages locally with Tesseract, one after another. No AI call or image payload.
pub fn spawn_ocr(n: &Notifier, cfg: Config, doc: u64, src: PageSource, pages: Vec<usize>, cancel: Arc<AtomicBool>) {
    let n = n.clone();
    std::thread::spawn(move || {
        for page in pages {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let result = (|| -> anyhow::Result<String> {
                tools::ocr_image_bytes(&cfg.tool_cfg(), &src.render_for_ocr(page)?, "png", 3)
            })()
            .map_err(err);
            let failed = result.is_err();
            n.send(Event::Ocr { doc, page, result });
            if failed {
                break; // Do not hammer a broken endpoint.
            }
        }
        n.send(Event::OcrDone { doc });
    });
}

// ---------------------------------------------------------------- speech

pub fn spawn_tts(n: &Notifier, cfg: Config, lesson: u64, step: usize, text: String) {
    let n = n.clone();
    std::thread::spawn(move || {
        let result = ai::speak(&cfg, &text).map_err(err);
        n.send(Event::Audio { lesson, step, result });
    });
}
