# PdfCraft Unified Document Adapter API (PC-003)

**Implementation Path (Active Web/TS Runtime):** `src/document/`  
**Test Suite:** `tests/documentAdapters.test.ts`  
**Android Mirror Contract:** `docs/architecture/API_INTERFACES.md` (`apps/pdfcraft-android/android/document/*`)

> **Environment note:** This container runs Node.js 22 / Bun / TypeScript (no Rust, JDK, Gradle, or Android SDK). The production adapter layer below is implemented and tested in strict runtime-agnostic TypeScript (`src/document/`) and wraps `src/lib/pdfEngine.ts` via `src/document/bridges/webPdfBridge.ts`, while defining the exact `PdfEngineBridge` seam mirrored by Rust `MobileSession` (UniFFI) on Android.

---

## 1. Public Modules & Exports (`src/document/index.ts`)

| File | Responsibility |
| :--- | :--- |
| `src/document/types.ts` | Public interfaces: `DocumentSource`, `DocumentSession`, `DocumentCapabilities`, `DocumentAdapter`, `DocumentEditor`, `DocumentExporter`, `ConversionRequest`, `ConversionResult`, `DocumentError`, `DocumentSaveResult`, `CancellationToken`, `ProgressCallback`, `TempFileManager`, `FileVersion`, `DocumentPermissions`, `SaveConflictPolicy`. |
| `src/document/capabilities.ts` | Single-source honest capability matrix across all 11 formats (`pdf`, `docx`, `xlsx`, `pptx`, `txt`, `csv`, `markdown`, `html`, `jpg`, `png`, `webp`). |
| `src/document/runtime.ts` | `createCancellationSource()`, `sha256Hex()`, `buildFileVersion()`, `detectDocumentFormat()` (magic bytes → safe OOXML ZIP header scan → OLE encryption header → MIME → extension), bounded 1 MB head/tail `containsPdfEncryptMarker()`, `saveWithConflictHandling()`, `InMemoryTempFileManager`, `InMemoryDocumentSource`. |
| `src/document/registry.ts` | `DocumentAdapterRegistry` — format resolution, capability discovery, `supportedInputsForPdfCreation()`, unified `open()` and `convert()` with single-use preloaded-bytes wrapper (eliminates double `readBytes()`). |
| `src/document/adapters/pdfAdapter.ts` | `PdfEngineBridge` seam + `PdfDocumentAdapter` with panic-recovery guard (`ENGINE_PANIC`), password/encryption handling, `readOnly` save guard, undo/redo, conflict-safe save, temp-file cleanup on `close()`. |
| `src/document/adapters/textAdapter.ts` | `TextDocumentAdapter` for `TXT`, `CSV`, `Markdown`, `HTML` (preview, whole-word/case-sensitive search, undo/redo editing with strict `replace_range` bounds checks, `readOnly` save guard, safe HTML script stripping, PDF/HTML/TXT export). |
| `src/document/adapters/officeAdapter.ts` | Honest Tier-0 `OfficeDocumentAdapter` for `DOCX`, `XLSX`, `PPTX` (safe container inspection without inflation, macro detection/blocking, OLE encryption rejection even when a password is supplied, original-format pass-through export, explicit `CAPABILITY_UNSUPPORTED` for editing/PDF conversion until `crates/office`). |
| `src/document/adapters/imageAdapter.ts` | `ImageDocumentAdapter` for `JPG`, `PNG`, `WebP` (zero-decode header dimension parsing including 25-byte `VP8L` lossless WebP, original-format export, PDF conversion hook). |
| `src/document/bridges/webPdfBridge.ts` | Web implementation wiring `PdfDocumentAdapter`, `TextDocumentAdapter`, and `ImageDocumentAdapter` to existing `src/lib/pdfEngine.ts` (explicitly rejects WebP→PDF with `CAPABILITY_UNSUPPORTED` until a raster decoder is wired). |

---

## 2. Honest Capability Matrix (11 Initial Formats)

| Format | Format ID | Preview | Native Editing | PDF Conversion | Original Export | Search | Annotations | Encryption |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **PDF** | Yes | Full | Partial | N/A | Full | Full | Full | Partial |
| **DOCX** | Yes | Limited (container) | None | None* | Full | None | None | Limited (detect) |
| **XLSX** | Yes | Limited (container) | None | None* | Full | None | None | Limited (detect) |
| **PPTX** | Yes | Limited (container) | None | None* | Full | None | None | Limited (detect) |
| **TXT** | Yes | Full | Full | Full | Full | Full | None | None |
| **CSV** | Yes | Full | Full | Partial | Full | Full | None | None |
| **Markdown** | Yes | Full | Full | Partial | Full | Full | None | None |
| **HTML** | Yes | Partial (scripts stripped) | Full | Partial | Full | Full | None | None |
| **JPG** | Yes | Full | None | Full | Full | None | None | None |
| **PNG** | Yes | Full | None | Full | Full | None | None | None |
| **WebP** | Yes | Full | None | Partial† | Full | None | None | None |

*\*Office → PDF conversion and native DOCX/XLSX/PPTX editing explicitly return `DocumentError('CAPABILITY_UNSUPPORTED')` until the pure-Rust `crates/office` engine (PC-014) or optional companion plugin is integrated.*

*†WebP → PDF conversion requires raster decoding on the host runtime. `webImageToPdfConverter` explicitly throws `DocumentError('CAPABILITY_UNSUPPORTED')` instead of attempting invalid `pdf-lib` JPEG embedding.*

---

## 3. Core Interface Summary

- **`DocumentSource`**: Abstract readable/writable document backing (SAF URI, local file, WebDAV item, or memory buffer) exposing `permissions`, `getVersion()`, `readBytes()`, optional `writeBytes()`, and optional `writeConflictCopy()`.
- **`DocumentSession`**: Active handle owning `format`, `capabilities`, `permissions`, `version`, `isDirty`, `isClosed`, `unitCount`, nullable `editor`, `exporter`, `preview()`, `search()`, `save()`, `releaseMemory()`, and `close()`.
- **`DocumentEditor`**: Exposes `canApply(op)`, `apply(op, token?)`, `undo()`, `redo()`, `canUndo`, `canRedo`. Returns `null` on read-only or non-editable sessions.
- **`DocumentExporter`**: Exposes `supportedFormats` and `export(targetFormat, options?)` returning `ConversionResult` with `truncatedUnits` and `warnings`.
- **`SaveConflictPolicy`**:
  - `'keep_both_conflict_copy'` (default): preserves both versions using `buildConflictFileName()`.
  - `'abort_and_report'`: throws recoverable `DocumentError('SAVE_CONFLICT')`.
  - `'overwrite'`: replaces remote version with explicit warning.
- **`TempFileManager`**: Tracks short-lived staging files per `sessionId`, zeroes bytes of `sensitive` entries on `release()`, purges session files on `close()`, and supports startup `sweepOrphans(maxAgeMs)`.
- **`DocumentError`**: Typed error codes (`PASSWORD_REQUIRED`, `INVALID_PASSWORD`, `UNSUPPORTED_FORMAT`, `CORRUPTED_INPUT`, `RESOURCE_LIMIT_EXCEEDED`, `PERMISSION_DENIED`, `INSUFFICIENT_STORAGE`, `CANCELLED`, `SAVE_CONFLICT`, `SESSION_CLOSED`, `CAPABILITY_UNSUPPORTED`, `ENGINE_PANIC`, `IO_FAILURE`).

---

## 4. Kotlin / Rust Mirror Mapping (for `apps/pdfcraft-android`)

| TypeScript (`src/document/`) | Android Kotlin (`document:*`) | Rust (`apps/pdfcraft-android/src/`) |
| :--- | :--- | :--- |
| `PdfEngineBridge` | `core:bridge` (`Engine`) | `MobileSession` (UniFFI + `catch_unwind`) |
| `CancellationToken` | `JobToken` | `cancel_job(job_id)` `AtomicBool` registry |
| `DocumentError` | `PdfCraftError` | `MobileError` |
| `InMemoryTempFileManager` | `TempFileVault` (`cacheDir/`) | Atomic `.part` temp writer |
| `FileVersion` (`contentSha256`) | `DocumentKey` + Room `documents` row | — |

---

## 5. Known Limitations (PC-003 Verification)

- **Not yet wired into `src/App.tsx`:** `src/App.tsx` continues using `src/lib/pdfEngine.ts` directly; `src/document/bridges/webPdfBridge.ts` is standalone and compiled, not yet hooked into the web UI.
- **`webPdfBridge.ts` runtime unit tests:** `src/lib/pdfEngine.ts` imports `pdfjs-dist/build/pdf.worker.mjs?url` (Vite-specific), so `webPdfBridge.ts` is verified by `tsc --noEmit` + `vite build` rather than `bun test`.
- **`WebPdfEngineBridge.applyEdit()`:** Explicitly throws `CAPABILITY_UNSUPPORTED` on web; real page-edit/annotation operations live in `exportPdfWithAnnotations` / `applyOrganizePlan` in `src/lib/pdfEngine.ts` and Rust `MobileSession` on Android.
- **Encrypted Office files:** Detected (`maybeEncrypted: true`) and rejected cleanly (`PASSWORD_REQUIRED` without password, `CAPABILITY_UNSUPPORTED` with password). Unlocking requires `crates/office`.
- **Android / Rust mirror unverified:** This container has no Rust, JDK, Gradle, or Android SDK; `apps/pdfcraft-android` Kotlin/UniFFI implementation of PC-003 has not been built or executed on Android 12–16.
