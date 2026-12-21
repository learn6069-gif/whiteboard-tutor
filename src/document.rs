//! Document ingestion: PDFs (text or scanned) and images.
//!
//! * Poppler supplies PDF page counts and text extraction; `hayro` remains the display renderer.
//! * Pages with little or no usable text are flagged `scanned` and sent to local Tesseract OCR.
//! * Images (png/jpg/webp/...) become one page each; several can be combined into one document.

use anyhow::{anyhow, bail, Context, Result};
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::{render_pdf, RenderSettings};
use image::{DynamicImage, GenericImageView, ImageFormat};
use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Hard cap so a huge book does not exhaust memory/time.
pub const MAX_PAGES: usize = 600;
/// Pixel width pages are rendered at for display and for the AI.
pub const RENDER_WIDTH: f32 = 1500.0;
const MAX_IMAGE_SIDE: u32 = 2400;

#[derive(Clone)]
enum Kind {
    Pdf { bytes: Arc<Vec<u8>>, path: PathBuf, tools: crate::tools::ToolCfg },
    Images(Arc<Vec<Vec<u8>>>),
}

/// Cheap, cloneable, thread-safe handle used by workers to render pages.
#[derive(Clone)]
pub struct PageSource {
    kind: Kind,
}

#[allow(dead_code)]
pub struct Rendered {
    /// PNG bytes of the page.
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[allow(dead_code)]
pub struct Document {
    pub name: String,
    pub paths: Vec<PathBuf>,
    source: PageSource,
    page_count: usize,
    /// Text layer per page (empty for scans and images).
    pub texts: Vec<String>,
    /// True when a page has no usable text layer.
    pub scanned: Vec<bool>,
    /// Local Tesseract OCR transcription for scanned pages, filled in lazily.
    pub ocr: Vec<Option<String>>,
    pub truncated: bool,
}

impl Document {
    /// Load one PDF, or one or more images. Heavy: call from a worker thread.
    pub fn load(paths: &[PathBuf], tools: &crate::tools::ToolCfg) -> Result<Document> {
        let first = paths.first().ok_or_else(|| anyhow!("no file selected"))?;
        let is_pdf = |p: &Path| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        };
        if is_pdf(first) {
            if paths.len() > 1 {
                bail!("please open one PDF at a time (or a set of images)");
            }
            Self::load_pdf(first, tools)
        } else {
            if paths.iter().any(|p| is_pdf(p)) {
                bail!("please open either one PDF or a set of images, not a mix");
            }
            Self::load_images(paths)
        }
    }

    fn load_pdf(path: &Path, tools: &crate::tools::ToolCfg) -> Result<Document> {
        let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
        // Poppler is the canonical PDF text/page-count backend. `hayro` is retained below
        // for in-app page display so the UI does not need a second rasterisation path.
        let mut page_count = crate::tools::pdf_page_count(tools, path)?;
        if page_count == 0 { bail!("this PDF has no pages"); }
        let truncated = page_count > MAX_PAGES;
        page_count = page_count.min(MAX_PAGES);
        let mut texts = crate::tools::pdf_texts(tools, path, page_count)?;
        texts.resize(page_count, String::new());
        texts.truncate(page_count);
        // Validate that the PDF is also renderable by the display backend.
        let pdf = Pdf::new(bytes.clone())
            .map_err(|e| anyhow!("cannot render this PDF (is it damaged?): {e:?}"))?;
        if pdf.pages().is_empty() { bail!("this PDF has no pages"); }
        let scanned: Vec<bool> = texts.iter().map(|t| looks_scanned(t)).collect();
        for (t, s) in texts.iter_mut().zip(&scanned) {
            if *s {
                t.clear();
            }
        }
        Ok(Document {
            name: file_name(path),
            paths: vec![path.to_path_buf()],
            source: PageSource { kind: Kind::Pdf { bytes: Arc::new(bytes), path: path.to_path_buf(), tools: tools.clone() } },
            page_count,
            texts,
            scanned,
            ocr: vec![None; page_count],
            truncated,
        })
    }

    fn load_images(paths: &[PathBuf]) -> Result<Document> {
        let mut pages = Vec::new();
        for p in paths.iter().take(MAX_PAGES) {
            let bytes = std::fs::read(p).with_context(|| format!("cannot read {}", p.display()))?;
            let img = image::load_from_memory(&bytes)
                .with_context(|| format!("{} is not a supported image", p.display()))?;
            pages.push(encode_png(&shrink(img, MAX_IMAGE_SIDE))?);
        }
        let n = pages.len();
        let name = if n == 1 {
            file_name(&paths[0])
        } else {
            format!("{} (+{} more images)", file_name(&paths[0]), n - 1)
        };
        Ok(Document {
            name,
            paths: paths.to_vec(),
            source: PageSource { kind: Kind::Images(Arc::new(pages)) },
            page_count: n,
            texts: vec![String::new(); n],
            scanned: vec![true; n],
            ocr: vec![None; n],
            truncated: paths.len() > MAX_PAGES,
        })
    }

    pub fn page_count(&self) -> usize {
        self.page_count
    }

    pub fn source(&self) -> PageSource {
        self.source.clone()
    }

    /// Best available text for a page: text layer, else OCR transcription.
    pub fn page_text(&self, i: usize) -> Option<&str> {
        let t = self.texts.get(i)?.trim();
        if !t.is_empty() {
            return Some(t);
        }
        self.ocr.get(i)?.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }

    pub fn scanned_pages_without_ocr(&self) -> Vec<usize> {
        (0..self.page_count)
            .filter(|&i| self.scanned[i] && self.page_text(i).is_none())
            .collect()
    }

    /// Whole-document context for chat, with `[Page N]` markers, limited to `budget` chars.
    /// Pages near `focus` are prioritised when the document is too large to fit.
    pub fn context_text(&self, focus: usize, budget: usize) -> String {
        let mut order: Vec<usize> = (0..self.page_count).collect();
        order.sort_by_key(|&i| i.abs_diff(focus));
        let mut chosen = std::collections::BTreeMap::new();
        let mut used = 0usize;
        for i in order {
            let body = match self.page_text(i) {
                Some(t) => t.to_string(),
                None if self.scanned[i] => "(scanned page, not transcribed)".to_string(),
                None => continue,
            };
            let cost = body.chars().count() + 16;
            if used + cost > budget {
                if used == 0 {
                    // Always include (a truncated) focus page.
                    let cut: String = body.chars().take(budget.saturating_sub(16)).collect();
                    chosen.insert(i, cut);
                }
                continue;
            }
            used += cost;
            chosen.insert(i, body);
        }
        let mut out = String::new();
        for (i, body) in chosen {
            out.push_str(&format!("[Page {}]\n{}\n\n", i + 1, body));
        }
        out
    }
}

impl PageSource {
    /// Page image for Tesseract: PDFs are drawn by Poppler at the OCR resolution.
    pub fn render_for_ocr(&self, idx: usize) -> Result<Vec<u8>> {
        match &self.kind {
            Kind::Pdf { path, tools, .. } => {
                crate::tools::render_pdf_page(tools, path, idx, crate::tools::RenderSize::Dpi(tools.ocr_dpi))
            }
            Kind::Images(_) => Ok(self.render(idx)?.png),
        }
    }

    /// Render page `idx` to PNG. Heavy: call from a worker thread.
    pub fn render(&self, idx: usize) -> Result<Rendered> {
        match &self.kind {
            Kind::Images(pages) => {
                let png = pages.get(idx).ok_or_else(|| anyhow!("page out of range"))?.clone();
                let (w, h) = image::load_from_memory(&png)?.dimensions();
                Ok(Rendered { png, width: w, height: h })
            }
            Kind::Pdf { bytes, path, tools } => {
                let bytes = bytes.clone();
                let out = catch_unwind(AssertUnwindSafe(|| -> Result<Rendered> {
                    let pdf = Pdf::new(bytes.as_ref().clone())
                        .map_err(|e| anyhow!("cannot reopen pdf: {e:?}"))?;
                    let (pw, _ph) = pdf
                        .pages()
                        .get(idx)
                        .ok_or_else(|| anyhow!("page out of range"))?
                        .render_dimensions();
                    let scale = (RENDER_WIDTH / pw.max(1.0)).clamp(0.5, 4.0);
                    let pix = render_pdf(
                        &pdf,
                        scale,
                        InterpreterSettings::default(),
                        &RenderSettings::default(),
                        Some(idx..=idx),
                    )
                    .and_then(|mut v| v.pop())
                    .ok_or_else(|| anyhow!("rendering page {} failed", idx + 1))?;
                    let (width, height) = (pix.width() as u32, pix.height() as u32);
                    let png = pix.into_png().map_err(|e| anyhow!("png encode failed: {e}"))?;
                    Ok(Rendered { png, width, height })
                }));
                match out {
                    Ok(Ok(rendered)) => Ok(rendered),
                    Ok(Err(primary)) => crate::tools::render_pdf_page(
                        tools, path, idx, crate::tools::RenderSize::Width(RENDER_WIDTH as u32)
                    ).and_then(|png| {
                        let (width, height) = image::load_from_memory(&png)?.dimensions();
                        Ok(Rendered { png, width, height })
                    }).map_err(|fallback| anyhow!("PDF rendering failed (Hayro: {primary}; Poppler fallback: {fallback})")),
                    Err(_) => crate::tools::render_pdf_page(
                        tools, path, idx, crate::tools::RenderSize::Width(RENDER_WIDTH as u32)
                    ).and_then(|png| {
                        let (width, height) = image::load_from_memory(&png)?.dimensions();
                        Ok(Rendered { png, width, height })
                    }).map_err(|fallback| anyhow!("Hayro crashed and Poppler fallback failed: {fallback}")),
                }
            }
        }
    }
}

/// A page has no usable text layer if there is almost no text, or it is mostly garbage.
pub fn looks_scanned(text: &str) -> bool {
    let total = text.chars().filter(|c| !c.is_whitespace()).count();
    if total < 25 {
        return true;
    }
    let good = text
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_ascii_punctuation())
        .count();
    (good as f32) / (total as f32) < 0.6
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "document".into())
}

fn shrink(img: DynamicImage, max_side: u32) -> DynamicImage {
    let (w, h) = img.dimensions();
    if w.max(h) <= max_side {
        return img;
    }
    img.resize(max_side, max_side, image::imageops::FilterType::Lanczos3)
}

fn encode_png(img: &DynamicImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)?;
    Ok(out)
}

/// Normalised crop rectangle (0..1 in both axes) of a page image.
#[derive(Clone, Copy, Debug)]
pub struct CropRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

/// Prepare a page image for local OCR: optional crop, bounded size, JPEG.
/// Returns (JPEG bytes, MIME type).
pub fn prepare_for_ocr(png: &[u8], crop: Option<CropRect>, max_side: u32) -> Result<(Vec<u8>, &'static str)> {
    let mut img = image::load_from_memory(png)?;
    if let Some(c) = crop {
        let (w, h) = img.dimensions();
        let x0 = (c.x0.min(c.x1).clamp(0.0, 1.0) * w as f32) as u32;
        let y0 = (c.y0.min(c.y1).clamp(0.0, 1.0) * h as f32) as u32;
        let x1 = (c.x0.max(c.x1).clamp(0.0, 1.0) * w as f32) as u32;
        let y1 = (c.y0.max(c.y1).clamp(0.0, 1.0) * h as f32) as u32;
        if x1 > x0 + 8 && y1 > y0 + 8 {
            img = img.crop_imm(x0, y0, x1 - x0, y1 - y0);
        }
    }
    let img = shrink(img, max_side);
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88).encode_image(&img.to_rgb8())?;
    Ok((out, "image/jpeg"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scanned_detection() {
        assert!(looks_scanned(""));
        assert!(looks_scanned("  \n 12 \n"));
        assert!(looks_scanned("\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}"));
        assert!(!looks_scanned("Solve for x: 2x + 3 = 11. Show all of your working below."));
    }

    #[test]
    fn crop_and_shrink() {
        let img = DynamicImage::new_rgb8(400, 200);
        let png = encode_png(&img).unwrap();
        let (jpg, _) = prepare_for_ocr(&png, Some(CropRect { x0: 0.0, y0: 0.0, x1: 0.5, y1: 1.0 }), 100).unwrap();
        let out = image::load_from_memory(&jpg).unwrap();
        assert_eq!(out.dimensions().0, 100); // 200x200 crop shrunk to 100
    }

    #[test]
    fn context_budget_prefers_focus() {
        let doc = Document {
            name: "t".into(),
            paths: vec![],
            source: PageSource { kind: Kind::Images(Arc::new(vec![])) },
            page_count: 3,
            texts: vec!["a".repeat(50), "b".repeat(50), "c".repeat(50)],
            scanned: vec![false; 3],
            ocr: vec![None; 3],
            truncated: false,
        };
        let ctx = doc.context_text(2, 140);
        assert!(ctx.contains("[Page 3]") && ctx.contains("[Page 2]"));
        assert!(!ctx.contains("[Page 1]"));
    }
}

#[cfg(test)]
mod fixture_tests {
    use super::*;

    fn fx(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
    }

    #[test]
    fn text_pdf_has_text_and_renders() {
        let doc = Document::load(&[fx("text.pdf")], &crate::tools::ToolCfg::default()).unwrap();
        assert_eq!(doc.page_count(), 2);
        assert_eq!(doc.scanned, vec![false, false]);
        assert!(doc.page_text(0).unwrap().contains("2x + 3 = 11"));
        assert!(doc.context_text(0, 10_000).contains("[Page 2]"));
        let r = doc.source().render(0).unwrap();
        assert!(r.width > 1000 && r.height > r.width, "{}x{}", r.width, r.height);
        assert!(image::load_from_memory(&r.png).is_ok());
    }

    #[test]
    fn scanned_pdf_is_detected_and_renders_ink() {
        let doc = Document::load(&[fx("scan.pdf")], &crate::tools::ToolCfg::default()).unwrap();
        assert_eq!(doc.page_count(), 1);
        assert_eq!(doc.scanned, vec![true]);
        assert!(doc.page_text(0).is_none());
        assert_eq!(doc.scanned_pages_without_ocr(), vec![0]);
        let r = doc.source().render(0).unwrap();
        let img = image::load_from_memory(&r.png).unwrap().to_luma8();
        let dark = img.pixels().filter(|p| p.0[0] < 100).count();
        assert!(dark > 500, "the scanned text should be visible in the render ({dark} dark px)");
    }

    #[test]
    fn images_load_as_pages() {
        let doc = Document::load(&[fx("scan.png"), fx("scan.jpg")], &crate::tools::ToolCfg::default()).unwrap();
        assert_eq!(doc.page_count(), 2);
        assert!(doc.name.contains("more image"));
        assert!(doc.source().render(1).unwrap().width > 500);
    }

    #[test]
    fn rejects_mixed_and_broken_input() {
        assert!(Document::load(&[fx("text.pdf"), fx("scan.png")], &crate::tools::ToolCfg::default()).is_err());
        assert!(Document::load(&[fx("scan.png"), fx("text.pdf")], &crate::tools::ToolCfg::default()).is_err());
        let bad = std::env::temp_dir().join("wt-broken.pdf");
        std::fs::write(&bad, b"this is not a pdf").unwrap();
        assert!(Document::load(&[bad], &crate::tools::ToolCfg::default()).is_err());
    }
}
