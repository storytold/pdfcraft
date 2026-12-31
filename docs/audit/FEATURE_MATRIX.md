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

---

## 7. PDF Engine & Bridge Stabilization (PC-007)

**Location:** `src/lib/pdfCore.ts`, `src/lib/pdfEngine.ts`, `src/document/bridges/webPdfBridge.ts`, `src/document/adapters/pdfAdapter.ts`, `tests/pdfEngineStability.test.ts`, `tests/pdfEngineBenchmark.ts`, `apps/pdfcraft-android/android/core/bridge/`  
**Verification:** See `docs/audit/PC-007_BENCHMARK_AND_VERIFICATION.md`. Web verified (`compile_applet`, `lint_applet`, `bun test` 30/30, `tsx --test` 9/9, real before/after benchmark). Rust `crates/*` and Android Kotlin/Gradle `NOT RUNNABLE` here.

| Capability | Web Engine (`src/`) | Android Bridge (`core/bridge/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Input validation, limits & typed errors | `validatePdfBytes`, `PDF_LIMITS`, `PdfEngineError`, `normalizePdfError` | `NativeInputGuard`, expanded `RustErrorMapper` | **Verified (Web) / Uncompiled (Android)** | ISO 1024 B header check, 256 MiB cap, `NaN`/Inf guards, error mapping for password/xref/eof/depth/timeout. |
| Memory bounds & cleanup | `clampCanvasDimensions`, `releaseCanvas()`, bounded undo (`15` / `32 MiB`), `close()` buffer drop | `NativeSessionRegistry` (cap 16, idempotent `close()`, `releaseMemoryAll()`) | **Verified (Web) / Uncompiled (Android)** | Undo memory **−50.3%** on 30-edit benchmark (`1.87 → 0.93 MiB`). |
| Cached text extraction & search | `WebPdfEngineBridge` session text cache | Planned Rust cache | **Verified (Web) / Planned (Rust)** | `extractPageText ×8`: **1,001.8 → 197.9 ms (5.06×)**; `search ×3`: **303.5 → 2.5 ms (121.4×)**. |
| Cooperative cancellation | `CancellationLike` across core, engine & bridge | `JobToken.onCancel` → `cancelJob(jobId)` + unregister | **Verified (Web) / Uncompiled (Android)** | Upstream Rust `lib.rs` `cancel_job` hook pending CI host. |
| Malformed-PDF & deterministic fuzz tests | `tests/pdfEngineStability.test.ts` (7 malformed + 40 seeded fuzz) | Spec for `cargo-fuzz` in `PC-007_RUST_ENGINE_STABILIZATION.md` | **Verified (Web) / Pending CI (Rust)** | Zero uncaught non-`Error` throws, zero handle leaks. |
| Android ABI & 16 KB ELF alignment policy | N/A | `NativeAbiPolicy` / `NativeBuildInfo` | **Uncompiled (Android)** | Enforces supported ABIs, `elfLoadAlignBytes >= 16384`, and `panicGuardEnabled`. |

---

## 8. PDF Reader (PC-008)

**Location:** `src/reader/readerModel.ts`, `src/components/PdfViewer.tsx`, `src/components/PdfPageFrame.tsx`, `src/components/ReaderSidePanel.tsx`, `src/components/ReaderDialogs.tsx`, `tests/pdfReader.test.ts`, `apps/pdfcraft-android/android/feature/reader/`  
**Verification:** See `docs/architecture/PC-008_PDF_READER.md`. Web verified (`compile_applet`, `lint_applet`, `bun test` 37/37, `tsx --test` 7/7, headless Chromium 0 errors / 0 warnings across desktop, navigator, two-page spread, dark reading mode, and `390×844` mobile resize). Android Kotlin/Gradle/instrumentation `NOT RUNNABLE` here.

| Capability | Web Reader (`src/`) | Android Reader (`feature/reader/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Continuous, single & two-page views | `ReaderViewMode`, `getVisiblePageIndices`, responsive `lg` spread wrap | `ReaderUiState` (`CONTINUOUS`, `SINGLE`, `TWO_PAGE`) | **Verified (Web) / Uncompiled (Android)** | Cycles cleanly from header or More menu; wraps cleanly on phones (`<1024px`). |
| Smooth zoom, rotation & resize | `clampZoom` (`0.5–3.0`), `Ctrl/Cmd+wheel`, `0/90/180/270°`, debounced `viewportWidth` | `ReaderUiState.rotationDegrees` + snapshot restore | **Verified (Web) / Uncompiled (Android)** | Re-fits canvases cleanly during viewport resize/orientation changes. |
| Windowed virtualization & low-memory trim | `±2` / `±1` window, `canvas.width = 0` teardown, `ThumbnailLruCache`, `visibilitychange` | `shouldCachePageBitmap` low-memory window | **Verified (Web) / Uncompiled (Android)** | Verified live: 8-page PDF renders canvases/text only for pages 1–3 at page 1. |
| Thumbnails, outline, bookmarks & attachments | `ReaderSidePanel` (4 tabs: Pages, Outline, Marks, Files) | Bookmarks snapshot + pending Compose bindings | **Verified (Web) / Uncompiled (Android)** | Persistent bookmarks CRUD; lazy LRU thumbnails; embedded attachment download. |
| Text search, selection, copy & links | `Util.transform` text layer, Copy page text, internal/external links | Planned parity on Rust bridge | **Verified (Web) / Planned (Android)** | `validateExternalLink` blocks `javascript:`, `file:`, `intent:`, `data:`, `content:`. |
| Password-protected PDFs | `PasswordUnlockDialog` (in-memory only, never persisted) | Rust bridge password error mapping | **Implemented (Web) / Uncompiled (Android)** | Resets cleanly on document switch. |
| Dark reading mode, reflow & TTS | Preserved dark/reflow/Web Speech API controls | Existing Android UI | **Verified (Web)** | Dark two-page spread browser-verified (`pc008-reader-dark.png`). |
| State persistence & reading progress | `localStorage` (`pdfcraft_reader_state_v1`) + progress bar + page jump | `SavedStateHandle`-ready `toSnapshotMap` / `restoreFromSnapshot` | **Verified (Web) / Uncompiled (Android)** | Editable page-jump input synced to visible page. |

---

## 9. PDF Editing Workspace (PC-009)

**Location:** `src/editor/editModel.ts`, `src/lib/pdfEditCore.ts`, `src/components/EditWorkspaceObjectsCanvas.tsx`, `src/components/PdfEditWorkspace.tsx`, `tests/pdfEditWorkspace.test.ts`, `apps/pdfcraft-android/android/feature/editor/`  
**Verification:** See `docs/architecture/PC-009_PDF_EDITING_WORKSPACE.md`. Web verified (`compile_applet`, `lint_applet`, `bun test` 44/44, `tsx --test` 7/7, headless Chromium 0 errors / 0 warnings). Android Kotlin/Gradle `NOT RUNNABLE` here.

| Capability | Web Workspace (`src/`) | Android Policy (`feature/editor/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Add text, overlay replace patch & insert images | `EditWorkspaceObjectsCanvas` (drag/resize) + `applyEditWorkspaceCore` | Planned Rust engine parity | **Verified (Web)** | Honest `TEXT_EDITING_DISCLOSURE` shown in workspace header. |
| Reorder, duplicate, rotate, delete, insert blank & crop | `Pages` tab + `EditWorkspaceState.plan` + object remapping | Planned Compose binding | **Verified (Web)** | Retains `>= 1` page; overlays stay anchored to moved pages. |
| Merge, split by ranges & extract pages | `Split & Merge` tab + `parsePageRanges` + `splitPdfByRangesCore` | `PdfEditTransactionPolicy.parsePageRanges` | **Verified (Web) / Uncompiled (Android)** | Always outputs new PDF copies; validates bounds & order. |
| Watermarks, headers/footers & page numbers | Live preview overlays + `pdf-lib` writer | Planned Rust engine parity | **Verified (Web)** | Supports `{page}`, `{total}`, `{date}` tokens and skip-cover option. |
| Metadata editing & undo/redo | Pre-loaded Title/Author/Subject/Keywords/Creator + 30-step stack | Planned Rust engine parity | **Verified (Web)** | Verified round-trip after save & reopen. |
| Transactional save, overwrite guard & validation | `executeTransactionalPdfSave` + `validateSavedPdfBytes` + Save dialog | `resolveSaveTarget` + `validateOutput` | **Verified (Web) / Uncompiled (Android)** | Defaults to `Save a copy`; blocks overwrite without explicit confirmation. |
| Interrupted-session recovery | `localStorage` journal (`pdfcraft_edit_recovery_v1`, 7d TTL) | `EditRecoverySnapshot` + `isRecoveryFresh` | **Verified (Web) / Uncompiled (Android)** | Explicit Recover / Discard banner on reopen. |

---

## 10. Annotations, AcroForms & Safe JS Sandbox (PC-010)

**Location:** `src/forms/safeScriptSandbox.ts`, `src/forms/acroFormModel.ts`, `src/lib/pdfFormCore.ts`, `src/lib/pdfCore.ts`, `src/components/AnnotationInspector.tsx`, `src/components/FormsPanel.tsx`, `src/components/PdfPageFrame.tsx`, `src/components/PdfViewer.tsx`, `tests/pdfAnnotationsAndForms.test.ts`, `apps/pdfcraft-android/android/feature/forms/`  
**Verification:** See `docs/architecture/PC-010_ANNOTATIONS_AND_FORMS.md`. Web verified (`compile_applet`, `lint_applet`, `bun test` 53/53, headless Chromium 0 errors / 0 warnings). Android Kotlin/Gradle `NOT RUNNABLE` here.

| Capability | Web Viewer (`src/`) | Android Policy (`feature/forms/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Highlight, underline, strikeout & squiggly | `PdfPageFrame` + `exportPdfWithAnnotationsCore` | Planned Rust engine parity | **Verified (Web)** | SVG wavy path on screen; zigzag strokes in PDF export. |
| Sticky notes, free text & ink drawing | `PdfPageFrame` + `AnnotationInspector` + Undo/Redo | Planned Compose binding | **Verified (Web)** | Persisted in IndexedDB (`annotations` store). |
| Shapes, arrows & lines | `rect`, `ellipse`, `line`, `arrow` with arrowheads | Planned Rust engine parity | **Verified (Web)** | Drag preview, click-to-select editing, PDF export. |
| File attachments & audio notes | Size/MIME-validated pins, download, HTML5 `<audio>` | `sanitizeAttachmentName`, `validateAttachmentSize` | **Verified (Web) / Uncompiled (Android)** | Recording falls back gracefully when mic/MediaRecorder unavailable. |
| AcroForm inspection, filling & export | `inspectPdfFormsCore`, `fillAndExportPdfFormCore`, `FormsPanel` | Planned Rust engine parity | **Verified (Web)** | Text, multiline, checkbox, radio, dropdown, option list, optional flatten; never overwrites source. |
| Validation & cycle-safe calculations | `validateFormValues`, `runFormCalculations` | `detectCycles` | **Verified (Web) / Uncompiled (Android)** | Detects circular references; live recalculation in drawer. |
| Zero-`eval` script sandbox | `evaluateSafeScript` (step/depth/token limits, blocklist) | `FormSandboxPolicy.inspectScript` | **Verified (Web) / Uncompiled (Android)** | Blocks `eval`, `Function`, `fetch`, `window`, `document`, `__proto__`, `constructor`, loops, etc. |
| XFA / arbitrary Acrobat JS / RichMedia / PKCS#7 | Explicitly detected/blocked & disclosed in `Limits` tab | `UNSUPPORTED_FEATURES` list | **Documented (Honest Limit)** | Clearly surfaced in UI and architecture docs. |

---

## 11. Digital Signatures & PDF Security (PC-011)

**Location:** `src/security/asn1Der.ts`, `src/security/digitalIdStore.ts`, `src/security/pdfSignatureCore.ts`, `src/security/pdfCryptoCore.ts`, `src/security/securityStorage.ts`, `src/components/SecurityAndSignaturesPanel.tsx`, `src/components/PdfViewer.tsx`, `src/components/PdfEditWorkspace.tsx`, `src/components/ToolModals.tsx`, `tests/pdfSecurityAndSignatures.test.ts`, `apps/pdfcraft-android/android/feature/security/`  
**Verification:** See `docs/audit/PC-011_VERIFICATION_REPORT.md` & `docs/architecture/PC-011_SIGNATURES_AND_SECURITY.md`. Web verified (`compile_applet`, `lint_applet`, `bun test` 64/64, `bun audit` 0 vulns, headless Chromium desktop/tablet/phone 0 errors / 0 warnings). Android Kotlin/Gradle & Rust `crates/*` `NOT RUNNABLE` here.

| Capability | Web Implementation (`src/`) | Android Policy (`feature/security/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Drawn signatures & placement | `SignatureModal.tsx` + Fill & Sign | Existing Android UI | **Verified (Web)** | Visual ink signatures preserved alongside cryptographic signing. |
| Digital IDs & certificate management | `digitalIdStore.ts` + `securityStorage.ts` (IndexedDB) | `PdfSecurityKeystorePolicy.kt` (StrongBox/TEE, API 30+ auth params) | **Verified (Web) / Uncompiled (Android)** | Non-exportable `ECDSA-P256`/`RSA-2048` by default; per-ID encrypted backup/import; PKCS#8 zeroization. |
| PKCS#7 & PAdES-B-B incremental signing | `pdfSignatureCore.ts` (`adbe.pkcs7.detached`, `ETSI.CAdES.detached`) | Planned Rust engine (`crates/sign`) | **Verified (Web, Internal)** | Real CMS/DER + `signingCertificateV2` hash check + `sid` cert match; preserves original prefix bytes. **Cross-vendor interop not yet tested.** |
| Signature verification & chain validation | `verifyPdfSignatures`, `validateCertificateChain`, trust pinning | Planned Rust engine | **Verified (Web)** | Checks digest alg (`SHA-256`), digest, CMS sig, `ESSCertIDv2` hash, full-range coverage, expiry, `BasicConstraints`, issuer DN, pinned roots. |
| Signed-PDF modification warning | Memoized `role="alert"` banners in `PdfViewer`, panel & `PdfEditWorkspace` | `modificationWarningIfSigned` | **Verified (Web) / Uncompiled (Android)** | Warns before edits can invalidate existing signatures; save to copy. |
| Permissions (`/P`) & password encryption | `pdfCryptoCore.ts` (`.pcvault` PBKDF2-200k + AES-256-GCM) | `encodePermissions` / `decodePermissions` | **Verified (Web) / Uncompiled (Android)** | Synced print flag, strict KDF/IV validation, filename sanitization; native ISO `/V 5 /R 6` PDF writing requires Rust engine. |
| Dependency & license audit | `DEPENDENCY_AUDIT.md §7` (0 new npm deps, `bun audit` 0 vulns) | `DEPENDENCY_AUDIT.md §2–4` | **Verified** | Zero third-party crypto packages added for Web; all assets `AGENTS.md §1` compliant. |
