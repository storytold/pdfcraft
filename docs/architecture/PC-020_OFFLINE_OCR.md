# PC-020: Fully Offline OCR Architecture & Test Corpus

**Status:** Verified on Web (`bun test` **132/132 pass** across 16 files, `bun audit` 0 vulnerabilities, `compile_applet` + `lint_applet` pass, Chromium desktop/tablet/phone/offline verified). Android Kotlin policy mirror written & hardened (`NOT RUNNABLE` here due to missing JDK/Gradle). Zero cloud APIs and zero silent model downloads.

## Modules

| Module | Responsibility |
| :--- | :--- |
| `src/ocr/ocrModel.ts` | Language-pack registry (`eng`, `hin`, `guj`, extensible catalog), strict local `.pcocr` / `.traineddata` pack validation with SHA-256 integrity hashing, low-memory budget policy, page-range parsing, Levenshtein CER/WER accuracy scorer, and `pdf-lib` searchable PDF builder (`opacity: 0` invisible text layer + WinAnsi Unicode disclosure). |
| `src/ocr/ocrEngine.ts` | Zero-dependency offline OCR engine reusing PC-019 adaptive B&W preprocessing, clean-room 5×7 bitmap Latin (`eng`) template bank, horizontal/vertical projection line/word/glyph segmentation, 16×16 normalized cosine+IoU+aspect matching with confidence scores, and cooperative sequential `runOcrBatchJob` with cancellation & memory release callback. |
| `src/ocr/ocrBrowserBridge.ts` | IndexedDB local language-pack storage (`pdfcraft_ocr_packs_v1`), runtime multi-font ASCII canvas template builder (generic `sans-serif`/`monospace`/`serif`, zero Adobe assets, zero network calls), and sequential low-memory `pdf.js` page renderer (`canvas.width = 0` cleanup). |
| `src/components/OcrWorkspace.tsx` | Responsive Offline OCR Studio: source picker (device PDF/images or PdfCraft library), explicit language-pack manager (`eng`, `hin`, `guj` + extensible imports), page-range & memory-profile display, live progress & cancel, confidence-colored bounding boxes, editable text correction panel, copy/TXT export, and direct Save Searchable PDF to library. |
| `apps/pdfcraft-android/android/feature/ocr/` | Kotlin policy mirror (`OfflineOcrPolicy.kt` + `OfflineOcrPolicyTest.kt`) enforcing zero silent downloads, pack gating, low-memory caps, page ranges, and confidence thresholds. |
| `tests/offlineOcr.test.ts` | Automated test suite for language gating, pack validation, corpus accuracy (CER/WER), batch cancellation, low-memory buffer release, and searchable PDF generation. |

## Priority Language Status (Honest Disclosure)

| Language | Code | Script | Status | Assets Required |
| :--- | :---: | :--- | :--- | :--- |
| English | `eng` | Latin | **Built-in basic** (`pdfcraft-glyph-eng-v1`) | Works offline for crisp printed Latin ASCII. Native `eng.traineddata` recommended for stylized fonts/handwriting. |
| Hindi | `hin` | Devanagari | **Assets required** (NOT claimed supported) | Explicitly import `hin.traineddata` (native Tesseract 5 engine) or verified `hin.pcocr` pack. |
| Gujarati | `guj` | Gujarati | **Assets required** (NOT claimed supported) | Explicitly import `guj.traineddata` (native Tesseract 5 engine) or verified `guj.pcocr` pack. |

## Documented Synthetic English Corpus Results (`bun test tests/offlineOcr.test.ts`)

| Sample | Conditions | Char Accuracy | Word Accuracy | CER | Avg Confidence | Latency |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: |
| `clean-memo` | Clean printed uppercase Latin (3 lines) | **100.0%** | **100.0%** | 0.0% | 98% | 81.2 ms |
| `receipt-totals` | Dates, decimals & currency symbols (4 lines) | **100.0%** | **100.0%** | 0.0% | 99% | 76.8 ms |
| `shadowed-low-light` | Dim illumination + diagonal shadow gradient | **100.0%** | **100.0%** | 0.0% | 99% | 9.9 ms |
| **Overall** | **3 synthetic pages (built-in 5×7 font)** | **100.0%** | **100.0%** | **0.0%** | **98.7%** | — |

> **Scope note:** The 100% score above applies strictly to the synthetic printed dot-matrix English corpus produced by `renderBitmapTextScene`. Real-world camera photos, serif/proportional fonts, cursive handwriting, curved book pages, Hindi (`hin`), and Gujarati (`guj`) are **not** covered by that score and require native Tesseract 5 (`tessdata_fast`) models plus real-document corpora.

## Engine Evaluation

See `docs/audit/OCR_ENGINE_EVALUATION.md`.
