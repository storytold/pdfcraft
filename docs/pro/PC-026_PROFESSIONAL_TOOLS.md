# PC-026: Professional PdfCraft Tools

**Status:** Implemented & Web Companion Verified (2027-01-02)  
**Scope:** Fully offline professional document toolkit spanning `Organize`, `Optimize`, `Security`, and `Review`.

## 1. Architecture & Tool Inventory

All 16 tools are cataloged in `src/pro/proToolsTypes.ts` (`PRO_TOOLS_CATALOG`), backed by the pure offline engine in `src/pro/proToolsEngine.ts` (built on `pdf-lib`, `src/pdfCore.ts`, `src/editModel.ts`, and `src/sync/syncSecurity.ts`), and surfaced through `src/components/ProfessionalToolkitModal.tsx` and `src/components/ToolsView.tsx`.

| Group | Tool | Implementation |
| --- | --- | --- |
| Organize | Merge | Handoff to `CombineModal` |
| Organize | Split | Built-in range/chunk split saving new copies |
| Organize | Batch rename | Built-in pattern rename (`{name}`, `{n}`, `{nn}`, `{nnn}`, `{date}`, prefix/suffix, find/replace, case) with collision protection, confirmation, and undo map |
| Organize | Images to PDF | Built-in multi-image to PDF builder |
| Optimize | Compress | Handoff to `CompressModal` |
| Optimize | Batch convert | Handoff to `UniversalConverterModal` |
| Optimize | PDF to images | Built-in page rasterization export |
| Optimize | Watermarks | Built-in WinAnsi-safe text watermark with clamped size, opacity, angle, margin, and page range |
| Optimize | Page numbering | Built-in page numbering with margin, position, page range, and `skipFirstPage` |
| Security | Metadata cleanup | Built-in Info dict, trailer pointer, XMP `/Metadata`, `/PieceInfo`, JS/Launch, embedded files, and optional `/Annots` removal with post-write verification |
| Security | Password protection | Reuses `encryptPdfWithPassword` (`.pcvault`) with strength meter and zero silent overwrites |
| Security | Verified irreversible redaction | Built-in `content-scrub` and `rasterize-pages` engines with mandatory confirmation and independent post-write re-scan |
| Security | Local backup & restore | Handoff to `BackupRecoveryModal` |
| Review | PDF/A check & prepare | Built-in honest ISO 19005-2 (`PDF/A-2b`) audit and best-effort preparation |
| Review | Document comparison | Handoff to `DocumentCompareModal` |
| Review | Accessibility check | Built-in weighted structural audit (`0–100` score & grade) |

## 2. Security & Integrity Guarantees

- **Mandatory destructive confirmations:** `cleanPdfMetadataCore` requires `confirmedDestructive: true`; `redactPdfContentCore` requires `confirmedIrreversible: true`; batch rename shows a live preview and confirmation before applying, retaining an `undoMap` for recovery.
- **Copy-only / safe recovery:** Modifying PDF operations save new output copies via `onSaveNewPdf` instead of silently overwriting source documents.
- **Filename hardening:** `validateSafeFileName` and `planBatchRename` reject path traversal, reserved Windows device names, unsafe control characters, and preserve file extensions with collision auto-numbering.
- **Verified irreversible redaction (`redactPdfContentCore`):**
  - `content-scrub` decodes every `/Contents` stream via `decodePDFRawStream`, rewrites both literal `(...)` and hex `<...>` PDF string tokens matching custom terms or built-in patterns (`email`, `ssn`, `phone`, `card`), scrubs `/Annots` (`/Contents`, `/T`, `/Subj`), Info dict, and XMP `/Metadata`, performs a full non-incremental rewrite, then independently re-opens and scans decoded streams, annotations, metadata, and raw bytes (`verifiedClean`, `remainingMatches`).
  - `rasterize-pages` constructs a brand-new `PDFDocument.create()` so orphaned streams, annotations, fonts, structure trees, and metadata from redacted pages cannot survive in output bytes.
- **Ephemeral secrets & offline boundary:** Passwords and confirmation checkboxes reset on modal close; zero `fetch()` calls or cloud services are used; zero new npm dependencies were added.

## 3. Honest PDF/A Disclosure

`inspectPdfAComplianceCore` audits encryption, JavaScript/Launch actions, XMP `pdfaid:part`/`conformance`, `/OutputIntents`, font embedding (`/FontFile*`), and embedded attachments. `preparePdfABestEffortCore` strips forbidden JS/Launch actions and writes clean XMP `pdfaid:part=2` / `conformance=B` metadata. Because full ISO 19005-2 font subset embedding and veraPDF validation are not available in pure TypeScript, `canClaimFullCertification` explicitly remains `false` with a clear disclosure.

## 4. Accessibility Audit

`auditPdfAccessibilityCore` inspects `/MarkInfo` + `/StructTreeRoot`, `/Lang`, `/Title` + `DisplayDocTitle`, image-only scanned pages (linking to PC-020 OCR), `/Alt` text presence, annotation/widget `/Contents` and `/TU` labels, and `/Outlines` bookmarks for 4+ page documents, producing a weighted `0–100` score and grade.

## 5. Android 12+ Policy Mirror

- `apps/pdfcraft-android/android/feature/pro/ProToolkitPolicy.kt` — Pure Kotlin stdlib mirror covering filename safety, destructive/redaction confirmation gates, honest PDF/A status, and accessibility scoring.
- `apps/pdfcraft-android/android/feature/pro/ProToolkitPolicyTest.kt` — JUnit unit tests (not executed in this environment because Java/Gradle/Android SDK are unavailable).

## 6. Verification & Known Limitations

- **Verified here (Web companion):**
  - `compile_applet`: PASS
  - `lint_applet` (`tsc --noEmit`): PASS (0 errors)
  - `tests/proToolkit.test.ts`: 7/7 passing (68 assertions) covering batch rename safety, metadata cleanup verification, content-scrub & rasterize-pages irreversible redaction, PDF/A honesty, accessibility scoring, watermark, and page numbering.
  - Live Chromium (`playwright-cli`) at desktop (`1440×900`), tablet (`768×1024`), and phone (`390×844`): metadata cleanup, redaction confirmation refusal, verified redaction, honest PDF/A disclosure, accessibility score, batch rename preview, `Escape` dismissal, zero overflow, zero console errors/warnings, zero page errors, and zero external requests.
- **Known limitations:**
  - Android Gradle (`java`/`javac`/`gradle`/`adb`) and Rust (`rustc`/`cargo`) toolchains are not installed in this container (`NOT RUNNABLE`).
  - Full ISO 19005-2 / veraPDF certification and automatic font subset embedding are not claimed by the pure-TypeScript PDF/A preparation tool.
  - `content-scrub` removes matching text tokens across decoded streams, annotations, metadata, and raw bytes, whereas image-embedded text on scanned pages requires `rasterize-pages` after visual placement (or PC-020 OCR first to locate sensitive regions).
