# PdfCraft Android — Feature Matrix

**Source Audited:** `https://github.com/dikshant363/pdfcraft-android` (`android-port` @ `8cd630a77f63afe150b1f53cf07d1d942758f4c6`)  
**Note on Verification Status:** No Rust, Gradle, or emulator tests could be executed in this Node.js audit container. Items marked **Implemented (Unverified Runtime)** have complete static code paths across Android UI, UniFFI bridge, and Rust engine, but runtime execution on Android 12–16 was **not** verified in this session.

---

## Status Legend

- **Implemented (Unverified Runtime):** End-to-end UI + UniFFI + Rust code exists; static review only.
- **Partial:** Core code exists, but missing required platform support, assets, permissions, or UX.
- **Broken:** Static defect prevents expected behavior under current repo state.
- **Missing:** No implementation found in `apps/pdfcraft-android/`.
- **Desktop/Engine Only:** Rust crate exists in workspace, but not exposed or wired in Android UI.

---

## 1. Document Lifecycle, Viewing & Navigation

| Feature | Android UI | UniFFI / Bridge (`src/lib.rs`) | Rust Engine Crate(s) | Status | Evidence / Notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Open PDF (SAF / `VIEW` / `SEND`) | `MainActivity.kt:163-169`, `AppViewModel.kt`, `DocumentFiles.kt` | `MobileSession::open` (`lib.rs:538`) | `pdfcraft-engine`, `pdfcraft-cos` | Implemented (Unverified Runtime) | No storage permission; SAF + `content://`/`file://` intents (`AndroidManifest.xml:40-54`). |
| Password-protected PDFs | `OpenDocument.kt`, `AppViewModel.kt` | `open(path, password)` (`lib.rs:538`) | `pdfcraft-crypt`, `pdfcraft-engine` | Implemented (Unverified Runtime) | Unlock & open path wired; printing encrypted PDFs has temp-file cleanup defect (`AppViewModel.kt:587-600`). |
| Page rendering & tiled zoom | `PageCanvas.kt`, `ZoomButtons.kt`, `DocLayout.kt` | `render_page(doc, page, scale, tile)` (`lib.rs:582`) | `pdfcraft-render` (`hayro`, `vello_cpu`) | Implemented (Unverified Runtime) | `RENDERERS_PER_DOC = 3` cache; `renders` dispatcher limited to 2 threads (`Engine.kt`). |
| Thumbnails | `HomeScreen.kt`, `PagesScreen.kt`, `LocalFiles.kt` | `file_thumbnail` (`lib.rs:151`) | `pdfcraft-render` | Implemented (Unverified Runtime) | Cache keys use `SHA-1` (`LocalFiles.kt:194`); upgrade to `SHA-256` recommended. |
| Outline / TOC & User Bookmarks | `ViewerSheets.kt`, `UserBookmarks.kt` | `outline` (`lib.rs:570`) | `pdfcraft-engine` | Implemented (Unverified Runtime) | `UserBookmarks.kt` uses atomic `.tmp` + rename persistence. |
| Recent Files | `HomeScreen.kt`, `RecentFiles.kt` | — | — | Implemented (Unverified Runtime) | Atomic `.tmp` + rename persistence. |
| Text selection & clipboard copy | `TextSelection.kt`, `ViewerOverlays.kt` | `word_at`, `nearest_glyph`, `glyph_count`, `text_rects`, `glyph_rect`, `text_of` (`lib.rs:792-827`) | `pdfcraft-engine` | Implemented (Unverified Runtime) | Word snapping and multi-page text range extraction exposed. |
| In-document search | `Search.kt`, `AppViewModel.kt:492-507` | `find_in_page` (`lib.rs:847`) | `pdfcraft-engine` | Implemented (Unverified Runtime) | Detects image-only PDFs (checks first 5 pages for 0 glyphs) and prompts OCR. |
| Links (internal & external) | `AppViewModel.kt:455-489` | `links` (`lib.rs:632`) | `pdfcraft-engine` | Partial | External URL confirmation dialog lacks scheme allowlist before `Intent.ACTION_VIEW` (`AppViewModel.kt:471-488`). |
| Reading Mode / Reflow | `ReadingMode.kt` | `reading_blocks` (`lib.rs:835`), `page_plain_text` (`lib.rs:841`) | `pdfcraft-engine`, `pdfcraft-a11y` | Implemented (Unverified Runtime) | Extracts structured reading blocks from PDF. |
| Read Aloud (TTS) + background service | `ReadAloud.kt`, `ReadAloudService.kt` | `page_plain_text` (`lib.rs:841`) | — | **Partial / Broken on API 33+** | `POST_NOTIFICATIONS` is **missing** from `AndroidManifest.xml` and runtime permission requests; `startForegroundService` exceptions are silently swallowed (`ReadAloudService.kt:142`). |
| Share / Save a copy / Print | `MainActivity.kt:172-193`, `AppViewModel.kt:510-615`, `DocumentFiles.kt` | `execute("doc_save", ...)` (`lib.rs:608`) | `pdfcraft-engine` | Partial | `unlockedCopy` (`AppViewModel.kt:587-600`) creates decrypted temp PDFs without `onFinish()` deletion. |
| Attachments | `ViewerSheets.kt`, `AppViewModel.kt:886` | `attachments` (`lib.rs:689`), `save_attachment` (`lib.rs:706`) | `pdfcraft-engine` | Implemented (Unverified Runtime) | Cached under `cacheDir/attachments/`. |

---

## 2. Annotations, Editing & Page Organization

| Feature | Android UI | UniFFI / Bridge | Rust Engine Crate(s) | Status | Evidence / Notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Comments, sticky notes, markup (highlight/underline/strikeout/squiggly) | `CommentList.kt`, `CommentPanel.kt`, `CommentDrag.kt`, `Tools.kt` | `comments` (`lib.rs:660`), `execute` (`lib.rs:608`) | `pdfcraft-annot`, `pdfcraft-automation` | Implemented (Unverified Runtime) | Backed by automation tools via JSON dispatch. |
| FreeText annotations | `FreeTextLayout.kt`, `Tools.kt` | `execute` | `pdfcraft-annot` | Implemented (Unverified Runtime) | Unit test `FreeTextLayoutTest.kt` exists (not executed here). |
| Freehand Ink & Shape Snap | `Tools.kt`, `ShapeSnap.kt`, `QuickTools.kt` | `execute` | `pdfcraft-annot` | Implemented (Unverified Runtime) | Unit test `ShapeSnapTest.kt` exists (not executed here). |
| Voice annotations (WAV record/play) | `VoiceRecorder.kt`, `VoiceSheet.kt`, `AppViewModel.kt:1014-1035` | `save_sound` (`lib.rs:720`), `src/sound.rs` (`catch_unwind` line 84) | `pdfcraft-annot`, `pdfcraft-automation` | Implemented (Unverified Runtime) | Uses `RECORD_AUDIO` (optional hardware feature); PCM 16-bit mono WAV. |
| Edit text & images on page | `Edit.kt`, `EditLists.kt`, `PageImages.kt`, `SpellCheck.kt` | `execute` | `pdfcraft-edit`, `pdfcraft-content` | Implemented (Unverified Runtime) | Post-RC1 commits updated `PageImages.kt` and `PagesScreen.kt`. |
| Organize pages (rotate/reorder/delete/extract/crop/combine) | `PagesScreen.kt`, `PageMenu.kt`, `ToolScreens.kt` | `execute` | `pdfcraft-organize`, `pdfcraft-automation` | Implemented (Unverified Runtime) | Verify memory pressure on large multi-document combines. |
| Create PDF (blank / images / plain text) | `ToolScreens.kt`, `HomeScreen.kt` | `execute` | `pdfcraft-create` | Implemented (Unverified Runtime) | Supports blank, PNG/JPEG/TIFF/BMP/GIF, and plain `.txt` (`crates/create/Cargo.toml:3`). |
| Create / Combine from Office (`.docx`/`.xlsx`/`.pptx`/`.rtf`) | `MainActivity.kt:197-206` (`OFFICE_TYPES`) | `execute` | `pdfcraft-create` | **Broken / Missing** | Picker accepts Office files and comment claims engine converts them, but `convert_to_pdf("report.docx", ...)` fails (`crates/engine/src/tests.rs:1466-1467`). |
| Export PDF → Word (`.docx`) / PowerPoint (`.pptx`) / RTF / HTML | `ToolScreens.kt:328-330`, `AppViewModel.kt:2121-2132` | `execute("doc_export_office", ...)` | `pdfcraft-export` | Implemented (Unverified Runtime) | `as_docx.rs`, `pptx.rs`, `as_rtf.rs`, `as_html.rs` (`crates/engine/src/compare.rs:139-167`). |
| Export PDF → Markdown (`.md`) | Not exposed in verified dropdown | `execute("doc_export_office", ...)` | `pdfcraft-export` | Desktop/Engine Only | `as_markdown.rs` implemented (`compare.rs:144`). |
| Export PDF → Excel (`.xlsx`) | **Offered in UI!** (`ToolScreens.kt:329`, `AppViewModel.kt:2128`) | `execute("doc_export_office", ...)` | `pdfcraft-export` | **Broken / Missing** | `catalog.rs:87` marks `Planned("M10")`; `OfficeFormat` omits `Xlsx`; `doc_export_office` rejects `.xlsx` with `InvalidArgs` (`crates/automation/src/a11y/documents.rs:7-8`). |
| Native DOCX / XLSX / PPTX Editing & Viewing | — | — | — | **Missing** | See `docs/audit/OFFICE_ENGINE_EVALUATION.md`. |
| Compress / Optimize / Protect | `ToolScreens.kt`, `AppViewModel.kt` | `execute` | `pdfcraft-optimize`, `pdfcraft-crypt` | Implemented (Unverified Runtime) | Dispatched through `Automation::call`. |
| Cross-device / Cloud / WebDAV Sync | — | — | — | **Missing** | Zero network code and no `INTERNET` permission. See `docs/audit/SYNC_EVALUATION.md`. |
| Redact | `ToolScreens.kt` (check tool dispatch) | `execute` | `pdfcraft-redact` | Engine Present / Verify UI Coverage | `pdfcraft-redact` is in workspace; confirm full permanent removal verification before release. |
| Compare / Preflight / Audit / Measure | — | Via generic `execute` if registered | `pdfcraft-compare`, `pdfcraft-preflight`, `pdfcraft-audit`, `pdfcraft-measure` | Desktop/Engine Only | No dedicated Android UI screens observed in `app/src/main/java/.../ui/`. |

---

## 3. Forms, JavaScript, Signatures & Security Tools

| Feature | Android UI | UniFFI / Bridge | Rust Engine Crate(s) | Status | Evidence / Notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Interactive AcroForms | `Forms.kt` | `widgets` (`lib.rs:736`), `execute` | `pdfcraft-forms` | Implemented (Unverified Runtime) | Post-RC1 updates touched `Forms.kt` and `FormFieldCommitTest.kt`. |
| PDF JavaScript (Acrobat subset) | `AppViewModel.kt:1848` (`js_run`) | `execute("js_run", ...)` | `pdfcraft-js` (`boa_engine 0.22.0`) | Implemented (Unverified Runtime) | Sandboxed: no file, network, or timer access; script size capped at 256 KiB, bracket depth 64, recursion limit enforced (`crates/js/src/run.rs:7-203`). |
| FormCalc / XFA | — | — | `pdfcraft-xfa`, `pdfcraft-js/src/formcalc.rs` | Desktop/Engine Only | FormCalc engine exists with step/loop/timeout limits; verify if Android exposes XFA forms. |
| Fill & Sign (drawn/image signatures) | `FillSign.kt`, `AppViewModel.kt:1196` | `execute` | `pdfcraft-annot` | Implemented (Unverified Runtime) | Saves drawn signature PNGs or temp `cacheDir/sign-*.png`. |
| Digital IDs (`.p12`/`.pfx`) & Digital Signing | `DigitalSign.kt`, `DigitalIds.kt` | `digital_id_info` (`lib.rs:194`), `signer_certificate` (`lib.rs:731`), `execute` | `pdfcraft-sign` (`aws-lc-rs`, `rsa` verify-only) | Partial | Passwords not persisted (prompted per sign). Stores raw `.p12`/`.pfx` in app-private `filesDir/digital-ids/`; no Android Keystore wrapping, no filename confinement check on `ids.json` (`DigitalIds.kt:60`). |

---

## 4. Scan, OCR, UI Platform & Offline AI

| Feature | Android UI | UniFFI / Bridge | Rust Engine Crate(s) | Status | Evidence / Notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Camera Scan | `ScanSession.kt`, `AppViewModel.kt:1735,2216` | `execute` | `pdfcraft-create` | Implemented (Unverified Runtime) | Delegates to system `IMAGE_CAPTURE` (no `CAMERA` permission required, `AndroidManifest.xml:11-13`). |
| OCR (Recognize Text) | `ToolScreens.kt`, `Engine.kt`, `AppViewModel.kt:501` | `execute` + `PDFCRAFT_MODELS` env var | `pdfcraft-ocr` (`ocrs 0.13.1`, `rten 0.26.0`) | **Broken in Default Checkout** | `assets/models/` (`text-detection.rten`, `text-recognition.rten`) is **absent** from repo despite `README.md` / `fetch-models.sh` claiming they are committed; `OcrModels` Gradle task silently skips copying (`app/build.gradle.kts:233`). |
| Material 3 Expressive & Dynamic Color | `Theme.kt` | — | — | **Missing** | Uses static `LightPdfColors`/`DarkPdfColors` and `Inter` font; zero references to `dynamicLightColorScheme`, `dynamicDarkColorScheme`, or Expressive APIs. |
| Tablet / Foldable Adaptive UI | `BoxWithConstraints` ad-hoc checks | — | — | **Partial / Missing** | No `WindowSizeClass` or adaptive dual-pane scaffolding found. |
| Localization | `res/values/`, `res/values-es/` | — | — | Partial | Only English and Spanish strings shipped. |
| Hardware-backed Keystore / Biometrics | — | — | — | **Missing** | No Android Keystore or `BiometricPrompt` integration. |
| Offline AI Workstation (LLM / Q&A / Summary / Translation / Semantic Search) | — | — | — | **Missing** | Only `ocrs` text detection/recognition exists; zero offline generative/semantic AI components present. |
| `armeabi-v7a` 32-bit ARM support | `gradle.properties:11` | `cargo-ndk` supports it if requested | — | **Partial (Disabled by default)** | Default `pdfcraft.abis=arm64-v8a,x86_64` omits `armeabi-v7a`. |
| Baseline Profiles (`ArtProfile`) | `app/build.gradle.kts:393-395` | — | — | **Intentionally Disabled** | Disabled for byte-for-byte F-Droid reproducibility; cold-start performance trade-off. |

---

## 5. Unified Document Adapter Layer (PC-003 — TypeScript Contract Layer)

**Location:** `src/document/` + `tests/documentAdapters.test.ts` + `docs/architecture/DOCUMENT_ADAPTER_API.md`  
**Verification:** `bun test tests/documentAdapters.test.ts` (14 pass, 0 fail), `tsc --noEmit` (pass), `vite build` (pass). **Not yet wired into `src/App.tsx`; Kotlin/Rust Android mirror not runnable in this environment.**

| Capability / Format | TS Adapter (`src/document/`) | Android Kotlin / Rust Mirror | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Format detection (magic bytes, ZIP/OOXML, OLE, MIME, ext) | `runtime.ts`, `registry.ts` | Planned (`document:core`) | **Implemented & Unit-Tested (TS)** | Bounded 1 MB head/tail `/Encrypt` scan; no ZIP payload inflation. |
| PDF adapter (`PdfEngineBridge` seam) | `adapters/pdfAdapter.ts` | Mirror of `MobileSession` | **Implemented & Unit-Tested (TS, Mock Bridge)** | Panic guard (`ENGINE_PANIC`), password flow, undo/redo, `readOnly` save guard, temp scrubbing. |
| Web PDF bridge | `bridges/webPdfBridge.ts` | N/A (Web only) | **Compiled Only (Not Wired to UI)** | `applyEdit()` returns `CAPABILITY_UNSUPPORTED`; WebP→PDF rejected cleanly. |
| Text family (`TXT`, `CSV`, `Markdown`, `HTML`) | `adapters/textAdapter.ts` | Planned | **Implemented & Unit-Tested (TS)** | Editing with `replace_range` bounds checks, search, HTML script stripping, conflict-safe save, PDF export. |
| Office Tier-0 (`DOCX`, `XLSX`, `PPTX`) | `adapters/officeAdapter.ts` | Planned (`crates/office` / PC-014) | **Implemented & Unit-Tested (TS, Tier-0)** | Container inspection, macro flagging (never executed), rejects encrypted unlock attempts, no edit/PDF conversion. |
| Images (`JPG`, `PNG`, `WebP`) | `adapters/imageAdapter.ts` | Planned | **Implemented & Unit-Tested (TS)** | Static header dimensions (incl. 25-byte `VP8L`); `webp.pdfConversion` reported honestly as `partial`. |
| Cancellation, progress, conflict policies, temp file manager | `runtime.ts`, `types.ts` | Planned (`JobToken`, `TempFileVault`) | **Implemented & Unit-Tested (TS)** | Single-use preloaded bytes in `registry.ts`; sensitive temp buffer zeroing on release. |

---

## 6. Local Document Library (PC-006 — Web Companion & Android SAF Contract)

**Location:** `src/library/localLibrary.ts`, `src/components/DocumentsView.tsx`, `src/components/LibraryModals.tsx`, `tests/localLibrary.test.ts`, `apps/pdfcraft-android/android/core/library/`  
**Verification:** See `docs/audit/PC-006_VERIFICATION_REPORT.md`. Web verified (`compile_applet`, `lint_applet`, `bun test` 21/21, `tsx --test` 7/7, Playwright `390x844` mobile check). Android Kotlin/JUnit `NOT RUNNABLE` here.

| Feature | Web Companion (`src/`) | Android Layer (`core/library/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Recent / Pinned / Favorites / Collections / Tags / Local Folders | `DocumentsView.tsx`, `localLibrary.ts`, `storage.ts` | `LocalDocumentLibrary.kt` | **Verified (Web) / Uncompiled (Android)** | Legacy metadata normalized safely; inline bucket creation in Web UI. |
| Filename, metadata & opt-in content search + privacy controls | `localLibrary.ts`, `SearchPrivacyModal` | `SearchPrivacyConfig`, `indexDocument` | **Verified (Web) / Uncompiled (Android)** | Content indexing off by default; folder/collection exclusions; opt-out purges `contentIndexedAt` & logs `index_purged`. |
| Format & date filters, ranking, sorting, pagination | `queryLibrary`, `paginateResults` | Partial (`search`, `listActive`, `listTrash`) | **Verified (Web) / Partial (Android)** | Pagination tested against 2,000-doc synthetic library. |
| Rename, duplicate, move, copy, share, export | `LibraryModals.tsx`, `App.tsx` | `resolveConflictFreeName` | **Verified (Web) / Partial (Android)** | Overwrite guard uses `$base (copy)$ext` → `(copy 2)` in both TS and Kotlin. Share guards revoked SAF permissions; falls back to download. |
| Soft-delete, Recently deleted, restore & retention sweep | `moveDocsToTrash`, `restoreDocsFromTrash`, `findExpiredTrashIds` | `moveToTrash`, `restoreFromTrash` | **Verified (Web) / Uncompiled (Android)** | Inline `Restore` / `Delete` added to `<lg` mobile trashed rows. |
| Multi-select, batch actions & activity history log | `DocumentsView.tsx`, `App.tsx`, `DocumentHistoryModal` | Planned Room DAO wiring | **Verified (Web) / Planned (Android)** | Mobile `Select` sits in toolbar row (header untruncated at `390x844`). Batch tag/pin/favorite/move record `DocHistoryEvent`. |
| SAF URI enforcement, permission revocation & recovery | `validateDocumentSourceUri`, `transitionPermissionState` | `SafUriValidator`, `markPermissionRevoked`, `restorePermission` | **Verified (Web) / Uncompiled (Android)** | Rejects `/sdcard/`, `file://`, Windows drive paths, `%2e%2e`, and `\`. |
