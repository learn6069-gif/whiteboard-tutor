# Whiteboard Tutor

A native desktop AI tutor built with Rust and `egui`. Open a PDF, scanned worksheet, or image, ask a question, and get a step-by-step lesson drawn and narrated on an interactive whiteboard.

> **Important:** The language model is given extracted page text, not the original page image. Scanned pages and photos are processed locally with Tesseract OCR. OCR can make mistakes, so review or edit the extracted text before asking the tutor when accuracy matters.

## Features

- Open PDF documents and common image formats: PNG, JPEG, WebP, BMP, GIF, and TIFF.
- Extract PDF text and preserve page/column layout with Poppler.
- OCR scanned PDF pages, photographs, and selected page regions with Tesseract.
- Review and edit the text that will be sent to the model.
- Generate step-by-step whiteboard lessons from page content or a focused question.
- Draw mathematical expressions, graphs, plots, geometric figures, tables, diagrams, and annotations.
- Pan and zoom an effectively infinite whiteboard; use pen, highlighter, eraser, shapes, ruler, laser pointer, spotlight, and curtain tools.
- Ask follow-up questions about the current page or the whole document.
- Save and load lessons as JSON.
- Optional spoken narration (TTS) through an OpenAI-compatible API.
- Optional web lookup (Wikipedia by default, or Tavily when an API key is configured).
- Use a hosted OpenAI-compatible API or a local endpoint such as Ollama or LM Studio.

## Requirements

### Required to build

- Rust toolchain (stable), including `rustc` and `cargo`.
- A working native build environment for your operating system.

On Windows, install Rust using [rustup](https://rustup.rs/). If the Rust build reports missing Windows linker or SDK components, install the Visual Studio Build Tools with the **Desktop development with C++** workload, then reopen the terminal.

### Runtime tools for document processing

The application invokes these command-line programs:

| Tool | Programs used | Purpose |
|---|---|---|
| Poppler | `pdfinfo`, `pdftotext`, `pdftoppm` | PDF page information, text extraction, and page rendering |
| Tesseract OCR | `tesseract` | OCR for scanned pages, photographs, and selected regions |

They are external programs; this repository does not bundle their executables. Install them separately and make sure they are on `PATH`, or set their locations in the application's **Settings**.

## Windows setup (WinGet)

Open Windows Terminal or PowerShell. Check that WinGet is available:

```powershell
winget --version
```

Install Poppler:

```powershell
winget install -e --id oschwartz10612.Poppler
```

Install Tesseract OCR:

```powershell
winget install -e --id UB-Mannheim.TesseractOCR
```

Restart the terminal (and the application, if it was already open) so the updated environment can be detected.

### Verify the installations

```powershell
pdfinfo -v
pdftotext -v
pdftoppm -v
tesseract --version
```

If a command is not recognized, the program may not be on `PATH`. Add the folder containing the executable to your Windows `PATH`, sign out/restart the terminal, or enter the executable/folder path in **Settings**:

- **Tesseract path:** the full path to `tesseract.exe` (or its containing folder).
- **Poppler path:** the folder containing `pdfinfo.exe`, `pdftotext.exe`, and `pdftoppm.exe` (commonly a `Library\bin` or `bin` folder).

The application also checks common Windows installation locations, but configuring `PATH` or the Settings paths is the most reliable approach.

### OCR languages

The default OCR language is English (`eng`). Tesseract language data must be installed for every language you select. For example, `eng+mal` requests English and Malayalam. Set the language in **Settings**. If Tesseract reports that a language trained-data file is missing, install the matching `.traineddata` file in Tesseract's `tessdata` directory.

## Configure the AI model

The app uses an OpenAI-compatible chat API. Open **Settings** in the application and configure:

- **Base URL:** API root, for example `https://api.openai.com/v1`, or a local server URL such as `http://localhost:11434/v1`.
- **API key:** your provider's key. Local servers that do not require a key can be used without one.
- **Chat model:** the model identifier supported by your provider.
- **TTS settings:** enable/disable narration, choose the TTS model and voice, and optionally set a separate TTS endpoint and key.
- **OCR settings:** Tesseract path, Poppler path, OCR language, DPI, and PDF layout preservation.
- **Web search:** optional. Without a Tavily key, the app uses Wikipedia for its optional lookup; add a Tavily key to use Tavily search.

You can also provide the chat endpoint and key through environment variables:

```powershell
$env:OPENAI_BASE_URL = "https://api.openai.com/v1"
$env:OPENAI_API_KEY = "your-api-key"
```

Do not commit API keys, tokens, or personal configuration files to source control. The application stores its settings in the operating system's user configuration directory under `whiteboard-tutor/config.json`.

## Build and run

Clone or download the repository, then run these commands from the directory containing `Cargo.toml`:

```powershell
cargo check
cargo run
```

Build an optimized executable:

```powershell
cargo build --release
```

The release executable is placed under:

```text
target\release\whiteboard-tutor.exe
```

The default Cargo feature enables TTS playback. To build without the optional TTS feature:

```powershell
cargo build --release --no-default-features
```

On Linux, the optional audio feature may require ALSA development headers (for Debian/Ubuntu, commonly provided by `libasound2-dev`). Other native dependencies may vary by distribution.

## Basic workflow

1. Install Poppler and Tesseract, then launch Whiteboard Tutor.
2. Open a PDF or image, or drag a supported file into the application.
3. Select a page. For scanned pages, run OCR when prompted or use the OCR controls.
4. Open **Page text** to inspect and correct the extracted text if needed.
5. Enter an optional focus such as `Explain question 3` or `Derive this formula`.
6. Choose **Teach me this page** to generate a lesson.
7. Follow the animated drawing and narration on the board. Ask follow-up questions in the chat panel.
8. Save the lesson as JSON if you want to reopen it later.

## Troubleshooting

### PDF tools are missing

Check that `pdfinfo`, `pdftotext`, and `pdftoppm` run from a new terminal. If not, add Poppler's binary directory to `PATH` or set the Poppler path in Settings.

### Scanned pages produce no text

- Confirm that `tesseract --version` works.
- Confirm the selected OCR language is installed.
- Try increasing OCR DPI (the app clamps this setting to 70–600; 300 DPI is a useful starting point).
- Check that the scan/photo is sharp, well-lit, and not excessively skewed.
- Use the page-text editor to correct OCR errors manually.

### The model does not understand a diagram

The current lesson-generation prompt explains that the model receives extracted text rather than the page image. OCR may not capture labels, layout, arrows, or visual relationships in a diagram. Describe the diagram in the question or manually add/correct its text before generating the lesson.

### API or model errors

Check the provider's base URL, model identifier, API key, network access, and provider-specific rate limits. For local endpoints, confirm that the local model server is running and exposes an OpenAI-compatible API.

## Third-party software and asset notices

This project uses third-party Rust crates listed in `Cargo.toml` and `Cargo.lock`. Each crate remains under its own license; consult the crate's package metadata and upstream license for the applicable terms.

The bundled fonts have separate licenses, which are included alongside the font files:

| Asset | License | License notice |
|---|---|---|
| DejaVu Sans | Bitstream Vera license (with DejaVu changes in the public domain) | `assets/fonts/DejaVu-LICENSE.txt` |
| Kalam | SIL Open Font License 1.1 | `assets/fonts/OFL-Kalam.txt` |
| Patrick Hand | SIL Open Font License 1.1 | `assets/fonts/OFL-PatrickHand.txt` |

Poppler and Tesseract are external runtime tools, not bundled application code. They are distributed by their respective projects under their own licenses. Installing or using them does not change the license of this repository. Review the license and notices supplied with the exact binaries you install.

## License

The application source code is licensed under the MIT License. See [`LICENSE`](LICENSE).

Third-party assets and external tools are **not** relicensed by the project's MIT license. Their original notices and license terms continue to apply.
