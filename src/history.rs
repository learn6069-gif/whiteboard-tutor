//! Per-document history. Opt-in: nothing is written until the student clicks "Save history".
//! Stored in its own folder (`<config dir>/whiteboard-tutor/history/`), never in config.json,
//! so API URLs and keys stay separate from study data.
//!
//! Cargo.toml: sha2 = "0.10"  (serde, serde_json, dirs are already used)
//! main.rs:    mod history;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

// ------------------------------------------------------------ fingerprint

/// Everything used to recognise "the same document" again.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Fingerprint {
    /// SHA-256 of the file bytes (several files: hash of their hashes). Strongest key.
    pub sha256: String,
    pub file_name: String,
    pub size: u64,
    pub pages: usize,
    pub title: String,
    pub author: String,
    pub creator: String,
    pub producer: String,
    /// Raw `CreationDate` / `ModDate` text from `pdfinfo`.
    pub created: String,
    pub modified: String,
}

impl Fingerprint {
    /// Hash and measure the files. Call on a worker thread: it reads the whole file.
    pub fn of_files(paths: &[PathBuf], pages: usize) -> std::io::Result<Self> {
        let mut outer = Sha256::new();
        let mut size = 0u64;
        for p in paths {
            let mut f = std::fs::File::open(p)?;
            let mut h = Sha256::new();
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                size += n as u64;
                h.update(&buf[..n]);
            }
            outer.update(h.finalize());
        }
        let name = paths
            .first()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        Ok(Fingerprint { sha256: hex(&outer.finalize()), file_name: name, size, pages, ..Default::default() })
    }

    /// Fill the metadata from the text printed by `pdfinfo file.pdf` (Poppler).
    pub fn with_pdfinfo(mut self, text: &str) -> Self {
        for line in text.lines() {
            let Some((k, v)) = line.split_once(':') else { continue };
            let v = v.trim().to_string();
            match k.trim() {
                "Title" => self.title = v,
                "Author" => self.author = v,
                "Creator" => self.creator = v,
                "Producer" => self.producer = v,
                "CreationDate" => self.created = v,
                "ModDate" => self.modified = v,
                _ => {}
            }
        }
        self
    }

    /// Short stable id used as the file name of the saved history.
    pub fn id(&self) -> String {
        if self.sha256.is_empty() {
            format!("nohash-{}", sanitize(&self.file_name))
        } else {
            self.sha256.chars().take(24).collect()
        }
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Match {
    None,
    /// Same name/size/page count only. Never loaded automatically; shown as "possible match".
    Weak,
    /// Same creation + modification stamps, page count and every metadata field both sides have.
    Metadata,
    /// Same bytes.
    Exact,
}

impl Match {
    /// Only these may be applied without the student choosing.
    pub fn is_automatic(self) -> bool {
        self >= Match::Metadata
    }
}

/// Strict, ordered comparison: hash first, then the most unique metadata, then the weak keys.
pub fn compare(a: &Fingerprint, b: &Fingerprint) -> Match {
    if !a.sha256.is_empty() && a.sha256 == b.sha256 {
        return Match::Exact;
    }
    let same = |x: &str, y: &str| x.trim() == y.trim();
    // A re-saved copy has different bytes but keeps its creation date; both stamps must be present.
    if !a.created.is_empty()
        && !a.modified.is_empty()
        && same(&a.created, &b.created)
        && same(&a.modified, &b.modified)
        && a.pages == b.pages
        && [(&a.title, &b.title), (&a.author, &b.author), (&a.creator, &b.creator), (&a.producer, &b.producer)]
            .iter()
            .all(|(x, y)| x.is_empty() || y.is_empty() || same(x, y))
    {
        return Match::Metadata;
    }
    if !a.file_name.is_empty() && a.file_name == b.file_name && a.size == b.size && a.pages == b.pages && a.pages > 0 {
        return Match::Weak;
    }
    Match::None
}

// ------------------------------------------------------------ progress data

/// Colour code for a weak-area mark on the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mark {
    /// Needs work.
    Red,
    /// Shaky.
    Amber,
    /// Understood.
    Green,
}

impl Mark {
    pub fn rgb(self) -> [u8; 3] {
        match self {
            Mark::Red => [220, 60, 60],
            Mark::Amber => [235, 160, 30],
            Mark::Green => [50, 160, 80],
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Mark::Red => "needs work",
            Mark::Amber => "shaky",
            Mark::Green => "understood",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Area {
    /// Page of the document this lesson area belongs to (0-based).
    pub page: usize,
    pub mark: Mark,
    /// Board rectangle [x0, y0, x1, y1] in board units; None = the whole lesson on that page.
    pub rect: Option<[f32; 4]>,
    pub note: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PageStats {
    pub seconds: u64,
    pub lessons: u32,
    pub questions: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DocHistory {
    pub version: u32,
    pub fingerprint: Fingerprint,
    /// Unix seconds of the last manual save.
    pub saved_at: u64,
    /// So the student can continue where they stopped (0-based).
    pub last_page: usize,
    pub pages: BTreeMap<usize, PageStats>,
    pub areas: Vec<Area>,
    /// Serialized `Lesson` values (kept as JSON so this module needs no UI/lesson types).
    pub lessons: Vec<Value>,
    pub notes: Vec<String>,
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ------------------------------------------------------------ store

pub fn dir() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("whiteboard-tutor").join("history"))
}

pub struct Entry {
    pub path: PathBuf,
    pub history: DocHistory,
}

/// All saved histories, newest first. Unreadable files are skipped.
pub fn list() -> Vec<Entry> {
    let Some(d) = dir() else { return vec![] };
    let mut v: Vec<Entry> = std::fs::read_dir(d)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| {
            let h: DocHistory = serde_json::from_str(&std::fs::read_to_string(&p).ok()?).ok()?;
            Some(Entry { path: p, history: h })
        })
        .collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.history.saved_at));
    v
}

/// Manual save / update. Overwrites the history with the same id.
pub fn save(h: &mut DocHistory) -> std::io::Result<PathBuf> {
    let d = dir().ok_or_else(|| std::io::Error::other("no config folder"))?;
    std::fs::create_dir_all(&d)?;
    h.version = 1;
    h.saved_at = now();
    let p = d.join(format!("{}.json", h.fingerprint.id()));
    std::fs::write(&p, serde_json::to_string_pretty(h).unwrap_or_default())?;
    Ok(p)
}

pub fn delete(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path)
}

pub struct Found {
    /// Set only when exactly one saved history matches Exact/Metadata: safe to load without asking.
    pub auto: Option<Entry>,
    /// Everything else that could be the same document, best first (for the student to choose).
    pub candidates: Vec<(Match, Entry)>,
}

/// Look for saved history for the document that was just opened.
pub fn find(fp: &Fingerprint) -> Found {
    let mut hits: Vec<(Match, Entry)> = list()
        .into_iter()
        .filter_map(|e| {
            let m = compare(fp, &e.history.fingerprint);
            (m != Match::None).then_some((m, e))
        })
        .collect();
    hits.sort_by_key(|(m, _)| std::cmp::Reverse(*m));
    let strong = hits.iter().filter(|(m, _)| m.is_automatic()).count();
    let best_exact = hits.iter().filter(|(m, _)| *m == Match::Exact).count();
    // One exact hit wins even if a metadata hit also exists; otherwise the strong hit must be unique.
    let auto = if best_exact == 1 || (best_exact == 0 && strong == 1) {
        let e = hits.remove(0);
        Some(e.1)
    } else {
        None
    };
    Found { auto, candidates: hits }
}

// ------------------------------------------------------------ whole-lesson bundle

pub const BUNDLE_FORMAT: &str = "whiteboard-tutor-bundle";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bundle {
    pub format: String,
    pub version: u32,
    /// true = carries per-document progress and may only be imported into the matching document.
    pub per_document: bool,
    pub fingerprint: Option<Fingerprint>,
    pub last_page: usize,
    pub lessons: Vec<Value>,
    pub notes: Vec<String>,
    /// Present only when `per_document` is true.
    pub progress: Option<DocHistory>,
}

pub fn export_bundle(h: &DocHistory, per_document: bool) -> String {
    let b = Bundle {
        format: BUNDLE_FORMAT.into(),
        version: 1,
        per_document,
        fingerprint: per_document.then(|| h.fingerprint.clone()),
        last_page: h.last_page,
        lessons: h.lessons.clone(),
        notes: h.notes.clone(),
        progress: per_document.then(|| h.clone()),
    };
    serde_json::to_string_pretty(&b).unwrap_or_default()
}

pub struct Imported {
    pub lessons: Vec<Value>,
    pub notes: Vec<String>,
    pub last_page: usize,
    /// Progress/weak areas, only for a per-document bundle that matched.
    pub progress: Option<DocHistory>,
}

/// `open` is the fingerprint of the document currently open, if any.
pub fn import_bundle(json: &str, open: Option<&Fingerprint>) -> Result<Imported, String> {
    let b: Bundle = serde_json::from_str(json).map_err(|e| format!("not a lesson bundle: {e}"))?;
    if b.format != BUNDLE_FORMAT {
        return Err("this JSON is not a Whiteboard Tutor bundle".into());
    }
    if b.per_document {
        let want = b.fingerprint.as_ref().ok_or("bundle has no document fingerprint")?;
        let have = open.ok_or("this bundle belongs to a specific document: open that document first")?;
        if !compare(have, want).is_automatic() {
            return Err("this bundle belongs to a different document than the one open".into());
        }
        Ok(Imported { lessons: b.lessons, notes: b.notes, last_page: b.last_page, progress: b.progress })
    } else {
        // No per-document data: loads anywhere, and the page position is not trusted.
        Ok(Imported { lessons: b.lessons, notes: b.notes, last_page: 0, progress: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(sha: &str) -> Fingerprint {
        Fingerprint {
            sha256: sha.into(), file_name: "a.pdf".into(), size: 10, pages: 3,
            created: "c1".into(), modified: "m1".into(), producer: "p".into(), ..Default::default()
        }
    }

    #[test]
    fn tiers() {
        assert_eq!(compare(&fp("x"), &fp("x")), Match::Exact);
        assert_eq!(compare(&fp("x"), &fp("y")), Match::Metadata);
        let mut other = fp("y");
        other.modified = "m2".into();
        assert_eq!(compare(&fp("x"), &other), Match::Weak);
        other.file_name = "b.pdf".into();
        assert_eq!(compare(&fp("x"), &other), Match::None);
    }

    #[test]
    fn bundle_rules() {
        let h = DocHistory { fingerprint: fp("x"), notes: vec!["n".into()], ..Default::default() };
        let with = export_bundle(&h, true);
        assert!(import_bundle(&with, None).is_err());
        assert!(import_bundle(&with, Some(&fp("z"))).is_ok()); // metadata match
        assert!(import_bundle(&with, Some(&fp("q").with_pdfinfo("Title: other"))).is_ok());
        let mut diff = fp("q");
        diff.created = "zzz".into();
        assert!(import_bundle(&with, Some(&diff)).is_err());
        let without = export_bundle(&h, false);
        assert_eq!(import_bundle(&without, None).unwrap().notes.len(), 1);
    }

    #[test]
    fn pdfinfo() {
        let f = Fingerprint::default().with_pdfinfo("Title:          T\nCreationDate:   Mon Jan  1 10:00:00 2024\nPages:          3");
        assert_eq!(f.title, "T");
        assert_eq!(f.created, "Mon Jan  1 10:00:00 2024");
    }
}
