# PC-017 — Universal Offline Document Conversion

**Status:** Implemented & verified on Web (`bun test` 102/102 pass across 13 files, `tsc --noEmit` pass, `vite build` pass, headless Chromium desktop `1440×900`, tablet `768×1024`, & phone `390×844` with 0 console errors/warnings). Android Kotlin/Gradle (`ConversionPipelinePolicy.kt`), Rust targets, and MS Office/LibreOffice interop are `NOT RUNNABLE` in this container.

## 1. Supported Formats (Zero Cloud Services)

**All 11 Input Formats:** `DOCX`, `XLSX`, `PPTX`, `TXT`, `CSV`, `Markdown`, `HTML`, `JPG`, `PNG`, `WebP`, `PDF`.

| Output Target | Supported Inputs | Notes |
| --- | --- | --- |
| `pdf` | All 11 formats | Supports page-range, page size (`auto`/`letter`/`a4`/`legal`), orientation, margins (`0..144 pt`), and compression (`none`/`balanced`/`compact` via object streams). |
| `original` | All 11 formats | Byte-exact copy preserving source file unchanged. |
| `png` / `jpg` / `webp` | `pdf`, `jpg`, `png`, `webp` | Uses local `pdf.js` + HTML5 canvas transcoder honoring `imageQuality` and `compression` scale; fails honestly if canvas bridge unavailable. |
| `txt` | `docx`, `xlsx`, `pptx`, `pdf`, `txt`, `csv`, `markdown`, `html` | Plain reading-order extraction (HTML scripts/styles stripped; PDF hex & literal string fallback outside browser). |
| `csv` | `xlsx`, `csv`, `html` | RFC 4180 quoting; multi-sheet XLSX exports selected sheet with warning; HTML extracts first `<table>`. |

## 2. Key Modules

- `src/conversion/conversionModel.ts` — Pure TS model (zero DOM/Vite imports): options, `parseConversionPageRange`, `getPageDimensionsPt`, `buildConversionPreview`, `buildFidelityReport`, `buildBatchConversionSummary`, and `NEVER_PERFECT_DISCLAIMER`.
- `src/conversion/conversionPipeline.ts` — Pure TS offline execution pipeline with `validateConversionOutput` (`%PDF-` + `pdf-lib` parse, OOXML re-parse, image headers/dimensions, CSV row check, UTF-8 text check), HTML XSS/script stripping, and honest fidelity reports (`preserved`, `approximated`, `dropped`, `unsupported`, `sizeRatio`).
- `src/conversion/browserBridges.ts` — Browser-only `pdf.js` multi-page rasterizer and HTML5 canvas transcoder (opens PDF once per batch, releases canvas memory).
- `src/components/UniversalConverterModal.tsx` — Responsive batch converter UI with queue from device or library, settings, live dashed-margin layout preview, progress bars, cancel, retry, re-run, expandable fidelity reports, download, and `docsRef`-safe `Save copy`.
- `src/document/documentCompare.ts` — Upgraded fallback PDF text extractor to decode hex strings (`<...> Tj`/`TJ`) used by `pdf-lib`, keeping bounded `FlateDecode` safety (`2 MiB`/`8 MiB`).
- `apps/pdfcraft-android/android/feature/convert/ConversionPipelinePolicy.kt` (+ `ConversionPipelinePolicyTest.kt`) — Pure Kotlin policy mirror (uncompiled in this container).
- `tests/universalConversion.test.ts` — Golden-file tests covering all 11 input formats, layout geometry, page-range extraction, XSS stripping, output validation, error recovery, cancellation, and fidelity disclaimers.

## 3. Honesty & Limitations

- Never claims pixel-identical conversion across Microsoft Office, LibreOffice, or Adobe Acrobat.
- Source files are never mutated or overwritten.
- `HTML → PDF` strips `<script>`, `<style>`, `<iframe>`, `<object>`, `<embed>`, and remote resources.
- `DOCX/XLSX/PPTX → PDF` flattens dynamic formulas, animations, SmartArt, and unsupported Office features; exact limitations appear in each expandable Fidelity Report.
- `WebP → PDF` and `PDF → PNG/JPG/WebP` require a local browser canvas bridge.
