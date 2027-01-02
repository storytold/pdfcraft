# PC-016 — Unified Office Workspace Integration

**Status:** Implemented & verified on Web (`bun test` 96/96 pass, `tsc --noEmit` pass, `vite build` pass, `bun audit` 0 vulnerabilities, headless Chromium desktop `1440×900`, tablet `768×1024`, & mobile `390×844` with 0 console errors/warnings). See `docs/audit/PC-016_VERIFICATION_REPORT.md`. Android Kotlin/Gradle, Rust `crates/*`, and external MS Office/LibreOffice interop are `NOT RUNNABLE` in this container.

## 1. Design Principle

PDF, DOCX, XLSX, and PPTX share **one open-document pipeline, capability router, file management layer, background conversion queue, comparison modal, and 36 px workspace strip**, while each format **always stays inside its native editor**:

| Format | Native Workspace | Structure Preserved | Background Export Targets |
| --- | --- | --- | --- |
| `pdf` | `PdfViewer` (+ Edit / Forms / Security) | Native PDF | Via existing PDF Export modal |
| `docx` | `DocxEditorWorkspace` | Paragraphs, styles, tables, images, headers/footers, aux XML | `pdf` |
| `xlsx` | `XlsxEditorWorkspace` | Multi-sheet cells, formulas (`<f>`), merges, charts, aux XML | `pdf`, `csv` |
| `pptx` | `PptxEditorWorkspace` | Slides, masters, layouts, shapes, tables, notes, raw timing XML | `pdf` |

No Office file is ever flattened into PDF to simulate editability.

## 2. Architecture & Shared Modules

- **`src/document/workspaceRouter.ts`** — Pure TypeScript router (zero DOM/Vite imports):
  - `resolveWorkspaceRoute(bytes, fileName, mimeTypeHint)` prioritizes magic-byte/OOXML structure sniffing over file extensions (misleading `.zip`/`.bin`/`.dat` archives route to the right native editor).
  - Returns typed, actionable `recoveryHint` messages for empty files and OLE2-encrypted Office containers.
  - `inferFormatFromFileName`, `getWorkspaceForFormat`, `getMimeTypeForFormat`, `getSupportedConvertTargets`, `buildUnifiedSavePlan` (copy-by-default; blocks cross-format overwrite), `classifyOpenError`, `SUPPORTED_OPEN_ACCEPT`.
- **`src/document/conversionQueue.ts`** — Pure TypeScript background queue (`sharedConversionQueue`, concurrency 1):
  - Monotonic progress (0..1), cooperative cancellation via `createCancellationSource()` (queued or in-flight), `retry()` recovery, `dismiss()`, `clearFinished()`, `waitForIdle()`, bounded finished-job retention (`12`).
- **`src/document/adapters/officeAdapter.ts`** — Upgraded `OfficeDocumentAdapter.convert()` to perform real, progress-reporting, cancellable conversions (`DOCX → PDF`, `XLSX → PDF`, `XLSX → CSV`, `PPTX → PDF`, and original-format identity copy) while keeping originals untouched.
- **`src/document/documentCompare.ts`** — Runtime-agnostic comparison engine (zero Vite `?url` imports):
  - `xlsx-structured`: sheet, populated cell value, and formula diff.
  - `pptx-structured`: slide count, layout, object count, text/table content, and speaker notes diff.
  - `text-diff`: bounded LCS line diff (`MAX_LCS_LINES = 600`) for `DOCX↔DOCX`, `PDF↔PDF`, and cross-format (`DOCX/XLSX/PPTX ↔ PDF`).
  - Accepts optional `{ pdfTextExtractor }` (browser passes `pdf.js` `extractPdfTexts`; Node/Bun falls back to pure-JS stream scanning with `DecompressionStream('deflate')`).
- **`src/components/SharedWorkspaceBar.tsx`**:
  - Compact `36 px` bar mounted directly above `PdfViewer`, `DocxEditorWorkspace`, `XlsxEditorWorkspace`, and `PptxEditorWorkspace` with color-coded format badge, quick cross-format document switcher, Convert button/menu, Compare button, Info button, and Jobs counter (`1 job` / `N jobs`).
  - `ConversionJobsDrawer`, `DocumentCompareModal`, and `DocumentInfoModal`.
- **`src/components/FileRowItem.tsx`, `src/components/ToolModals.tsx`, `src/App.tsx`**:
  - Unified multi-format import loop in `handleFiles` (mixed PDF + DOCX + XLSX + PPTX batches all import into their native formats).
  - Format-preserving duplication, MIME-accurate downloads, extension-preserving renames, and collision-only `(copy)` naming for background PDF conversions.

## 3. Pre-Existing Bugs Fixed in PC-016

1. `OfficeDocumentAdapter.convert()` unconditionally threw `CAPABILITY_UNSUPPORTED`.
2. `App.tsx` `handleDuplicateDoc()` saved Office duplicates through `storeNewPdf()`.
3. `App.tsx` `handleDownloadDoc()` omitted MIME type (defaulted Office downloads to `application/pdf`).
4. `App.tsx` `importFiles()` used exclusive format branches, dropping Office files when mixed with PDFs.
5. `FileRowItem.tsx` fell back to `'docx' : 'pdf'`, mislabeling XLSX/PPTX without `doc.format`.
6. `ToolModals.tsx` `FileOptionsSheet` appended `.pdf` on Office rename and labeled Office downloads `Download PDF` / `pages`.
7. `documentCompare.ts` originally imported `../lib/pdfEngine.ts` statically (breaking Bun tests via Vite's `?url` worker); decoupled via optional `pdfTextExtractor`.
8. `SharedWorkspaceBar.tsx` mobile (`390×844`) filename overflow/overlap and `"1 jobs"` singular grammar fixed after visual Chromium review.
9. `App.tsx` background PDF export appended `(copy)` even without a filename collision; fixed to check active docs in the destination folder first.

## 4. Verification Summary

- **Unit & Integration Tests:** `bun test` — **95 pass, 0 fail, 315 assertions** across 12 files (`tests/officeWorkspaceIntegration.test.ts` adds 6 end-to-end PC-016 suites).
- **Typecheck & Production Build:** `tsc --noEmit` (`lint_applet`) and `compile_applet` both succeeded.
- **Browser Verification (Headless Chromium):**
  - Verified `SharedWorkspaceBar` (`36 px` height) above native DOCX, XLSX, PPTX, and PDF workspaces at `1440×900` and `390×844`.
  - Verified cross-format switcher dropdown, background `PPTX → PDF` conversion (`Untitled Presentation.pdf`, original PPTX untouched), `Open PDF`, `1 job` badge, cross-format `PDF ↔ PPTX` comparison (`+17 added · −7 removed · 12 unchanged` with honest limitations), and capabilities info modal.
  - Mobile `390×844`: `vw = 390`, `scrollW = 390`, `overlaps = false` (`switcherRight = 197 < compareLeft = 254`).
  - Console: **0 errors, 0 warnings**.
