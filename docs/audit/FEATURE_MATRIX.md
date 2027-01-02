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
| Office (`DOCX` native / `XLSX`, `PPTX` Tier-0) | `adapters/officeAdapter.ts` | Planned (`crates/office` / PC-014) | **DOCX Implemented (§13); XLSX/PPTX Tier-0** | DOCX supports native editing, search & PDF export (see §13). XLSX/PPTX stay container-inspection only with macro flagging and encrypted rejection. |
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

---

## 12. Offline Office Engine Evaluation (PC-012)

**Location:** `docs/audit/OFFICE_ENGINE_EVALUATION.md`, `docs/architecture/OFFICE_ENGINE_DECISION.md`, `prototypes/office-engines/` (`ooxmlZip.ts`, `docxPrototype.ts`, `xlsxPrototype.ts`, `pptxPrototype.ts`, `benchmark.ts`, `README.md`), `tests/officeEnginePrototypes.test.ts`  
**Production Integration:** **NONE** (evaluation & isolated PoC prototypes only; `src/document/adapters/officeAdapter.ts` and `package.json` unchanged).

| Deliverable | Status | Evidence / Notes |
| :--- | :--- | :--- |
| 22-criteria engine evaluation (`LibreOfficeKit`, `ONLYOFFICE`, `Apache POI 6.x`, `docx4j 17.x`, pure-Rust stack, `Typst 0.15.1`, Companion `Intent`) | **Complete** | `docs/audit/OFFICE_ENGINE_EVALUATION.md` — covers license/GPL/LGPL/MPL/AGPL, F-Droid, Play Store, size, RAM, formulas, charts, fonts, layout, cross-arch. |
| Per-format architecture decision | **Proposed (Awaiting Gate)** | `docs/architecture/OFFICE_ENGINE_DECISION.md` — DOCX (`zip`+`quick-xml`+`docx-rs` ± optional `typst`), XLSX (`calamine`+`ironcalc`+`umya-spreadsheet`/`rust_xlsxwriter`), PPTX (`zip`+`quick-xml`+`ppt-rs`), optional external Collabora/LO `Intent` handoff. |
| Runnable PoC prototypes & security tests | **Verified (TS/Bun PoC)** | `bun test tests/officeEnginePrototypes.test.ts` (**6 pass, 0 fail, 36 expect()**); covers round-trip, formula eval, `#CYCLE!`/`#DIV/0!`, PDF preview, ZIP-bomb, path traversal, CRC-32, XXE/DTD, macro stripping. |
| Reproducible benchmarks | **Verified (TS/Bun PoC)** | `bun run prototypes/office-engines/benchmark.ts` (Small/Medium/Large medians & p95). Native Rust/Android `cargo bench`, `.so` size, and 16 KB alignment marked `NOT RUNNABLE` here. |

---

## 13. Native DOCX Editor (PC-013)

**Location:** `src/docx/opcZip.ts`, `src/docx/docxModel.ts`, `src/docx/docxCodec.ts`, `src/components/DocxEditorWorkspace.tsx`, `src/document/capabilities.ts`, `src/document/adapters/officeAdapter.ts`, `src/components/CreateConvertView.tsx`, `src/App.tsx`, `tests/docxEditor.test.ts`, `apps/pdfcraft-android/android/feature/docx/`  
**Verification:** See `docs/architecture/PC-013_DOCX_EDITOR.md`. Zero new npm dependencies added; `PPTX` remains honestly Tier-0 (`none`). Android Kotlin/Gradle & Rust `crates/office` `NOT RUNNABLE` here.

| Capability | Web Implementation (`src/`) | Android Policy (`feature/docx/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Create & open `.docx` natively (4 templates) | `CreateDocxModal`, `parseDocxBytes`, `App.tsx` | Planned Compose binding | **Verified (Web)** | Never fakes editing by silently converting to PDF; routes directly to `DocxEditorWorkspace`. |
| Paragraphs, character/paragraph formatting, styles, fonts & alignment | `DocxEditorWorkspace`, `docxModel.ts` | Planned Rust engine parity | **Verified (Web)** | Bold/italic/underline/strike, text color, highlight, 7 fonts, 8 styles, line spacing, indent/outdent. |
| Lists, tables, images, page breaks & headers/footers | `DocxEditorWorkspace`, `docxCodec.ts` | Planned Rust engine parity | **Verified (Web)** | Nested bullet/numbered lists, table row/col CRUD with auto-wrap cells, PNG/JPEG resize & alt text, page numbers. |
| Find & replace, undo/redo, print preview & PDF export | `findAndReplaceDocx`, `createDocxHistory`, `exportDocxToPdf` | Planned parity | **Verified (Web)** | Paginated `pdf-lib` export (download or save to library); `window.print()` preview. |
| Safe autosave recovery, versioning & overwrite guard | `saveDocxRecoverySnapshot`, `appendDocxVersionCheckpoint`, Save dialog | `DocxEditorPolicy.kt` | **Verified (Web) / Uncompiled (Android)** | Recovery isolated from source bytes; defaults to `Save a copy`, explicit checkbox required to overwrite. |
| Security (ZIP-bomb, CRC-32, XXE/DTD, OLE, macro strip) | `opcZip.ts` | `DocxEditorPolicy.kt` | **Verified (Web) / Uncompiled (Android)** | Zero-dependency `CompressionStream`/`DecompressionStream`; preserves untouched aux OOXML parts. |
| Compatibility warnings & measured fidelity | `DocxCompatibilityWarning`, `measureDocxFidelity` | `DocxEditorPolicy.kt` | **Verified (Web)** | **100%** overall (`deltas=[]`) on all 4 starter templates & Rich Corpus. Track changes/comments/OMML/charts/SmartArt warned & preserved. |

---

## 14. Native XLSX Editor (PC-014)

**Location:** `src/xlsx/xlsxModel.ts`, `src/xlsx/formulaEngine.ts`, `src/xlsx/xlsxCodec.ts`, `src/xlsx/xlsxPdfExport.ts`, `src/xlsx/xlsxRecovery.ts`, `src/components/XlsxChartPanel.tsx`, `src/components/XlsxEditorWorkspace.tsx`, `src/document/capabilities.ts`, `src/document/adapters/officeAdapter.ts`, `src/components/CreateConvertView.tsx`, `src/App.tsx`, `tests/xlsxEditor.test.ts`, `apps/pdfcraft-android/android/feature/xlsx/`  
**Verification:** See `docs/architecture/PC-014_XLSX_EDITOR.md`. Zero new npm dependencies added; `PPTX` remains honestly Tier-0 (`none`). Android Kotlin/Gradle, Rust `crates/office`, and MS Excel/LibreOffice interop are `NOT RUNNABLE` here.

| Capability | Web Implementation (`src/`) | Android Policy (`feature/xlsx/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Create & open `.xlsx` natively (4 templates) | `CreateXlsxModal`, `parseXlsxBytes`, `App.tsx` | Planned Compose binding | **Verified (Web)** | Routes directly to `XlsxEditorWorkspace`; never pretends XLSX is editable by converting to PDF. |
| Multi-sheet sparse grid & row virtualization | `xlsxModel.ts` (`Map<"R,C", XlsxCell>`), `XlsxEditorWorkspace` | Planned Compose binding | **Verified (Web)** | 10k-row × 6-col (60,001 cells) round-trips in **555.5 ms** (`bun test`). |
| Formulas & dependency recalculation (41 functions) | `formulaEngine.ts` (zero-`eval` DFS) | `XlsxEditorPolicy.kt` | **Verified (Web) / Uncompiled (Android)** | Cross-sheet refs, lazy `IF`/`IFERROR`, `#CYCLE!`, `#DIV/0!`, `#UNSUPPORTED!`. Never flattens `<f>` to `<v>`. |
| Formatting, number formats, borders, alignment & merges | `xlsxModel.ts`, `xlsxCodec.ts` | Planned Rust engine parity | **Verified (Web)** | General/Number/Integer/Currency/Percent/Date/Text, B/I/U, colors, borders, wrap, merged spans. |
| Rows/cols, tables, sorting, auto-filters & freeze panes | `xlsxModel.ts`, `XlsxEditorWorkspace` | Planned Rust engine parity | **Verified (Web)** | Insert/delete row/col, A–Z/Z–A sort, header auto-filter popover, sticky frozen rows/cols. |
| Charts (`column`, `bar`, `line`, `pie`) | `XlsxChartPanel.tsx` (SVG), `xlsxPdfExport.ts` (vector PDF) | Planned Compose binding | **Verified (Web)** | Live-updates on cell edit; OOXML chart XML round-trips. |
| CSV import/export (RFC 4180) & PDF export | `parseCsvRows`, `exportSheetToCsv`, `exportXlsxToPdf` | Planned parity | **Verified (Web)** | Quoted commas/quotes/newlines preserved; landscape US Letter vector PDF output. |
| Find & replace, undo/redo, recovery & overwrite guard | `findCellsInWorkbook`, `xlsxRecovery.ts`, Save modal | `XlsxEditorPolicy.kt` | **Verified (Web) / Uncompiled (Android)** | Defaults to `Save a copy`; explicit checkbox required to overwrite original. |
| Security (OLE, XXE, traversal, macro strip) & warnings | `opcZip.ts`, `xlsxCodec.ts` | `XlsxEditorPolicy.kt` | **Verified (Web) / Uncompiled (Android)** | Strips `vbaProject.bin`, preserves untouched aux XML (`xl/pivotTables/*`), warns on unsupported features. |
| Measured round-trip fidelity | `measureXlsxFidelity` | `XlsxEditorPolicy.kt` | **Verified (Web)** | **100.0%** overall across all 4 starter templates (`blank`, `budget`, `sales`, `inventory`). |

---

## 15. Native PPTX Editor (PC-015)

| Feature | Web Implementation | Android Mirror | Status | Notes |
| --- | --- | --- | --- | --- |
| Create, open & save PPTX | `pptxModel.ts`, `pptxCodec.ts`, `PptxEditorWorkspace.tsx` | `PptxEditorPolicy.kt` | **Verified (Web) / Uncompiled (Android)** | 4 starter templates (`pitch`, `proposal`, `minimal`, `blank`); reuses hardened `opcZip.ts`. |
| Slide CRUD, layouts & dimensions | `pptxModel.ts`, filmstrip & toolbar | Planned Compose binding | **Verified (Web)** | Add/duplicate/delete/reorder slides; 5 layouts; `16:9`, `4:3`, `A4 Landscape` with proportional scaling. |
| Rich text, 8 shapes, images & tables | `PptxSlideCanvas.tsx`, `pptxCodec.ts` | Planned Compose binding | **Verified (Web)** | Drag/resize, inline text & cell editing, layer ordering, PNG/JPEG embedding, solid backgrounds. |
| Speaker notes & slideshow viewer | `PptxPresentOverlay`, notes drawer | Planned Compose binding | **Verified (Web)** | Reads/writes `ppt/notesSlides/notesSlideN.xml`; keyboard nav (`ArrowRight`/`Space`/`Escape`/`N`). |
| PDF export (optional notes pages) | `pptxPdfExport.ts` (`pdf-lib`) | Planned parity | **Verified (Web)** | Exact EMU-to-point slide pages, embedded PNG/JPEG, wrapped text, tables, notes pages. |
| Master/layout/rel/animation preservation | `pptxCodec.ts` | `PptxEditorPolicy.kt` | **Verified (Web) / Uncompiled (Android)** | Preserves masters, themes, `extraRels`, charts, SmartArt, comments, raw `<p:timing>` XML byte-for-byte. |
| Security (OLE, XXE, traversal, macro strip) & warnings | `opcZip.ts`, `pptxCodec.ts` | `PptxEditorPolicy.kt` | **Verified (Web) / Uncompiled (Android)** | Strips `vbaProject.bin`, blocks external fetch, flags unsupported frames in warnings drawer. |
| Save safety, undo/redo & recovery | `pptxRecovery.ts`, Save modal | `PptxEditorPolicy.kt` | **Verified (Web) / Uncompiled (Android)** | Defaults to `Save a copy (recommended)`; explicit overwrite selection; 7d TTL recovery + 8 checkpoints. |
| Measured round-trip fidelity & 40-slide bench | `measurePptxFidelity`, `tests/pptxEditor.test.ts` | `PptxEditorPolicyTest.kt` | **Verified (Web)** | **100.0%** across all 4 templates; 40-slide/126-object bench: `serialize=11.1ms`, `parse=22.0ms`, `101 KB` ZIP. |

---

## 16. Unified Office Workspace Integration (PC-016)

**Location:** `src/document/workspaceRouter.ts`, `src/document/conversionQueue.ts`, `src/document/documentCompare.ts`, `src/document/adapters/officeAdapter.ts`, `src/components/SharedWorkspaceBar.tsx`, `src/components/FileRowItem.tsx`, `src/components/ToolModals.tsx`, `src/App.tsx`, `tests/officeWorkspaceIntegration.test.ts`  
**Verification:** See `docs/audit/PC-016_VERIFICATION_REPORT.md` & `docs/architecture/PC-016_UNIFIED_OFFICE_WORKSPACE.md`. `bun test` **96/96 pass** (12 files, 315 assertions), `compile_applet` + `lint_applet` pass, `bun audit` **0 vulnerabilities**, headless Chromium desktop (`1440×900`), tablet (`768×1024`), & mobile (`390×844`) 0 errors/0 warnings. Android/Rust/external Office interop `NOT RUNNABLE` here.

| Capability | Web Implementation | Status | Notes |
| --- | --- | --- | --- |
| Unified open-document flow & format detection | `resolveWorkspaceRoute`, `App.tsx` `handleFiles` | **Verified (Web)** | Content/OOXML sniffing wins over misleading extensions; mixed-format batches import all formats into native workspaces. |
| Capability routing & native editor preservation | `SharedWorkspaceBar`, `getWorkspaceForFormat` | **Verified (Web)** | Routes PDF, DOCX, XLSX, PPTX to dedicated native editors under a shared 36 px strip; never flattens Office files. |
| Shared file management & copy-by-default save | `FileRowItem.tsx`, `ToolModals.tsx`, `buildUnifiedSavePlan` | **Verified (Web)** | Fixed duplicate format preservation, download MIME types, rename extensions, and XLSX/PPTX row badges. |
| Background conversion queue, progress, cancel & retry | `ConversionQueue`, `OfficeDocumentAdapter.convert()`, `ConversionJobsDrawer` | **Verified (Web)** | Real `DOCX→PDF`, `XLSX→PDF/CSV`, `PPTX→PDF`, identity copy; monotonic progress, cooperative/mid-flight cancel, retry recovery, `docsRef`-safe collision naming. |
| Document comparison (structured & cross-format) | `documentCompare.ts`, `DocumentCompareModal` | **Verified (Web)** | `xlsx-structured`, `pptx-structured`, bounded LCS `text-diff` (`DOCX↔DOCX`, `PDF↔PDF`, `Office↔PDF`), streaming FlateDecode cap (`2 MiB`/`8 MiB`), `aria-modal="true"`. |
| Consistent phone & tablet UI | `SharedWorkspaceBar` responsive layout | **Verified (Web)** | Verified at `390×844`, `768×1024`, and `1440×900` (`scrollW === vw`, `overlaps === false`, `1 job`/`2 jobs` grammar, `Escape` closes drawers cleanly). |

---

## 17. Universal Offline Document Conversion (PC-017)

**Location:** `src/conversion/conversionModel.ts`, `src/conversion/conversionPipeline.ts`, `src/conversion/browserBridges.ts`, `src/components/UniversalConverterModal.tsx`, `src/components/CreateConvertView.tsx`, `src/App.tsx`, `tests/universalConversion.test.ts`, `apps/pdfcraft-android/android/feature/convert/`  
**Verification:** See `docs/architecture/PC-017_UNIVERSAL_CONVERSION.md`. `bun test` **102/102 pass** (13 files), `compile_applet` + `lint_applet` pass, headless Chromium desktop (`1440×900`), tablet (`768×1024`), & mobile (`390×844`) 0 errors/0 warnings. Android Kotlin/Gradle & MS Office/LibreOffice interop `NOT RUNNABLE` here.

| Capability | Web Implementation | Android Mirror | Status | Notes |
| --- | --- | --- | --- | --- |
| 11 input formats (`DOCX`, `XLSX`, `PPTX`, `TXT`, `CSV`, `MD`, `HTML`, `JPG`, `PNG`, `WebP`, `PDF`) | `conversionPipeline.ts` | `ConversionPipelinePolicy.kt` | **Verified (Web) / Uncompiled (Android)** | Zero cloud services; OLE2-encrypted & empty inputs rejected safely. |
| Output targets (`PDF`, `original`, `PNG`, `JPG`, `WebP`, `TXT`, `CSV`) | `conversionPipeline.ts`, `browserBridges.ts` | `ConversionPipelinePolicy.kt` | **Verified (Web)** | Image rasterization/WebP transcoding use local canvas; PDF→TXT supports hex + literal strings offline. |
| Batch queue, progress, cancel, retry & re-run | `UniversalConverterModal.tsx` | Planned WorkManager binding | **Verified (Web)** | Supports device upload & multi-select from library; `Re-run batch` after changing settings. |
| Page range, size, orientation, margins, compression & quality | `conversionModel.ts`, `conversionPipeline.ts` | `ConversionPipelinePolicy.kt` | **Verified (Web)** | Live dashed-margin layout preview; verified `A4`/`Legal` landscape geometry in golden tests. |
| Output validation & honest fidelity reports | `validateConversionOutput`, `buildFidelityReport` | Planned parity | **Verified (Web)** | Validates headers/containers/dimensions/rows; lists preserved, approximated, dropped, unsupported + disclaimer. |
| HTML XSS/script stripping & source preservation | `sanitizeHtmlToBlocks`, `extractHtmlTablesToCsv` | Planned parity | **Verified (Web)** | Strips `<script>`, `<style>`, `<iframe>`, active embeds; source files never mutated. |

---

## 18. Expanded Document Format Support (PC-018)

**Location:** `src/formats/formatEvaluation.ts`, `src/formats/rtfCodec.ts`, `src/formats/odfCodec.ts`, `src/formats/epubCodec.ts`, `src/formats/structuredTextCodec.ts`, `src/document/adapters/extendedAdapter.ts`, `src/components/ExtendedDocumentWorkspace.tsx`, `src/components/SharedWorkspaceBar.tsx`, `src/components/ToolModals.tsx`, `src/components/CreateConvertView.tsx`, `src/document/types.ts`, `src/document/capabilities.ts`, `src/document/runtime.ts`, `src/document/workspaceRouter.ts`, `src/conversion/conversionModel.ts`, `src/conversion/conversionPipeline.ts`, `src/App.tsx`, `tests/extendedFormats.test.ts`, `apps/pdfcraft-android/android/feature/convert/ConversionPipelinePolicy.kt`  
**Verification:** See `docs/architecture/PC-018_DOCUMENT_FORMATS.md`. Zero new npm dependencies added; `bun test` **114/114 pass** (14 files, 408 assertions), `compile_applet` + `lint_applet` pass, headless Chromium desktop (`1440×900`) & phone (`390×844`) 0 errors / 0 warnings. Android Kotlin/Gradle, Rust `crates/*`, and external Office/LibreOffice/Calibre/ADE interoperability are `NOT RUNNABLE` here.

| Format | Tier / Action | Engine & Security Highlights | Status |
| :--- | :--- | :--- | :--- |
| `RTF` (`.rtf`) | Integrated (Preview, partial edit, export PDF/TXT) | Clean-room RTF 1.5–1.9 parser; Windows-1252 `\'xx`, `\uN` with `\ucN` skip; ignores `\object`/`\objdata` OLE payloads with warning; depth cap `64`, output cap `25 MiB`. | **Verified (Web) / Uncompiled (Android)** |
| `ODT` (`.odt`) | Integrated (Read-only preview, export PDF/TXT) | Clean-room ODF 1.2/1.3 reusing `opcZip.ts`; uncompressed `mimetype` first; rejects `manifest:encryption-data` & XXE; strips/flags `Basic/`/`Dialogs/`/`Scripts/` macros. | **Verified (Web) / Uncompiled (Android)** |
| `ODS` (`.ods`) | Integrated (Read-only preview, export PDF/CSV/TXT) | Sheet tabs + verbatim `table:formula` preservation; caps repeats (`256` cols / `5,000` rows) & skips trailing Calc empty repeats; strips macros & rejects XXE. | **Verified (Web) / Uncompiled (Android)** |
| `ODP` (`.odp`) | Integrated (Read-only preview, export PDF/TXT) | Slide cards + speaker notes; 16:9 PDF export; strips macros & rejects encrypted manifest / XXE. | **Verified (Web) / Uncompiled (Android)** |
| `EPUB` (`.epub`) | Integrated (Read-only preview, export PDF/TXT) | EPUB 2/3 chapter nav + Dublin Core metadata; bare `<!DOCTYPE html>` allowed while blocking `<!ENTITY`/subsets/`SYSTEM`/`PUBLIC`; rejects DRM chapters, warns on benign font obfuscation; strips `<script>`/`<style>`/`<iframe>`. | **Verified (Web) / Uncompiled (Android)** |
| `XML` (`.xml`) | Integrated (Preview, edit, export PDF/TXT) | Well-formedness validator, nesting cap `64`, attr cap `256`, node cap `50,000`, XXE/DTD blocked. | **Verified (Web) / Uncompiled (Android)** |
| `JSON` (`.json`) | Integrated (Preview, edit, export PDF/CSV/TXT) | Depth cap `64`; filters `__proto__`/`constructor`/`prototype` keys on CSV export; rejects non-arrays for CSV. | **Verified (Web) / Uncompiled (Android)** |
| `TSV` (`.tsv`/`.tab`) | Integrated (Preview, edit, export PDF/CSV/TXT) | RFC 4180 CSV conversion with proper quoted tabs/newlines/quotes handling; table preview. | **Verified (Web) / Uncompiled (Android)** |
| `YAML`, `RST`, `LaTeX`, `AsciiDoc` | **Deferred by quality gate** | Intentionally excluded until audited, lightweight, license-compatible offline engines are approved. Surfaced transparently in `CreateConvertView`. | **Deferred** |

---

## 19. On-Device Document Scanner (PC-019)

**Location:** `src/scanner/scannerModel.ts`, `src/scanner/imageProcessing.ts`, `src/scanner/canvasBridge.ts`, `src/components/DocumentScannerWorkspace.tsx`, `src/components/CreateConvertView.tsx`, `src/App.tsx`, `tests/documentScanner.test.ts`, `apps/pdfcraft-android/android/feature/scanner/`  
**Verification:** See `docs/architecture/PC-019_DOCUMENT_SCANNER.md`. Zero new npm dependencies and zero cloud scanning services; `bun test` **126/126 pass** (15 files, 408 expect()), `compile_applet` + `lint_applet` pass, headless Chromium desktop (`1440×900`), tablet (`768×1024`), & phone (`390×844`) verified with 0 console errors / 0 warnings. Android Kotlin/Gradle & physical camera hardware testing are `NOT RUNNABLE` here.

| Capability | Web Implementation (`src/`) | Android Policy (`feature/scanner/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Live camera capture & torch/facing-mode controls | `DocumentScannerWorkspace.tsx` (`getUserMedia`) | `DocumentScannerPolicy.kt` | **Verified (Fallback Web) / Uncompiled (Android)** | Handles `permission-denied`, `not-found`, `in-use`, `insecure-context`, `unsupported` with Retry + Gallery fallback. |
| Gallery multi-image import (EXIF-aware) | `canvasBridge.ts` (`createImageBitmap`) | Planned Photo Picker binding | **Verified (Web)** | Capped by device compatibility profile (`1600`/`2000`/`2400 px`). |
| Auto document edge detection & live overlay | `detectDocumentEdges` (Otsu + Sobel hull quad) | Planned CameraX/native parity | **Verified (Web)** | Achieved `99% edge lock` on skewed shadowed receipt fixture; safe inset fallback when edges are unclear. |
| Perspective correction & manual 4-corner crop | `warpPerspective` (8×8 homography, bilinear), draggable SVG handles | `isConvexQuad`, `computeOutputDimensions` | **Verified (Web) / Uncompiled (Android)** | Touch & pointer-friendly corner handles, `Auto-detect`, `Full frame`, `Reset edges`. |
| Rotation, presets & enhancement modes | `rotatePixelBuffer`, `applyScanEnhancements` | `ScanPresetId`, `ScanColorMode` | **Verified (Web) / Uncompiled (Android)** | `Receipt`, `Notes`, `Book`, `Printed page`; `Original`, `Enhanced`, `Grayscale`, adaptive Bradley–Roth `B&W`. |
| Low light, shadow & uneven background cleanup | `analyzeScanLighting`, integral-image normalization | Planned native parity | **Verified (Web)** | Locally flattens diagonal shadows and dim lighting; flags hints automatically. |
| Multi-page filmstrip, reorder, duplicate & delete | `DocumentScannerWorkspace.tsx`, `reorderScanPages`, `removeScanPage` | `reorderPages` | **Verified (Web) / Uncompiled (Android)** | Add pages from camera or gallery; keyboard shortcuts (`ArrowLeft`/`ArrowRight`/`Space`/`Escape`). |
| Offline PDF generation & save to library | `generateScannedPdfBytes` (`pdf-lib`) | Planned native exporter | **Verified (Web)** | Supports `Auto`, `A4`, `US Letter`, and `Receipt (80mm)` roll width with `Compact`/`Balanced`/`Crisp` presets. |

---

## 20. Fully Offline OCR (PC-020)

**Location:** `src/ocr/ocrModel.ts`, `src/ocr/ocrEngine.ts`, `src/ocr/ocrBrowserBridge.ts`, `src/components/OcrWorkspace.tsx`, `src/components/ToolsView.tsx`, `src/components/CreateConvertView.tsx`, `src/App.tsx`, `tests/offlineOcr.test.ts`, `apps/pdfcraft-android/android/feature/ocr/`, `docs/audit/OCR_ENGINE_EVALUATION.md`, `docs/architecture/PC-020_OFFLINE_OCR.md`  
**Verification:** Zero new npm dependencies (`bun audit`: 0 vulnerabilities across 179 packages), zero cloud OCR calls, zero external requests, and zero silent downloads. `bun test` **132/132 pass** (16 files, 408 expect()), `compile_applet` + `lint_applet` pass. Chromium (`1440×900`, `1024×768`, `768×1024`, `390×844` landscape/portrait, and `setOffline(true)`) verified `boxDelta: 0` SVG box alignment, `0` horizontal overflow, stale-state reset on re-run, honest language gating (`downloadBtns: 0`), and `Save Searchable PDF` opening directly in the viewer. Android Kotlin/Gradle & native `libtesseract` (`hin`/`guj` `tessdata_fast`) are `NOT RUNNABLE` here.

| Capability | Web Implementation (`src/`) | Android Policy (`feature/ocr/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| OCR engine evaluation & architecture | `docs/audit/OCR_ENGINE_EVALUATION.md` | `OfflineOcrPolicy.kt` | **Complete** | Recommends Apache-2.0 Tesseract 5 (`tessdata_fast`) for native Android/Rust; rejects GMS ML Kit for sovereign/F-Droid builds. |
| Priority language gating (`eng`, `hin`, `guj`) | `DEFAULT_OCR_LANGUAGE_PACKS`, `canRunOcrForLanguage` | `priorityLanguages`, `canRecognize` | **Honest / Verified** | `eng` basic printed Latin ready offline; **`hin` and `guj` honestly marked `Assets required` (not claimed supported yet).** |
| Explicit local language pack import & validation | `validateLanguagePackBytes` (`.pcocr` & `.traineddata`), IndexedDB | `isValidTraineddataSize` | **Verified (Web) / Uncompiled (Android)** | SHA-256 checksum, control-char filename blocking, `.pcocr` `[0,1]` feature/length bounds, `.traineddata` signed 64-bit `-1` & `>= headerLen` checks, 32/64 MB caps, zero silent downloads. |
| Text extraction, confidence boxes & correction | `recognizePixelBuffer`, `OcrWorkspace.tsx` | `UNCERTAIN_CONFIDENCE_THRESHOLD` | **Verified (Web)** | Synthetic English corpus: **100.0% char / 100.0% word** (`clean-memo`, `receipt-totals`, `shadowed-low-light`). Aspect-ratio-locked preview wrapper (`boxDelta: 0` on desktop, tablet & phone); re-run clears stale edits/pages. |
| Multi-page background job, cancel & low-memory | `runOcrBatchJob`, `evaluateOcrMemoryBudget` | `computeMemoryBudget`, `parsePageRange` | **Verified (Web) / Uncompiled (Android)** | Sequential 1-page-at-a-time processing with canvas teardown, mid-job cancellation, and clean failure reporting. |
| Searchable PDF generation & library save | `generateSearchablePdfBytes` (`pdf-lib`, `opacity: 0`) | Planned native exporter | **Verified (Web)** | Verified in Chromium opening directly in reader with searchable text layer; honors text corrections and warns transparently on non-WinAnsi Unicode (`hin`/`guj`) until OFL TTF font subsets are bundled. |

**Known Limitations (PC-020):**
- Cold-offline Web PDF viewer rendering fails to fetch lazy `pdf.worker.mjs` from Vite dev server without a pre-cached bundle / Service Worker (OCR itself & searchable PDF generation succeeded fully offline).
- `pageImagesRef` retains per-page JPEG preview data URLs in JS heap until saved/closed (fine for typical scans; large 100+ page batches will need temp OPFS/IndexedDB spill).
- Non-secure `http://` WebViews lack `crypto.subtle` and fall back to a non-cryptographic tag (`noncrypto-...`) for SHA-256 display; Android native builds always use real SHA-256.
- Native Kotlin package names remain mixed across feature folders (`com.pdfcraft.feature.ocr`, `convert`, `pptx`, `scanner` vs `ai.storyteller.pdfcraft.*` vs `io.github.dikshant363.pdfcraft.*`) until Gradle unification.

---

## 21. On-Device AI Intelligence Platform — Design Gate (PC-021)

**Location:** `docs/ai/AI_ARCHITECTURE.md`, `INFERENCE_ENGINE_EVALUATION.md`, `MODEL_COMPATIBILITY.md`, `MODEL_MANAGEMENT.md`, `LOCAL_RAG_ARCHITECTURE.md`, `DOCUMENT_INTELLIGENCE.md`, `DEVICE_RESOURCE_PROFILES.md`, `PRIVACY_AND_SECURITY.md`, `AI_BENCHMARKS.md`, `AI_IMPLEMENTATION_ROADMAP.md`  
**Status:** **Design Complete — Production Inference NOT Implemented Yet** (awaiting owner approval before `PC-022`). Zero code/dependency changes made in PC-021; zero cloud AI; zero automatic model downloads.

| Deliverable | Status | Notes |
| :--- | :--- | :--- |
| Engine evaluation & license register | **Complete (Design)** | Recommends `llama.cpp` (MIT, `arm64-v8a`, CPU NEON/dotprod/i8mm/KleidiAI, opt-in Vulkan/OpenCL) in isolated `:ai` process; rejects MediaPipe LLM (deprecated) & MLC compiled `.so` imports. |
| Model & license matrix | **Complete (Design)** | Covers `Qwen3`, `Qwen2.5`, `Llama 3.2`, `Gemma 3`, `Phi-4-mini`, `SmolLM2`, embeddings (`multilingual-e5-small`, `nomic-embed-text-v1.5`, `bge-small-en-v1.5`, `all-MiniLM-L6-v2`, `EmbeddingGemma`), and optional rerankers. |
| Manual SAF import, GGUF validator & lifecycle | **Complete (Design — PC-022)** | Reuses `PathGuard`, `Sha256Hasher`, `TempFileVault`; strictly blocks `.pt`/`.pth`/`.pkl`/`.so`. |
| Local RAG, `sqlite-vec` + FTS5 & citations | **Complete (Design — PC-023)** | Strict `documentKey` isolation, `[S#]` citation verifier, evidence-or-abstain rule, deterministic math/diff guardrails. |
| Device profiling, `:ai` isolation & threat model | **Complete (Design)** | Android 12+ RAM/thermal/battery profiles, untrusted-data prompt framing, log redaction, auto-backup exclusion. |
| Production inference / RAG runtime | **Not Implemented** | Intentionally deferred until PC-021 approval and native Android/Rust toolchain access. |

---

## 22. Manual Offline AI Model Import & AI Model Hub (PC-022)

**Location:** `src/ai/aiModelTypes.ts`, `src/ai/ggufValidator.ts`, `src/ai/modelCatalog.ts`, `src/ai/modelPipeline.ts`, `src/ai/aiModelStorageBridge.ts`, `src/components/AiModelHubModal.tsx`, `src/components/OfflineAiPanel.tsx`, `src/components/ToolsView.tsx`, `src/App.tsx`, `tests/aiModelManager.test.ts`, `apps/pdfcraft-android/android/core/ai-models/`, `docs/ai/PC-022_MODEL_MANAGER_AND_HUB.md`  
**Status:** **Implemented & Verified on Web Companion** (zero new npm dependencies). Android Kotlin policy mirror written (`io.github.dikshant363.pdfcraft.ai.models`); Gradle execution & native `llama.cpp` token generation remain `NOT RUNNABLE` here.

| Capability | Web Implementation (`src/`) | Android Policy (`core/ai-models/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Safe GGUF v2/v3 parser & executable blocker | `ggufValidator.ts` (`parseAndValidateGguf`) | `AiModelManagerPolicy.validateMagicBytes` / `validateFileName` | **Verified (Web) / Uncompiled (Android)** | Blocks ELF/MZ/DEX/ZIP/PT/pickle/`#!`/PDF, traversal, unsafe extensions, and overflowing tensor offsets. |
| Shared validation/install pipeline | `validateAndInstallModelBytes` (`modelPipeline.ts`) | `storageKeyFor`, `IMPORT_HEADROOM_MULTIPLIER` | **Verified (Web) / Uncompiled (Android)** | Identical checks for manual import AND in-app downloads; SHA-256 constant-time verify & duplicate prevention. |
| Manual import, lifecycle & health checks | `AiModelHubModal.tsx` (`Installed` tab) | `canActivate` | **Verified (Web)** | File picker, optional expected SHA-256, progress/cancel, activate, switch, replace, restore prev, health check, explicit delete confirm. |
| AI Model Hub discovery, filters & compare | `modelCatalog.ts` (11 models), `Discover` & `Recommended` tabs | `ALLOWED_HOSTS`, `estimateRuntimeRamMb` | **Verified (Web)** | Search/filter/side-by-side compare (up to 3), device RAM+KV-cache profiling (`low-resource` / `balanced` / `performance`). |
| Opt-in resumable download manager | `AIModelDownloadManager` (`Range`, cancel, retry) | `DownloadStatus`, `validateDownloadUrl` | **Verified (Web unit tests) / Uncompiled (Android)** | `networkDiscoveryEnabled` defaults strictly to **`false`**. Partial/corrupt downloads are never installed. |
| Strict offline-first privacy & zero cloud AI | Default-off toggle, HTTPS allowlist, zero API tokens | `networkDiscoveryEnabled = false` | **Verified (Web)** | Downloading is the only optional network action; zero documents ever leave the device. |
| Native `llama.cpp` inference execution | Metadata/registry management only | Deferred to `:ai` native process | **Not Implemented (CI/Device Req.)** | Disclosed honestly in UI (`OfflineAiPanel`) and `PC-022_MODEL_MANAGER_AND_HUB.md`. |

---

## 23. Offline AI Assistant (PC-023)

**Location:** `src/ai/promptGuard.ts`, `src/ai/localRag.ts`, `src/ai/documentContextExtractor.ts`, `src/ai/assistantEngine.ts`, `src/components/OfflineAiPanel.tsx`, `src/components/PdfViewer.tsx`, `src/components/ToolsView.tsx`, `src/App.tsx`, `tests/offlineAiAssistant.test.ts`, `apps/pdfcraft-android/android/feature/assistant/`, `docs/ai/PC-023_OFFLINE_AI_ASSISTANT.md`, `docs/audit/PC-023_VERIFICATION_REPORT.md`  
**Status:** **Verified (Web Companion — 163/163 tests pass, 594 assertions, 0 vulnerabilities, offline Chromium verified)** (zero new npm dependencies, zero external network calls). Android Kotlin policy mirror written (`io.github.dikshant363.pdfcraft.feature.assistant`); Gradle execution & native `llama.cpp` generation remain `NOT RUNNABLE` here.

| Capability | Web Implementation (`src/`) | Android Policy (`feature/assistant/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| All 14 local document tasks | `assistantEngine.ts`, `OfflineAiPanel.tsx` | Planned `:ai` engine binding | **Verified (Web)** | Ask, Summarize, Explain, Dates/Names, Tasks, Study Notes, Flashcards, Quiz, Translate (Hindi gloss `बजट` verified offline; honest neural limit), Compare, Sheet Data, Semantic Search, Draft, Suggest Redactions. |
| Local embeddings, hybrid RAG & offline PDF fallback | `localRag.ts`, `documentContextExtractor.ts` | `filterChunksByDocumentKey`, `verifyCitations` | **Verified (Web) / Uncompiled (Android)** | Strict `documentKey` isolation (including `''`), `[S#]` citation verifier, context-token budgeting, PC-018 codec extraction (`.odt`/`.ods`/`.odp`/`.epub`/`.rtf`/`.xml`), and pure-JS PDF stream fallback when `pdf.worker.mjs` fails offline. |
| Prompt-injection defense & framing | `promptGuard.ts` (nonce fences, sanitizer) | `detectPromptInjection`, `sanitizeUntrustedText` | **Verified (Web) / Uncompiled (Android)** | Neutralizes zero-width/bidi smuggling Unicode, `<|im_start|>`, `[INST]`, `<<SYS>>`, forged fences, override/exfil phrases, and `compare` diffs; surfaces amber warning banner. |
| Streaming, cancel, model selection & responsive UI | `AbortSignal`, `onToken`, PC-022 selector | Planned `:ai` streaming bridge | **Verified (Web)** | Single DOM mount (`selectCount: 1`), `0` overflow at `1440×900` / `768×1024` / `390×844`, non-overlapping zoom pill (`absolute right-4 bottom-3`), capture-phase `Escape` priority. |
| Zero auto-modification & full secret masking | Masked checklist + confirmation modal | `requiresUserConfirmationBeforeMutation` | **Verified (Web) / Uncompiled (Android)** | Full masking for `api-secret` (`••••••••`) & `password=...` (`password=••••••••`) with zero leaked tail; explicit `alertdialog` confirmation required. |
| Offline-mode & privacy regression tests | `tests/offlineAiAssistant.test.ts` (14 tests) | `OfflineAssistantPolicyTest.kt` (5 tests) | **Verified (Web) / Uncompiled (Android)** | Asserts `fetchCalls === 0`, zero cross-doc leak, zero-width & diff injection caught, offline PDF fallback, full secret masking, cancellation. |

**Known Limitations (PC-023):**
- Web runtime executes deterministically from the active PC-022 model's context length/identity; real ARM64 GGUF neural generation & translation require native Android `llama.cpp` (`:ai`).
- Cold-offline `pdf.worker.mjs` logs 1 `ERR_INTERNET_DISCONNECTED` in dev mode (AI extraction recovers via pure-JS fallback).
- `AiModelHubModal` lacks `Escape` dismissal; `semantic-search` does not yet apply PC-006 `searchPrivacy` exclusions.
- Home importer rejects raw `.txt` files (`is not supported yet`); PDF/Office/PC-018 formats import directly.

---

## 24. User-Managed Document Synchronization (PC-024)

**Location:** `src/sync/syncTypes.ts`, `src/sync/syncSecurity.ts`, `src/sync/syncProviders.ts`, `src/sync/syncEngine.ts`, `src/sync/syncStorageBridge.ts`, `src/components/SyncManagerModal.tsx`, `src/components/ToolsView.tsx`, `src/components/SettingsView.tsx`, `src/App.tsx`, `tests/documentSync.test.ts`, `apps/pdfcraft-android/android/feature/sync/`, `docs/sync/PC-024_USER_MANAGED_SYNC.md`  
**Status:** **Verified (Web Companion — 171/171 tests pass, 666 assertions, 0 new npm dependencies, live Chromium verified)** (`1440×900`, `768×1024`, `390×844`: `0` overflow, `0` console errors/warnings, `0` page errors, `0` external requests). Android Kotlin policy mirror written (`feature/sync/SyncEnginePolicy.kt`); Gradle/WorkManager/Keystore execution & live remote WebDAV/OAuth exchange remain `NOT RUNNABLE` here.

| Capability | Web Implementation (`src/`) | Android Policy (`feature/sync/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Local-only default & explicit upload authorization | `createDefaultSyncConfig()` (`enabled: false`, `uploadAuthorized: false`), `executeDocumentSync` | `canUpload` | **Verified (Web) / Uncompiled (Android)** | Zero mandatory cloud; refuses sync completely when disabled and blocks uploads unless explicitly authorized. |
| AI model & Digital ID hard blocklist | `isForbiddenForSync()` | `isForbiddenForSync` | **Verified (Web) / Uncompiled (Android)** | Never syncs `.gguf`/`.ggml`/`.onnx`/`.rten`/`.safetensors`/`.pt`/`.traineddata`/`.pcocr`, `.p12`/`.pfx`/`.pem`/`.key`/`.pcvault`, or temp/journal files. |
| Provider abstraction & auth flows | `LocalFolderSyncProvider`, `WebDavSyncProvider`, OAuth PKCE `S256` URL builders (`Google Drive`, `Dropbox`, `OneDrive`) | `SyncEnginePolicy.kt` | **Verified (Web) / Uncompiled (Android)** | Zero bundled client secrets; fixed draft provider selection (`providerDraft`) in `SyncManagerModal.tsx` so WebDAV/Nextcloud inputs show immediately before validation on Save. |
| Upload, download, manual & optional scheduled sync | `syncEngine.ts`, `isScheduledSyncDue` | Planned WorkManager `UNMETERED` | **Verified (Web) / Uncompiled (Android)** | Verified live upload of `pc024_sync_test.pdf`; supports `manual`/`15m`/`1h`/`6h` + `wifiOnly` toggle. |
| 3-way conflict detection, resolution & versioning | `planSyncOperations`, `resolveSyncConflict`, capped version snapshots (10/file) | `decideSyncAction` | **Verified (Web) / Uncompiled (Android)** | Never overwrites diverged docs silently; supports `keep-local`, `keep-remote`, and `keep-both` conflict sibling copies. |
| Interrupted-sync recovery, retry & integrity check | Write-ahead `SyncJournalEntry`, bounded exponential retry, SHA-256 verification | `isValidHttpsRemote` | **Verified (Web) / Uncompiled (Android)** | Preserves journal on SHA-256 mismatch or `503` failure; handles WebDAV `If-Match` `412` as conflict; rejects XXE/DTD XML & cleartext HTTP/SSRF. |

**Known Limitations (PC-024):**
- Remote WebDAV servers accessed from a browser require CORS headers (native Android OkHttp has no CORS limitation).
- Google Drive, Dropbox, and OneDrive adapters provide `S256` PKCE authorization URL contracts without bundled OAuth client secrets; live token exchange runs on native Android builds with a user/build-supplied public Client ID.
- On Web, Local Folder sync uses an IndexedDB vault fallback when the OS `showDirectoryPicker` API is not used.

---

## 25. Local Backup & Recovery (PC-025)

**Location:** `src/backup/backupTypes.ts`, `src/backup/backupCodec.ts`, `src/backup/backupStorageBridge.ts`, `src/components/BackupRecoveryModal.tsx`, `src/components/ToolsView.tsx`, `src/components/SettingsView.tsx`, `src/App.tsx`, `tests/backupAndRecovery.test.ts`, `apps/pdfcraft-android/android/feature/backup/`, `docs/backup/PC-025_BACKUP_AND_RECOVERY.md`, `docs/audit/PC-025_VERIFICATION_REPORT.md`  
**Status:** **Verified (Web Companion — 177/177 tests pass, 741 assertions, 0 vulnerabilities, 0 new npm dependencies, offline Chromium verified)** (`1440×900`, `768×1024`, `390×844`: `0` overflow, `tabClip: 0`, `pageErrors: []`, `consoleErrors: []`, `externalReqs: []`). Android Kotlin policy mirror updated (`feature/backup/BackupRecoveryPolicy.kt`); Gradle/SAF/Keystore & Rust targets remain `NOT RUNNABLE` here.

| Capability | Web Implementation (`src/`) | Android Policy (`feature/backup/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| User-selected destination & SAF permissions | `pickSafLikeBackupDirectory`, `assertDestinationWritable` | `isDestinationWritable` | **Verified (Web) / Uncompiled (Android)** | Explicit `granted`/`revoked`/`needs_regrant`/`unavailable` states; local vault & `.pcbak` download fallbacks. Zero PdfCraft cloud. |
| Granular scopes & optional model-file opt-in | `BackupScopeSelection`, `BackupRecoveryModal.tsx` | `isAllowedModelFile` | **Verified (Web) / Uncompiled (Android)** | Backs up documents, metadata/annotations/history/search index, settings, user-selected model metadata (default off), and optional model weights (strict explicit opt-in). |
| Encrypted `.pcbak` archives & secret/exec blocklist | `createBackupArchive` (`PBKDF2-SHA256` 200k + `AES-256-GCM`) | `isBlockedFromBackup`, `isValidKdfIterations` | **Verified (Web) / Uncompiled (Android)** | Default-on encryption with AAD binding & strength meter; blocks `.p12`/`.pfx`/`.pem`/`.key`/`.pcvault`/executables. Ephemeral passphrases cleared on modal close. |
| Integrity checks, partial corruption & versioning | `inspectBackupArchive` (`archiveSha256Hex`, CRC-32, `checksums.json` + manifest hashes) | `isValidEntryPath` | **Verified (Web) / Uncompiled (Android)** | Binds metadata/settings/model-metadata/annotation hashes directly in `manifest.json` so tampering is caught even without `checksums.json`; evicts pruned vault archive blobs. |
| Restore preview, selective restore & conflict safety | `buildRestorePreview`, `executeSelectiveRestore`, `sanitizeJsonObject` | `canRestoreItem`, `isValidModelStorageKey`, `canRestoreModelFile` | **Verified (Web) / Uncompiled (Android)** | Defaults strictly to `keep-both` (`skip` for settings); `replace` blocked unless `explicitOverwriteConfirmed === true` (including model files); strips `__proto__`/`constructor`/`prototype`; merges `docsMeta` non-destructively; routes extended non-PDF formats safely. |
| Interrupted operation recovery & responsive UI | Write-ahead `BackupJournalEntry`, `AbortSignal`, 4-tab modal | Planned WorkManager parity | **Verified (Web)** | Preserves untouched docs on cancel/failure; verified offline Chromium creation/decryption/restore and mobile `390px` tabs (`tabClip: 0`), `Escape` closes cleanly. |

**Known Limitations (PC-025):**
- Browser IndexedDB vault caps practical backup archives safely (512 MiB codec limit / 256 MiB model blob cap); multi-GB AI model file streaming runs via native Android `ContentResolver` + SAF.
- When `showDirectoryPicker` is unavailable (non-Chromium / mobile browsers), Web falls back cleanly to local vault storage + portable `.pcbak` downloads.
- In Vite dev mode, opening a newly restored PDF while cold-offline logs 1 `ERR_INTERNET_DISCONNECTED` for the lazy `pdf.worker.mjs` dynamic import (backup/restore itself works fully offline).

---

## 26. Professional PdfCraft Tools (PC-026)

**Location:** `src/pro/proToolsTypes.ts`, `src/pro/proToolsEngine.ts`, `src/components/ProfessionalToolkitModal.tsx`, `src/components/ToolsView.tsx`, `src/App.tsx`, `tests/proToolkit.test.ts`, `apps/pdfcraft-android/android/feature/pro/`, `docs/pro/PC-026_PROFESSIONAL_TOOLS.md`  
**Status:** **Verified (Web Companion — 7/7 PC-026 suites, 68 assertions; 177/177 prior suites pass across 20 files; 0 new npm dependencies; live Chromium verified)** (`1440×900`, `768×1024`, `390×844`: `overflow: false`, `dialogOverflow: false`, `closedOnEsc: true`, `pageErrors: []`, `consoleErrors: []`, `consoleWarnings: []`, `externalReqs: []`). Android Kotlin policy mirror written (`feature/pro/ProToolkitPolicy.kt` + test); Gradle/Android SDK and Rust targets remain `NOT RUNNABLE` here.

| Capability | Web Implementation (`src/`) | Android Policy (`feature/pro/`) | Status | Notes |
| :--- | :--- | :--- | :--- | :--- |
| Organize (`Merge`, `Split`, `Batch rename`, `Images to PDF`) | `ProfessionalToolkitModal.tsx`, `planBatchRename`, `CombineModal` handoff | `validateSafeFileName` | **Verified (Web) / Uncompiled (Android)** | Safe filename validation, Windows reserved name & traversal blocking, collision auto-numbering, confirmation & `undoMap`. |
| Optimize (`Compress`, `Batch convert`, `PDF to images`, `Watermarks`, `Page numbering`) | `applyProWatermarkCore`, `applyProPageNumbersCore`, modal handoffs | Planned Compose/Rust binding | **Verified (Web)** | WinAnsi-safe text, clamped size/opacity/angle/margin, optional `pageRange`, `skipFirstPage`. Copy-only save behavior. |
| Metadata cleanup | `inspectPdfMetadataCore`, `cleanPdfMetadataCore` | Destructive confirmation gate | **Verified (Web) / Uncompiled (Android)** | Strips Info dict + trailer pointer, XMP `/Metadata`, `/PieceInfo`, JS/Launch, embedded files, optional `/Annots`; enforces `confirmedDestructive` and verifies `verifiedClean` on re-parse. |
| Password protection & Local backup/restore | Reuses `encryptPdfWithPassword` (`.pcvault`) & `BackupRecoveryModal` handoff | Reuses PC-011 / PC-025 policies | **Verified (Web)** | Strength meter, ephemeral passwords cleared on close, zero silent overwrites. |
| Verified irreversible redaction | `redactPdfContentCore` (`content-scrub` & `rasterize-pages`) | Redaction confirmation gate | **Verified (Web) / Uncompiled (Android)** | Enforces `confirmedIrreversible`. `content-scrub` rewrites literal `(...)` & hex `<...>` stream strings, `/Annots`, Info dict & XMP, then re-scans output (`verifiedClean`). `rasterize-pages` rebuilds in fresh `PDFDocument.create()` so zero orphaned objects survive. |
| PDF/A check & best-effort prepare | `inspectPdfAComplianceCore`, `preparePdfABestEffortCore` | Honest PDF/A status mirror | **Verified (Web) / Uncompiled (Android)** | Audits encryption, JS/Launch, XMP `pdfaid`, `/OutputIntents`, font embedding, attachments. Strips JS/Launch & writes clean XMP `PDF/A-2b`; honestly keeps `canClaimFullCertification = false` (no veraPDF/full font subsetting in pure TS). |
| Document comparison & Accessibility check | `DocumentCompareModal` handoff, `auditPdfAccessibilityCore` | Accessibility scoring mirror | **Verified (Web) / Uncompiled (Android)** | Weighted `0–100` structural audit (`/MarkInfo`, `/StructTreeRoot`, `/Lang`, `/Title`, scanned-page OCR hint, `/Alt`, `/Contents`/`/TU`, `/Outlines` on 4+ pages). |

**Known Limitations (PC-026):**
- Android Gradle (`java`/`javac`/`gradle`/`adb`) and Rust (`rustc`/`cargo`) toolchains are unavailable in this container (`NOT RUNNABLE`).
- Pure-TypeScript PDF/A preparation does not run veraPDF validation or automatic font subset embedding, so `canClaimFullCertification` remains `false`.
- Text-only `content-scrub` removes matching literal/hex stream strings, annotations, metadata, and raw bytes; image-embedded text on scanned pages requires `rasterize-pages` (or PC-020 OCR first).

---

## 27. Complete Security & Privacy Audit (PC-027)

**Location:** `docs/audit/PC-027_SECURITY_PRIVACY_AUDIT.md`, `walkthrough.md`, `tests/securityAuditRegression.test.ts`, hardened modules in `src/sync/`, `src/docx/`, `src/formats/`, `src/ai/`, `src/security/`, `src/lib/pdfEngine.ts`, and Android Kotlin mirrors (`SyncEnginePolicy.kt`, `AiModelManagerPolicy.kt`, `OfflineAssistantPolicy.kt`)  
**Status:** **Verified (Web Companion — 14 findings fixed, 16/16 new regression tests pass, `bun audit` 0 vulnerabilities across 179 packages, `compile_applet` & `lint_applet` pass)**

| Audit Pillar | Result | Key Controls / Fixes Verified |
| :--- | :--- | :--- |
| Cloud AI / hidden downloads / unauthorized uploads | **Verified Clean** | Default-off AI discovery (`false`) and local-only sync (`enabled: false`, `uploadAuthorized: false`); hard blocklist for models, OCR packs, keys & `.pcvault`. |
| Sync SSRF, redirects, integrity & OAuth PKCE | **Hardened & Verified** | IPv6-mapped IPv4, link-local, ULA, unspecified & trailing-dot blocking; `redirect: 'manual'`; constant-time `SHA-256` header check; `PROPFIND` safe decoding & byte caps; PKCE `state >= 16` & HTTPS/loopback redirects. |
| Archive & format parsing (OPC, EPUB, ODF) | **Hardened & Verified** | Case-insensitive XML/XXE, EPUB DRM, and ODF manifest encryption lookups; single/double-quoted relationship & DRM attribute handling. |
| AI model hub, GGUF validator & prompt guard | **Hardened & Verified** | URL credential/port/trailing-dot/`[::1]` blocking; post-redirect allowlist check; download byte caps; strict `.gguf` allowlist; crypto-random nonces & sanitized `refId`/`location`. |
| Cryptography, Digital IDs & PDF engine | **Hardened & Verified** | PBKDF2 iteration & salt/IV/ciphertext bounds on ID import; constant-time AAD check & metadata bounds on `.pcvault`; removed silent CMS signer cert fallback; pure in-memory image data-URL parser (zero `fetch()` in `pdfEngine.ts`). |
| Logs, secrets & dependency vulnerabilities | **Verified Clean** | `0` `console.*` calls in `src/`; expanded secret redaction (`X-API-Key`, `refresh_token`, `api_key`); `bun audit` 0 vulns (179 packages). |
| Android Gradle & Rust CI checks | **`NOT RUNNABLE`** | Policy mirrors updated (`SyncEnginePolicy.kt`, `AiModelManagerPolicy.kt`, `OfflineAssistantPolicy.kt`); JDK/Gradle/Rust toolchains absent in this container. |

---

## 28. Complete Quality Assurance & Release Readiness (PC-028)

**Location:** `docs/audit/PC-028_QUALITY_ASSURANCE_REPORT.md`, `tests/pc028QaMatrix.test.ts`, `tests/pc028PerformanceBench.ts`, defensive fix in `src/pptx/pptxCodec.ts`  
**Status:** **Verified on Web Companion (`211/211` tests, `929` assertions across 23 files; `compile_applet` & `lint_applet` pass; live Chromium UI/a11y pass). Native Android/Rust/Hardware items remain honestly `NOT RUNNABLE` here.**

| QA Area | Status | Actual Result |
| :--- | :--- | :--- |
| Document & format matrix (12 required types) | **PASS (Web)** | Complex PDF, `.pcvault` PDF, PAdES-B-B signed PDF, AcroForm PDF, DOCX (`100%`), XLSX (`100%`), PPTX (`100%`), CSV, Markdown, HTML, scanned OCR, and corrupted/malformed inputs all pass in `tests/pc028QaMatrix.test.ts`. |
| Performance & memory benchmark | **MEASURED (Web/TS)** | Chromium startup `545 ms` DCL / `549 ms` load, `31.57 MiB` heap; 50-page PDF open `322.67 ms` (earlier run `111.27 ms`), DOCX→PDF `168.45 ms`, XLSX→PDF `102.18 ms`, PPTX→PDF `20.66 ms`, local RAG+guard `7.99 ms`. |
| Live Accessibility & Responsive UI | **PASS (Web)** | `lang="en"`, `h1=1`, landmarks present, `32/32` buttons labeled, `2/2` inputs labeled, `2/2` images with `alt`, `0` console errors/warnings, `0` horizontal overflow at `1440×900`, `1024×768`, `768×1024`, `390×844`. |
| Confirmed regression fixed | **FIXED** | Added `obj.name \|\| 'Picture'` fallback in `src/pptx/pptxCodec.ts:985` to prevent `escapeXml(undefined)` crash. |
| Kotlin, Compose UI, Rust, FFI, Instrumentation, Device Matrix, native tok/s & battery | **`NOT RUNNABLE`** | `cargo`/`rustc`/`java`/`gradle`/`adb`/`kotlinc` absent in container; never marked as passed. |

---

## 29. Production Distribution Preparation (PC-029)

**Location:** `docs/release/PC-029_PRODUCTION_DISTRIBUTION.md`, `docs/release/PLAY_STORE_AND_PRIVACY.md`, `docs/release/FDROID_RECIPE.yml`, `docs/release/RELEASE_CHECKLIST.md`, hardened `.gitignore`  
**Status:** **Release Package Ready (Web Companion verified & checksummed; zero secrets committed; nothing published or uploaded). Native Android/Rust binaries remain `NOT RUNNABLE` here.**

| Distribution Area | Status | Details |
| :--- | :--- | :--- |
| Distribution tracks | **Documented (3 tracks)** | Separate compliant processes for **Google Play Store** (`play`/`full`), **F-Droid** (`foss` — zero `INTERNET` permission, reproducible build recipe), and **GitHub Releases** (`github`/`foss` — signed artifacts + `SHA256SUMS.txt`). |
| Web production artifact (`dist/`) | **Verified & Checksummed** | `npm run build` (`tsc --noEmit && vite build`) succeeded in `6.96s` with **0 errors**. Exact SHA-256 hashes recorded for all 12 output files in `PC-029_PRODUCTION_DISTRIBUTION.md`. |
| Secret hygiene & publishing guard | **Verified Clean** | Repository scan found zero signing credentials (`*.jks`, `*.keystore`, `*.p12`, `*.pfx`, `*.pem`, `*.key`, `keystore.properties`, `local.properties`). `.gitignore` hardened to block keystores and binaries (`*.apk`, `*.aab`). No release was published or uploaded. |
| Play Store privacy, Data Safety & permissions | **Drafted** | Listing copy, permissions justification matrix (zero broad storage permissions, `INTERNET` omitted in `foss`, pending `POST_NOTIFICATIONS` `SEC-03`), Data Safety declaration draft, and icon/screenshot checklist in `PLAY_STORE_AND_PRIVACY.md`. |
| F-Droid reproducibility | **Drafted (CI-pending)** | `FDROID_RECIPE.yml` targets `io.github.dikshant363.pdfcraft` `0.18.0` (`versionCode: 1800`) with pinned Rust `1.95`, `SOURCE_DATE_EPOCH`, `--remap-path-prefix`, and `cargo ndk --release --locked` (placeholder commit SHA to pin on tag). |
| Native Android `.aab`/`.apk`, Rust `.so`, signing & CI checks | **`NOT RUNNABLE`** | `app/build.gradle.kts` & `AndroidManifest.xml` live outside this companion repo; `cargo`/`rustc`/`java`/`gradle`/`adb` absent here. `uniffi` `MPL-2.0` `deny.toml` exception, `rsa` pre-release review, `SEC-03` manifest check, and 16 KB ELF alignment remain release-CI blockers. |

---

## 30. Complete Workstation Integration (PC-030)

**Location:** `docs/release/PC-030_WORKSTATION_INTEGRATION_REPORT.md`, `src/components/AppErrorBoundary.tsx`, `tests/workstationIntegration.test.ts`, unified routing/saving/Escape/AI-panel wiring across `src/App.tsx`, `src/document/workspaceRouter.ts`, `src/library/localLibrary.ts`, `src/components/ExtendedDocumentWorkspace.tsx`, `src/components/SharedWorkspaceBar.tsx`, `src/components/AiModelHubModal.tsx`, `src/components/SettingsView.tsx`, and `src/components/HomeView.tsx`  
**Status:** **Connected (Web Companion — all 19 areas unified, `218/218` tests & `1,066` assertions pass, `compile_applet` & `lint_applet` pass, live Chromium checks pass). Android/Rust modules remain honestly classified as Partially Connected (Staged) or Disconnected (External Repo).**

| Integration Check | Result | Notes |
| :--- | :--- | :--- |
| Duplicate & dead code cleanup | **Connected & Cleaned** | Deleted unused `BottomNav.tsx`, `FilesView.tsx`, `SearchView.tsx`; removed unreachable `SettingsModal` mount in `App.tsx`; unified `inferFormatFromName` aliases, `extractSearchableText`, `storeDocumentByRoute`, and `getMimeTypeForFormat`. |
| 19-format routing & picker `accept` | **Connected** | `App.tsx` uses `SUPPORTED_OPEN_ACCEPT`; `txt`, `csv`, `markdown`, and `html` route to safe inert `ExtendedDocumentWorkspace` preview instead of falling through to `<PdfViewer>`. |
| Shared error handling & `Escape` lifecycle | **Connected** | Added local-only `AppErrorBoundary` in `main.tsx`; fixed `App.tsx` `Escape` ordering across all modals + `OfflineAiPanel`; added capture-phase `Escape` to `AiModelHubModal`. |
| Cross-workspace AI, Settings & Tablet/Phone nav | **Connected** | Added `Assistant` toggle in `SharedWorkspaceBar` across all document types; linked AI Model Hub from `SettingsView` alongside Sync & Backup; fixed `HomeView` Quick tools wrapping at `768×1024`; accurate soft-delete copy. |
| Local-only & zero accidental cloud | **Verified Clean** | Default-off AI discovery (`false`), default-off Sync (`enabled: false`, `uploadAuthorized: false`, `local-folder`), default-off content index (`false`), zero external runtime requests. |
| Android Gradle app shell & native Rust `.so` | **Partially Connected / Disconnected** | Kotlin policies staged under `apps/pdfcraft-android/android/`; `app/build.gradle.kts`, `AndroidManifest.xml`, `MainActivity.kt`, and native toolchains live in the external release host (`NOT RUNNABLE` here). |

---

## 31. Final Product & Engineering Audit (PC-031)

**Reports Created (`docs/audit/`):** `FINAL_PRODUCT_AUDIT.md`, `FINAL_TEST_REPORT.md`, `SECURITY_AND_PRIVACY_REPORT.md`, `RELEASE_READINESS.md`, `KNOWN_LIMITATIONS.md`, `NEXT_VERSION_ROADMAP.md`  
**Verdict:** **Web Companion verified as a strong beta baseline (`218/218` tests, `1,066` assertions, `0` CVEs, `0` TS errors, `0` console errors, `0` outbound requests on load). Native Android / Play Store / F-Droid / GitHub Releases remain NOT PRODUCTION-READY (BLOCKED pending external Rust/Android repository, CI builds, compliance sign-offs, and device evidence). Nothing published or pushed.**

| Audit Finding | Status | Details |
| :--- | :--- | :--- |
| Independent build, test & dependency rerun | **PASS (Web)** | `bun test` (`218/218`, `3.75s`), `bun run build` (`0` errors, `6.6M` `dist/` checksummed), `bun audit` (`0` vulns / `179` pkgs), live Chromium (`599 ms` DCL / `605 ms` load, `29.75 MiB` heap, `externalHosts: []`, `h1=1`, `0` unlabeled buttons). |
| Security & privacy check | **0 Critical/High** | `0` DOM/eval sinks, `0` hardcoded secrets, `0` `console.*` calls, strict sandbox/ZIP/SSRF/prompt-guard controls. **Open hardening:** `0/11` curated AI model entries carry pinned `expectedSha256`; `modelPipeline.ts` lacks `redirect: 'manual'`; `syncSecurity.ts` has `noncrypto-*` fallback when `crypto.subtle` is absent. |
| Capability, performance & governance gaps | **Documented** | `capabilities.ts` lists `nativeEditing: 'full'` on text formats while `ExtendedDocumentWorkspace.tsx` is read-only preview/export; single JS chunk `3,021.64 kB` (`800.37 kB` gzip) with zero `React.lazy`; 5 UI files >1,750 lines (`App.tsx` `2,341`); `ATTRIBUTION.toml` & `ATTRIBUTION.md` absent from this companion repo root. |
| Native Android / Rust / Hardware / Interop gates | **BLOCKED (`NOT RUNNABLE`)** | `crates/`, `app/build.gradle.kts`, `AndroidManifest.xml`, `cargo`, `rustc`, `java`, `gradle`, `adb`, `kotlinc` absent here; cross-vendor Office/PDF-A/PAdES interop and real Indic OCR remain unexecuted. |


