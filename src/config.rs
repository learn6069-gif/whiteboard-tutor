use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Any OpenAI-compatible endpoint root, e.g. https://api.openai.com/v1 or http://localhost:11434/v1
    pub base_url: String,
    /// Falls back to the OPENAI_API_KEY environment variable when empty.
    pub api_key: String,
    /// OpenAI-compatible chat model. Vision-capable models can also receive the current page image.
    pub chat_model: String,
    /// Optional executable or folder override. Empty means resolve through PATH.
    pub tesseract_path: String,
    /// Optional Poppler bin folder or executable path. Empty means resolve through PATH.
    pub poppler_path: String,
    /// Tesseract language data, e.g. eng or eng+mal.
    pub ocr_language: String,
    /// Rasterization/OCR resolution.
    pub ocr_dpi: u32,
    /// Preserve table/column layout when extracting PDF text with Poppler.
    pub ocr_keep_layout: bool,
    /// Tell the model where labels, shapes and lines are on the page.
    pub figure_layout: bool,
    /// Ask for `response_format: json_object` when generating lessons.
    pub json_mode: bool,
    pub tts_enabled: bool,
    pub tts_model: String,
    pub tts_voice: String,
    pub tts_speed: f32,
    /// Use a separate endpoint/key for TTS (leave empty to reuse the chat endpoint).
    pub tts_base_url: String,
    pub tts_api_key: String,
    pub board_speed: f32,
    /// Let the tutor look things up online when it needs to.
    pub web_search: bool,
    /// Side of the existing content where a new lesson goes.
    pub lesson_side: String,
    /// Side used for side notes and summaries.
    pub notes_side: String,
    /// Tavily key; empty means search Wikipedia only.
    pub search_api_key: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".into(),
            api_key: String::new(),
            chat_model: "gpt-4o-mini".into(),
            tesseract_path: String::new(),
            poppler_path: String::new(),
            ocr_language: "eng".into(),
            ocr_dpi: 300,
            ocr_keep_layout: true,
            figure_layout: true,
            json_mode: true,
            tts_enabled: true,
            tts_model: "tts-1".into(),
            tts_voice: "alloy".into(),
            tts_speed: 1.0,
            tts_base_url: String::new(),
            tts_api_key: String::new(),
            board_speed: 1.0,
            web_search: false,
            lesson_side: "below".into(),
            notes_side: "right".into(),
            search_api_key: String::new(),
        }
    }
}

impl Config {
    pub fn tool_cfg(&self) -> crate::tools::ToolCfg {
        crate::tools::ToolCfg {
            tesseract: self.tesseract_path.clone(),
            poppler_dir: self.poppler_path.clone(),
            lang: if self.ocr_language.trim().is_empty() { "eng".into() } else { self.ocr_language.clone() },
            ocr_dpi: self.ocr_dpi.clamp(70, 600),
            keep_layout: self.ocr_keep_layout,
        }
    }

    fn path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("whiteboard-tutor").join("config.json"))
    }

    pub fn load() -> Self {
        let mut cfg: Config = Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if let Ok(url) = std::env::var("OPENAI_BASE_URL") {
            if cfg.api_key.is_empty() && !url.is_empty() {
                cfg.base_url = url;
            }
        }
        cfg
    }

    pub fn save(&self) -> std::io::Result<()> {
        let Some(p) = Self::path() else { return Ok(()) };
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&p, serde_json::to_string_pretty(self).unwrap_or_default())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn effective_key(&self) -> String {
        if !self.api_key.trim().is_empty() {
            self.api_key.trim().to_string()
        } else {
            std::env::var("OPENAI_API_KEY").unwrap_or_default()
        }
    }

    pub fn tts_endpoint(&self) -> (String, String) {
        let base = if self.tts_base_url.trim().is_empty() { &self.base_url } else { &self.tts_base_url };
        let key = if self.tts_api_key.trim().is_empty() {
            self.effective_key()
        } else {
            self.tts_api_key.trim().to_string()
        };
        (base.trim().trim_end_matches('/').to_string(), key)
    }

    /// Local servers (Ollama, LM Studio, ...) need no key.
    pub fn is_local(&self) -> bool {
        let u = self.base_url.to_ascii_lowercase();
        u.contains("localhost") || u.contains("127.0.0.1") || u.contains("[::1]")
    }

    pub fn is_ready(&self) -> bool {
        !self.effective_key().is_empty() || self.is_local()
    }
}
