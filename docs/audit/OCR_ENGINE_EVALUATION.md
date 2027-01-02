# PC-020: Offline OCR Engine Evaluation

**Date:** 2027-01-01  
**Constraint:** Strictly offline on-device OCR; **no silent downloads**; no cloud OCR APIs; honest language gating (`eng`, `hin`, `guj`).  
**Scope:** Native Android (Kotlin/Rust), Web (Browser/WASM/TS), Play Store & F-Droid distribution.

---

## 1. Candidate Comparison

| Engine | License | F-Droid / Play Store | English (`eng`) | Hindi (`hin`) | Gujarati (`guj`) | Binary / Model Footprint | Offline Privacy | Maintenance & Maturity |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Tesseract 5 (`LSTM` / `tessdata_fast`)** | Apache-2.0 | **Yes / Yes** | Strong | Strong | Strong | Native `.so` ~6–10 MB per ABI; `eng` ~4.1 MB, `hin` ~1.0–1.7 MB, `guj` ~0.9–1.9 MB | 100% offline | Very high (widely packaged, stable C++ ABI) |
| **PaddleOCR (PP-OCRv4 mobile ONNX / ncnn)** | Apache-2.0 | Possible (heavy build) / Yes | Strong | Good (Devanagari model) | Partial / extra custom model | Runtime ~15–25 MB + det/rec models ~10–20 MB | 100% offline | High (rapidly updated; heavier Android build) |
| **`ocrs` (pure Rust)** | MIT / Apache-2.0 | **Yes / Yes** | Good | **Not yet** | **Not yet** | Small (~3–5 MB runtime + compact ONNX-free weights) | 100% offline | Active, early-stage script coverage |
| **Google ML Kit Text Recognition v2** | Proprietary GMS | **No / Yes** | Strong | Strong (bundled/Play Services) | Limited/Play download | ~2–16 MB + Play Services | May download models dynamically | Rejected: violates F-Droid & explicit offline pack rule |
| **PdfCraft Built-in Glyph Engine (Web TS)** | Project (`MIT OR Apache-2.0`) | **Yes / Yes** | **Basic printed Latin** (no external assets) | **Unsupported (pack required)** | **Unsupported (pack required)** | `< 20 KB` JS, zero network/WASM | 100% offline | Clean-room fallback & pack-importer harness |

---

## 2. Priority Language Asset Matrix

| Priority | Language | ISO 639-3 | Script | Required Native Asset (`tessdata_fast`) | Current Web Repo Status | Honest Support Claim |
| :---: | :--- | :---: | :--- | :--- | :--- | :--- |
| 1 | **English** | `eng` | Latin | `eng.traineddata` (~4.1 MB, Apache-2.0) | Built-in basic printed Latin glyph templates (`pdfcraft-glyph-eng-v1`) | **Basic offline printed English verified** (full multi-font/handwriting accuracy requires `eng.traineddata` via native engine) |
| 2 | **Hindi** | `hin` | Devanagari | `hin.traineddata` (~1.0–1.7 MB, Apache-2.0) | **Assets not bundled in repo** | **Not yet supported** — requires explicit user import of `hin.traineddata` (native Android/Rust) or `hin.pcocr` pack + corpus verification |
| 3 | **Gujarati** | `guj` | Gujarati | `guj.traineddata` (~0.9–1.9 MB, Apache-2.0) | **Assets not bundled in repo** | **Not yet supported** — requires explicit user import of `guj.traineddata` (native Android/Rust) or `guj.pcocr` pack + corpus verification |

> **Policy:** OCR language packs must be explicitly bundled at build time (with `ATTRIBUTION.toml` SHA-256 verification) or manually imported by the user from local storage. Silent background downloads are strictly forbidden.

---

## 3. Recommended Production Architecture

1. **Android / Rust (`crates/ocr`):** Adopt **Tesseract 5 (`tessdata_fast`, Apache-2.0)** behind an abstract `OcrEngine` trait, compiling only `eng` by default (optional build flavor or explicit user-imported pack files for `hin` and `guj`). Verify every pack's SHA-256 before loading and run recognition on a dedicated background worker (`WorkManager`) with per-page memory release and cancellation.
2. **Searchable PDF Font Embedding:** Standard PDF Helvetica (`WinAnsi`) cannot encode Devanagari (`hin`) or Gujarati (`guj`) glyphs. Native Android/Rust builds **must** embed an OFL-1.1 Unicode font subset (e.g., `Noto Sans Devanagari` / `Noto Sans Gujarati` via `craft-fonts`, **never Adobe-installed copies per `AGENTS.md §1.1`**) when generating searchable Indic PDFs. On Web, unsupported non-WinAnsi characters trigger an explicit disclosure warning instead of crashing or silently dropping text.
3. **Web App (Zero-Dependency Offline Runtime):** Ship the built-in basic Latin (`eng`) printed-text OCR engine plus a strict local **Language Pack Importer** (`.pcocr` JSON template packs and `.traineddata` container verification stored in IndexedDB). Full-fidelity Indic recognition on Web can later plug in self-hosted `tesseract.js` WASM + local verified packs once approved through dependency/license review.

---

## 4. Risks & Open Gates Before Full Multi-Script Release

- **Android/Rust Compilation (`NOT RUNNABLE` here):** Cross-compiling `libtesseract` + `leptonica` for `arm64-v8a`, `armeabi-v7a`, and `x86_64` with 16 KB ELF page alignment must be validated in Android CI.
- **Indic Ligature & Matra Accuracy:** Devanagari (`hin`) and Gujarati (`guj`) shirorekha/conjunct glyphs cannot be segmented reliably with naive Latin vertical-projection splitting; real LSTM sequence recognition (`Tesseract 5`) and verified Indic test corpora are required before enabling those languages as supported.
- **Degraded Scans:** Heavy skew, blur, curved book spines, and handwritten scripts reduce accuracy; routing pages through the PC-019 scanner (deskew + illumination flattening + adaptive B&W) measurably improves recognition.
