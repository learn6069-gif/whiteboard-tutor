//! Poppler and Tesseract, used as command-line programs.
//!
//! The app no longer sends pictures to a vision model. Instead it reads documents with the tools
//! you install once and put on your `PATH`:
//!
//! * **Poppler** (`pdfinfo`, `pdftotext`, `pdftoppm`): page count, the text layer of a PDF, and
//!   page images for display and OCR;
//! * **Tesseract**: OCR for scanned pages, photos and selected regions.
//!
//! The text they produce is what the (text-only) AI model gets to read.
//!
//! Every program is started without a console window (on Windows), with a time limit, and every
//! failure is turned into a message that says what to install or which setting to change.

use anyhow::{anyhow, bail, Result};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Where the programs are and how to run them. Cheap to clone; passed to worker threads.
#[derive(Clone, Debug)]
pub struct ToolCfg {
    /// `tesseract`, or the full path of `tesseract.exe` (or the folder it is in). Empty = look on PATH.
    pub tesseract: String,
    /// Folder holding `pdftotext`, `pdftoppm` and `pdfinfo`. Empty = look on PATH.
    pub poppler_dir: String,
    /// Tesseract language(s), e.g. `eng` or `eng+deu`.
    pub lang: String,
    /// Resolution pages are rendered at before OCR (300 is the sweet spot).
    pub ocr_dpi: u32,
    /// `pdftotext -layout`: keep the columns of tables and worksheets instead of reading order.
    pub keep_layout: bool,
}

impl Default for ToolCfg {
    fn default() -> Self {
        Self { tesseract: String::new(), poppler_dir: String::new(), lang: "eng".into(), ocr_dpi: 300, keep_layout: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Tesseract,
    Pdfinfo,
    Pdftotext,
    Pdftoppm,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::Tesseract => "tesseract",
            Tool::Pdfinfo => "pdfinfo",
            Tool::Pdftotext => "pdftotext",
            Tool::Pdftoppm => "pdftoppm",
        }
    }
    fn install_hint(self) -> &'static str {
        match self {
            Tool::Tesseract => "Install Tesseract (on Windows: the UB-Mannheim installer) and add its folder to PATH, or set the path in Settings",
            _ => "Install Poppler (on Windows: the poppler-windows release, then add its Library\\bin or bin folder to PATH) or set the Poppler folder in Settings",
        }
    }
}

const NO_WINDOW: u32 = 0x0800_0000; // CREATE_NO_WINDOW

#[derive(Debug)]
struct Out {
    ok: bool,
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: String,
}

/// Run a command with a time limit, capturing its output.
fn run(cmd: &mut Command, timeout: Duration) -> std::io::Result<Out> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(NO_WINDOW);
    }
    let _ = NO_WINDOW;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut so = child.stdout.take().expect("piped");
    let mut se = child.stderr.take().expect("piped");
    // Read both pipes on their own threads so a chatty program can never block on a full pipe.
    let t_out = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = so.read_to_end(&mut v);
        v
    });
    let t_err = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = se.read_to_end(&mut v);
        v
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break Some(s);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    let stdout = t_out.join().unwrap_or_default();
    let stderr = String::from_utf8_lossy(&t_err.join().unwrap_or_default()).into_owned();
    match status {
        Some(s) => Ok(Out { ok: s.success(), code: s.code(), stdout, stderr }),
        None => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("timed out after {} s", timeout.as_secs()))),
    }
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Folders where Windows installers usually put the tools (used only if PATH has no such program).
fn windows_fallbacks(tool: Tool) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if !cfg!(windows) {
        return v;
    }
    let roots: Vec<String> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].iter().filter_map(|k| std::env::var(k).ok()).collect();
    match tool {
        Tool::Tesseract => {
            for r in &roots {
                v.push(Path::new(r).join("Tesseract-OCR"));
                v.push(Path::new(r).join("Programs").join("Tesseract-OCR"));
            }
        }
        _ => {
            for base in roots.iter().map(PathBuf::from).chain([PathBuf::from("C:\\"), PathBuf::from("C:\\tools")]) {
                if let Ok(rd) = std::fs::read_dir(&base) {
                    for e in rd.flatten() {
                        if e.file_name().to_string_lossy().to_ascii_lowercase().contains("poppler") {
                            for sub in ["Library\\bin", "bin", ""] {
                                let d = e.path().join(sub);
                                // poppler release folders may contain a versioned sub-folder
                                v.push(d.clone());
                                if let Ok(inner) = std::fs::read_dir(&e.path()) {
                                    for i in inner.flatten() {
                                        v.push(i.path().join(sub));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    v
}

/// The program to start for `tool`: a configured path, else the bare name (resolved through PATH).
fn program(cfg: &ToolCfg, tool: Tool) -> PathBuf {
    let configured = match tool {
        Tool::Tesseract => cfg.tesseract.trim(),
        _ => cfg.poppler_dir.trim(),
    };
    if configured.is_empty() {
        return PathBuf::from(tool.name());
    }
    let p = PathBuf::from(configured.trim_matches('"'));
    // Accept both the program itself and the folder that contains it.
    if p.is_dir() {
        p.join(exe(tool.name()))
    } else if tool != Tool::Tesseract {
        p.parent().map(|d| d.join(exe(tool.name()))).unwrap_or(p)
    } else {
        p
    }
}

fn start_error(tool: Tool, e: &std::io::Error) -> anyhow::Error {
    if e.kind() == std::io::ErrorKind::NotFound {
        anyhow!("could not start '{}': it is not installed or not on PATH. {}", tool.name(), tool.install_hint())
    } else if e.kind() == std::io::ErrorKind::TimedOut {
        anyhow!("'{}' {} (the page may be huge or the program stuck)", tool.name(), e)
    } else {
        anyhow!("could not run '{}': {e}", tool.name())
    }
}

/// Run `tool` with `args`. Falls back to the usual Windows install folders when PATH has nothing.
fn exec(cfg: &ToolCfg, tool: Tool, args: &[OsString], timeout: Duration) -> Result<Out> {
    let prog = program(cfg, tool);
    match run(Command::new(&prog).args(args), timeout) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let configured = match tool {
                Tool::Tesseract => !cfg.tesseract.trim().is_empty(),
                _ => !cfg.poppler_dir.trim().is_empty(),
            };
            if !configured {
                for dir in windows_fallbacks(tool) {
                    let cand = dir.join(exe(tool.name()));
                    if cand.is_file() {
                        if let Ok(o) = run(Command::new(&cand).args(args), timeout) {
                            return Ok(o);
                        }
                    }
                }
            }
            Err(start_error(tool, &e))
        }
        Err(e) => Err(start_error(tool, &e)),
        Ok(o) => Ok(o),
    }
}

fn first_line(s: &str) -> String {
    s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(300).collect()
}

fn os(s: impl AsRef<OsStr>) -> OsString {
    s.as_ref().to_os_string()
}

fn abs(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

// ---------------------------------------------------------------------------------------------
// temp files
// ---------------------------------------------------------------------------------------------

/// A private scratch folder, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<TempDir> {
        static N: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("whiteboard-tutor-{}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed), nanos));
        std::fs::create_dir_all(&dir).map_err(|e| anyhow!("cannot create a temporary folder: {e}"))?;
        Ok(TempDir(dir))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ---------------------------------------------------------------------------------------------
// Poppler
// ---------------------------------------------------------------------------------------------

/// Number of pages of a PDF (`pdfinfo`). Fails with a readable message for damaged or
/// password-protected files and when Poppler is missing.
pub fn pdf_page_count(cfg: &ToolCfg, pdf: &Path) -> Result<usize> {
    let out = exec(cfg, Tool::Pdfinfo, &[os(abs(pdf))], Duration::from_secs(60))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.ok {
        let e = first_line(&out.stderr);
        if e.to_ascii_lowercase().contains("password") {
            bail!("this PDF is password protected");
        }
        bail!("cannot open this PDF (is it damaged?): {e}");
    }
    text.lines()
        .find_map(|l| l.strip_prefix("Pages:"))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .ok_or_else(|| anyhow!("pdfinfo did not report a page count"))
}

/// Raw `pdfinfo` output (title, author, creation/modification dates ...). Empty when unavailable.
pub fn pdf_info_text(cfg: &ToolCfg, pdf: &Path) -> String {
    exec(cfg, Tool::Pdfinfo, &[os(abs(pdf))], Duration::from_secs(60))
        .ok()
        .filter(|o| o.ok)
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// The text layer of every page (`pdftotext`), `pages` entries long. Pages without text give "".
pub fn pdf_texts(cfg: &ToolCfg, pdf: &Path, pages: usize) -> Result<Vec<String>> {
    let mut args = vec![os("-enc"), os("UTF-8"), os("-f"), os("1"), os("-l"), os(pages.to_string())];
    if cfg.keep_layout {
        args.insert(0, os("-layout"));
    }
    args.push(os(abs(pdf)));
    args.push(os("-"));
    let out = exec(cfg, Tool::Pdftotext, &args, Duration::from_secs(180))?;
    if !out.ok {
        bail!("pdftotext failed: {}", first_line(&out.stderr));
    }
    Ok(split_pages(&String::from_utf8_lossy(&out.stdout), pages))
}

/// `pdftotext` separates pages with form feeds.
pub fn split_pages(text: &str, pages: usize) -> Vec<String> {
    let mut v: Vec<String> = text.split('\u{c}').map(|p| p.trim().to_string()).collect();
    v.resize(pages, String::new());
    v
}

/// How big `pdftoppm` should draw a page.
#[derive(Clone, Copy, Debug)]
pub enum RenderSize {
    /// Width in pixels (height follows the page shape).
    Width(u32),
    /// Resolution in dots per inch.
    Dpi(u32),
}

/// Render page `page` (0-based) of a PDF to PNG bytes (`pdftoppm`).
pub fn render_pdf_page(cfg: &ToolCfg, pdf: &Path, page: usize, size: RenderSize) -> Result<Vec<u8>> {
    let tmp = TempDir::new()?;
    let root = tmp.0.join("page");
    let n = (page + 1).to_string();
    let mut args = vec![os("-png"), os("-singlefile"), os("-cropbox"), os("-f"), os(&n), os("-l"), os(&n)];
    match size {
        RenderSize::Width(w) => args.extend([os("-scale-to-x"), os(w.to_string()), os("-scale-to-y"), os("-1")]),
        RenderSize::Dpi(d) => args.extend([os("-r"), os(d.clamp(72, 600).to_string())]),
    }
    args.push(os(abs(pdf)));
    args.push(os(&root));
    let out = exec(cfg, Tool::Pdftoppm, &args, Duration::from_secs(120))?;
    if !out.ok {
        bail!("pdftoppm could not render page {}: {}", page + 1, first_line(&out.stderr));
    }
    std::fs::read(root.with_extension("png")).map_err(|_| anyhow!("pdftoppm produced no image for page {}", page + 1))
}

// ---------------------------------------------------------------------------------------------
// Tesseract
// ---------------------------------------------------------------------------------------------

/// OCR a PNG/JPEG image with Tesseract. `psm` is Tesseract's page segmentation mode
/// (3 = automatic page layout, 6 = one uniform block of text, 7 = a single line).
pub fn ocr_image_bytes(cfg: &ToolCfg, image: &[u8], ext: &str, psm: u8) -> Result<String> {
    let tmp = TempDir::new()?;
    let input = tmp.0.join(format!("in.{ext}"));
    std::fs::write(&input, image).map_err(|e| anyhow!("cannot write a temporary image: {e}"))?;
    let lang = if cfg.lang.trim().is_empty() { "eng" } else { cfg.lang.trim() };
    let args = vec![
        os(&input),
        os("stdout"),
        os("-l"),
        os(lang),
        os("--psm"),
        os(psm.to_string()),
        os("--dpi"),
        os(cfg.ocr_dpi.clamp(70, 600).to_string()),
        os("-c"),
        os("preserve_interword_spaces=1"),
    ];
    let out = exec(cfg, Tool::Tesseract, &args, Duration::from_secs(180))?;
    if !out.ok {
        let e = &out.stderr;
        let low = e.to_ascii_lowercase();
        if low.contains("traineddata") || low.contains("failed loading language") || low.contains("tessdata") {
            bail!(
                "Tesseract has no language data for \"{lang}\". Install it (the Windows installer lists languages) or change the OCR language in Settings. Details: {}",
                first_line(e)
            );
        }
        bail!("Tesseract failed (exit {}): {}", out.code.unwrap_or(-1), first_line(e));
    }
    Ok(clean_ocr(&String::from_utf8_lossy(&out.stdout)))
}

/// Every word with its position on the picture, in Tesseract's tab-separated form.
pub fn ocr_tsv(cfg: &ToolCfg, image: &[u8], ext: &str, psm: u8) -> Result<String> {
    let tmp = TempDir::new()?;
    let input = tmp.0.join(format!("in.{ext}"));
    std::fs::write(&input, image).map_err(|e| anyhow!("cannot write a temporary image: {e}"))?;
    let lang = if cfg.lang.trim().is_empty() { "eng" } else { cfg.lang.trim() };
    let args = vec![os(&input), os("stdout"), os("-l"), os(lang), os("--psm"), os(psm.to_string()), os("--dpi"), os(cfg.ocr_dpi.clamp(70, 600).to_string()), os("tsv")];
    let out = exec(cfg, Tool::Tesseract, &args, Duration::from_secs(180))?;
    if !out.ok {
        bail!("Tesseract failed (exit {}): {}", out.code.unwrap_or(-1), first_line(&out.stderr));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Tidy OCR output: unified line ends, no trailing blanks, at most one empty line in a row.
pub fn clean_ocr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut blank = 0;
    for line in s.replace('\r', "").replace('\u{c}', "\n").lines() {
        let l = line.trim_end();
        if l.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(l);
        out.push('\n');
    }
    out.trim().to_string()
}

// ---------------------------------------------------------------------------------------------
// Health check (Settings -> "Check tools")
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ToolStatus {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

/// Ask every program for its version, and Tesseract which languages it has.
pub fn check(cfg: &ToolCfg) -> Vec<ToolStatus> {
    let mut v = Vec::new();
    for (tool, flag) in [(Tool::Tesseract, "--version"), (Tool::Pdfinfo, "-v"), (Tool::Pdftotext, "-v"), (Tool::Pdftoppm, "-v")] {
        v.push(match exec(cfg, tool, &[os(flag)], Duration::from_secs(20)) {
            // Poppler prints its version on stderr, Tesseract on stdout (older ones on stderr).
            Ok(o) => {
                let text = if o.stdout.is_empty() { o.stderr.clone() } else { String::from_utf8_lossy(&o.stdout).into_owned() };
                let line = first_line(&text);
                ToolStatus { name: tool.name(), ok: o.ok || !line.is_empty(), detail: line }
            }
            Err(e) => ToolStatus { name: tool.name(), ok: false, detail: e.to_string() },
        });
    }
    if v[0].ok {
        let langs = list_languages(cfg);
        let wanted: Vec<&str> = cfg.lang.split('+').map(str::trim).filter(|l| !l.is_empty()).collect();
        v.push(match langs {
            Ok(have) => {
                let missing: Vec<&str> = wanted.iter().copied().filter(|l| !have.iter().any(|h| h == l)).collect();
                if missing.is_empty() {
                    ToolStatus { name: "OCR language", ok: true, detail: format!("{} available ({} installed)", cfg.lang, have.len()) }
                } else {
                    ToolStatus { name: "OCR language", ok: false, detail: format!("missing: {} — installed: {}", missing.join(", "), have.join(", ")) }
                }
            }
            Err(e) => ToolStatus { name: "OCR language", ok: false, detail: e.to_string() },
        });
    }
    v
}

pub fn list_languages(cfg: &ToolCfg) -> Result<Vec<String>> {
    let out = exec(cfg, Tool::Tesseract, &[os("--list-langs")], Duration::from_secs(20))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &out.stderr;
    Ok(text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("List of") && !l.contains(' ') && !l.contains(':')).map(str::to_string).collect())
}

/// True when both Poppler and Tesseract can be started (used to skip tests on machines without them).
pub fn available(cfg: &ToolCfg) -> bool {
    check(cfg).iter().take(4).all(|s| s.ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_split_on_form_feeds() {
        let v = split_pages("one\n\u{c}two\n\u{c}", 3);
        assert_eq!(v, ["one", "two", ""]);
        assert_eq!(split_pages("", 2), ["", ""]);
        assert_eq!(split_pages("a\u{c}b\u{c}c", 2).len(), 2);
    }

    #[test]
    fn ocr_text_is_tidied() {
        assert_eq!(clean_ocr("a  \r\n\r\n\r\n\r\nb\r\n\u{c}"), "a\n\nb");
        assert_eq!(clean_ocr("   \n"), "");
    }

    #[test]
    fn configured_paths_may_be_a_folder_or_the_program() {
        let dir = std::env::temp_dir();
        let cfg = ToolCfg { poppler_dir: dir.to_string_lossy().into(), tesseract: dir.to_string_lossy().into(), ..Default::default() };
        assert_eq!(program(&cfg, Tool::Pdftotext), dir.join(exe("pdftotext")));
        assert_eq!(program(&cfg, Tool::Tesseract), dir.join(exe("tesseract")));
        let cfg = ToolCfg { poppler_dir: "\"/opt/poppler/bin/pdftoppm\"".into(), ..Default::default() };
        assert!(program(&cfg, Tool::Pdfinfo).ends_with(exe("pdfinfo")));
        assert_eq!(program(&ToolCfg::default(), Tool::Tesseract), PathBuf::from("tesseract"));
    }

    #[test]
    fn missing_programs_give_an_install_hint() {
        let cfg = ToolCfg { tesseract: "/definitely/not/here/tesseract".into(), poppler_dir: "/definitely/not/here".into(), ..Default::default() };
        let e = ocr_image_bytes(&cfg, b"x", "png", 3).unwrap_err().to_string();
        assert!(e.contains("tesseract") && e.contains("Settings"), "{e}");
        let e = pdf_page_count(&cfg, Path::new("x.pdf")).unwrap_err().to_string();
        assert!(e.contains("pdfinfo") && e.contains("Poppler"), "{e}");
    }

    #[test]
    fn commands_time_out() {
        let mut c = if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", "6", "127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("5");
            c
        };
        let t = Instant::now();
        let e = run(&mut c, Duration::from_millis(300)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(3));
    }

    // The tests below use the real programs and are skipped when they are not installed.

    fn tools() -> Option<ToolCfg> {
        let cfg = ToolCfg::default();
        available(&cfg).then_some(cfg)
    }

    #[test]
    fn health_check_reports_versions_and_languages() {
        let Some(cfg) = tools() else { return };
        let st = check(&cfg);
        assert!(st.iter().all(|s| s.ok), "{st:?}");
        assert!(st.iter().any(|s| s.name == "OCR language" && s.ok), "{st:?}");
    }

    #[test]
    fn tesseract_reads_a_rendered_line_of_text() {
        let Some(cfg) = tools() else { return };
        use image::{GrayImage, Luma};
        // draw "HELLO" big with a 5x7 bitmap font: no font files needed
        const GLYPHS: [(&str, [&str; 7]); 4] = [
            ("H", ["X...X", "X...X", "X...X", "XXXXX", "X...X", "X...X", "X...X"]),
            ("E", ["XXXXX", "X....", "X....", "XXXX.", "X....", "X....", "XXXXX"]),
            ("L", ["X....", "X....", "X....", "X....", "X....", "X....", "XXXXX"]),
            ("O", [".XXX.", "X...X", "X...X", "X...X", "X...X", "X...X", ".XXX."]),
        ];
        let scale = 14;
        let word = ["H", "E", "L", "L", "O"];
        let mut img = GrayImage::from_pixel(6 * 5 * scale + 60, 7 * scale + 60, Luma([255]));
        for (k, ch) in word.iter().enumerate() {
            let rows = GLYPHS.iter().find(|(c, _)| c == ch).unwrap().1;
            for (ry, row) in rows.iter().enumerate() {
                for (rx, c) in row.chars().enumerate() {
                    if c == 'X' {
                        for dy in 0..scale {
                            for dx in 0..scale {
                                img.put_pixel(30 + (k * 6 + rx) as u32 * scale + dx, 30 + ry as u32 * scale + dy, Luma([0]));
                            }
                        }
                    }
                }
            }
        }
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let text = ocr_image_bytes(&cfg, &png, "png", 7).unwrap();
        assert!(text.to_ascii_uppercase().contains("HELLO"), "tesseract read {text:?}");
    }
}