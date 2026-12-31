# PdfCraft Android — Production Target Architecture (PC-002)

**Baseline Source of Truth:** `dikshant363/pdfcraft-android` (`android-port` @ `8cd630a77f63afe150b1f53cf07d1d942758f4c6`) and PC-001 Audit (`docs/audit/*`).  
**Status:** Production Target Design (Design-Only — No Product Features Implemented).  
**Companion Documents:**
- `docs/architecture/MODULE_DEPENDENCY_GRAPH.md` (adapted repo layout & dependency rules)
- `docs/architecture/COMPONENT_AND_DATAFLOW_DIAGRAMS.md` (component, data-flow & trust-boundary diagrams)
- `docs/architecture/API_INTERFACES.md` (Kotlin & Rust/UniFFI contracts, errors, lifecycle)
- `docs/architecture/ARCHITECTURE_DECISIONS.md` (ADR-001 through ADR-016)
- `docs/architecture/IMPLEMENTATION_SEQUENCE.md` (incremental migration & rollout plan)

---

## 1. Android Application Architecture

PdfCraft Android adopts a **single-activity, offline-first, unidirectional data-flow (UDF)** architecture built on Jetpack Compose + Material 3 Expressive (`minSdk = 31`, `targetSdk = 36+`, `compileSdk = 37`).

- **Presentation layer:** Stateless Compose screens receive immutable `UiState` via `StateFlow` and emit sealed `UiIntent`/`UiAction` events. Transient one-shot effects (share sheet, SAF picker, print framework, snackbar, link confirmation) travel through buffered `Channel` / `SharedFlow` streams collected with `repeatOnLifecycle(Lifecycle.State.STARTED)`.
- **Adaptive window shell:** `WindowSizeClass` drives layout adaptation without duplicating business logic:
  - **Compact (phones):** bottom bar, single-pane viewer, modal bottom sheets.
  - **Medium (foldables / portrait tablets):** navigation rail, collapsible inspector sheet, optional single/two-page spread.
  - **Expanded (landscape tablets / desktop windowing):** persistent navigation rail, docked side-by-side outline/comments/AI/properties pane, keyboard shortcuts, drag-and-drop import.
- **State management:** The current monolithic `AppViewModel.kt` (2,834 LOC) is incrementally decomposed into a thin root orchestrator (`AppShellViewModel`) plus scoped feature controllers/repositories (`ViewerController`, `AnnotationController`, `PrintShareController`, `OcrController`, `OfficeController`, `AiController`, `SyncController`).
- **Design system:** Migrate from static `Theme.kt` palettes to Material 3 Expressive tokens preserving PdfCraft brand identity (`Inter` OFL typography, generated `LucideIcons`), with **opt-in** Android 12+ dynamic color.
- **Process model:**
  - **Main process (`io.github.dikshant363.pdfcraft`):** UI, document session, Rust PDF engine (`libpdfcraft_android.so`), SAF/Storage, lightweight OCR (`rten`/`ocrs` bounded worker).
  - **Isolated AI process (`:ai`):** Runs heavy local inference (`llama.cpp`, optional `whisper.cpp`, large embedding batches) so an OOM kill, native crash, or thermal abort **never** drops an open document or loses unsaved annotations.

---

## 2. Kotlin Module Boundaries (Adapted to the Audited Repo)

Rather than forcing a disruptive top-level rewrite that breaks upstream `storytold/pdfcraft` sync, PdfCraft **keeps the Rust workspace at repo root (`crates/`, `apps/pdfcraft-android/`)** and introduces cohesive Gradle modules **inside `apps/pdfcraft-android/android/`**.

| Proposed Group | Adapted Location in Repository | Role |
| :--- | :--- | :--- |
| `app/` | `apps/pdfcraft-android/android/app/` | Thin wiring shell: `PdfcraftApplication`, `MainActivity`, DI/service locator, navigation graph, manifests, `FileProvider`, flavors (`foss` / `play`). |
| `core/` | `apps/pdfcraft-android/android/core/{model,common,designsystem,security,storage,database,bridge}/` | Shared value types, error model, coroutine dispatchers, M3 Expressive theme & icons, Keystore/URI/temp-file vault, SAF/MediaStore, Room/SQLite metadata store, UniFFI wrapper. |
| `document/` | `apps/pdfcraft-android/android/document/{api,pdf,office,convert}/` | Format-agnostic `DocumentAdapter` contracts, PDF adapter (Rust bridge), pure-Rust OOXML Office adapter, optional plugin adapter, unified conversion pipeline. |
| `feature/` | `apps/pdfcraft-android/android/feature/{home,viewer,pages,annotate,forms,signing,scanner,export,settings}/` | Focused Compose UI + ViewModels owning one user workflow each (no direct cross-feature dependencies). |
| `rust/` | **Retained at repo root:** `crates/*` + `apps/pdfcraft-android/{src,bindgen}/` | **Zero file moves.** Preserves desktop/Android parity and upstream mergeability. New `crates/office` + `crates/export/src/as_xlsx.rs` live alongside the 33 existing crates. |
| `ai/` | `apps/pdfcraft-android/android/ai/{api,models,ocr,runtime,rag}/` (+ optional `native/llama/`) | Model catalog, manual SAF import & SHA-256 registry, OCR controller, `:ai` process service hosting `llama.cpp` (and optional `whisper.cpp`), local vector retrieval index. |
| `sync/` | `apps/pdfcraft-android/android/sync/{api,saf,webdav,engine}/` | `SyncProvider` abstraction, zero-permission SAF external-folder sync (`sync:saf`), optional opt-in WebDAV client (`sync:webdav`), conflict-preserving state machine (`sync:engine`). |
| `distribution/` | `apps/pdfcraft-android/android/distribution/` + `.github/workflows/` + `metadata/fdroid/` | Flavor convention plugins, reproducible F-Droid build metadata, Play AAB config, signing guard, SBOM/license verification, 16 KB ELF page-size checks. |
| `docs/` | `docs/{audit,architecture,roadmap}/` | Single source of truth for audits, ADRs, interfaces, and release gates. |

*Full DAG and prohibited dependency rules: `docs/architecture/MODULE_DEPENDENCY_GRAPH.md`.*

---

## 3. Rust Engine & FFI Boundaries

- **Engine retention:** Preserve all 33 existing Rust crates (`crates/*`) and `#![forbid(unsafe_code)]`.
- **Single bridge crate:** `apps/pdfcraft-android/src/` remains the sole UniFFI `0.32.2` export surface (`io.github.dikshant363.pdfcraft.core`, `libpdfcraft_android.so`).
- **Two-tier FFI API:**
  - **Typed hot paths (UniFFI records/enums):** `open`, `close`, `render_page`, `word_at`, `find_in_page`, `save`, `convert`, `office_summary`, `ocr_recognize`, `cancel(op_id)`, `digital_id_info`, `signer_certificate`.
  - **Generic command dispatch (`execute`):** Retained for backward compatibility and long-tail automation tools (`71` tools in `crates/automation/src/tools.rs`), wrapped in strict JSON validation.
- **Panic isolation:** Wrap **every** exported entry point (`MobileSession::execute`, `file_thumbnail`, `digital_id_info`, future `office_*` / `convert_*` / `embed_*`) in `std::panic::catch_unwind(AssertUnwindSafe(...))`, converting panics into `MobileError::InternalPanic` without aborting the JVM process.
- **Cooperative cancellation:** Every long-running native operation accepts a `JobToken` (`u64` ID registered in an `AtomicBool` map inside `MobileSession`) so UI cancellation/navigation halts Rust work cleanly without leaking locks.
- **Thread/dispatcher ownership (`core:bridge`):**
  - `commandDispatcher` (`IO.limitedParallelism(1)`): mutations, open/close/save, signing.
  - `renderDispatcher` (`Default.limitedParallelism(2)`): tile/page rasterization (`RENDERERS_PER_DOC = 3`).
  - `thumbnailDispatcher` (`Default.limitedParallelism(1)`): background library previews.
  - `heavyWorkDispatcher` (`IO.limitedParallelism(1)`): OCR, conversion, export, compression (cancellable via `JobToken`).
- **Memory discipline:** `onTrimMemory(TRIM_MEMORY_UI_HIDDEN)` calls `MobileSession::release_memory()` and drops inactive renderer caches (`>1` background doc) and unpinned AI tensors.
- **MPL-2.0 governance:** Keep UniFFI `0.32.2` with an explicit scoped exception in `deny.toml` and bundle MPL-2.0 license text in the in-app Licences screen (see ADR-003).

---

## 4. Document Adapter Architecture

All formats flow through a unified `DocumentAdapter` / `DocumentSession` abstraction in `document:api` using **capability flags** instead of format-specific `if/else` chains scattered through Compose screens.

- **Document identity:** Every opened document gets a canonical `DocumentKey(contentSha256: String)` (for persistent bookmarks, reading position, AI index, and sync state) plus an ephemeral `SessionHandle(id: Long)` and `SourceRef` (SAF `Uri`, app-owned `File`, or sync item ID).
- **Capability set (`Set<DocumentCapability>`):** `VIEW_PAGINATED`, `VIEW_REFLOW`, `SEARCH_TEXT`, `EDIT_CONTENT`, `ANNOTATE`, `FORMS`, `SIGN_DIGITAL`, `ORGANIZE_PAGES`, `EXPORT_OFFICE`, `EXPORT_PDF`, `EXPORT_IMAGES`, `OCR`, `READ_ALOUD`, `COMPARE`, `REDACT`.
- **Adapters:**
  - `PdfDocumentAdapter` (`document:pdf`): Full capability set backed by Rust `MobileSession`.
  - `OfficeDocumentAdapter` (`document:office`): Backed by new pure-Rust `crates/office` (DOCX/XLSX/PPTX/RTF/CSV/MD). Exposes structured view, basic edit, metadata/text extraction, and conversion to PDF.
  - `ImageTextDocumentAdapter` (`document:convert`): Transient adapter for opening standalone images/TXT/RTF via conversion to PDF.
  - `ExternalPluginDocumentAdapter` (future slot): Optional IPC/SAF bridge to a companion MPL-2.0 LibreOfficeKit APK when installed.
- **Single-source truthfulness:** UI toolbars, export sheets, and system pickers dynamically query `DocumentCapabilities` and `ConversionRegistry` — eliminating broken UI promises like the audited `PDF → XLSX` and `Office → PDF` defects.

---

## 5. DOCX / XLSX / PPTX Editing Engine Integration

Three-tier pragmatic integration (from PC-001 `OFFICE_ENGINE_EVALUATION.md`):

1. **Tier 0 — Immediate truth fix (Sprint 1):** Remove or disable unimplemented `PDF → XLSX` and `Office → PDF` actions in UI pickers until backed by registered `ConversionRegistry` entries.
2. **Tier 1 — Pure-Rust `crates/office` + `crates/export/src/as_xlsx.rs` (Core APK, MIT/Apache-2.0):**
   - `as_xlsx.rs`: Zero new deps (reuses `pdfcraft_export::layout::tables()` + `zip.rs`) to complete **PDF → XLSX**.
   - `crates/office`: Pure-Rust OOXML engine (`calamine` MIT for `.xlsx/.xls/.ods` read, `rust_xlsxwriter` MIT/Apache-2.0 for `.xlsx` write, `docx-rs` MIT for `.docx` read/write, `quick-xml` + `zip` with strict decompression/entity caps for `.pptx` read/write).
   - **Editing scope in Tier 1:**
     - **DOCX:** Structured block editor (headings, paragraphs, bold/italic/underline, lists, simple tables, images, comments, find/replace, save back to `.docx` or export PDF).
     - **XLSX:** Sheet tabs, cell grid editing, formatting, sorting/filtering, basic formula evaluation subset, add/remove rows/columns, CSV/PDF export.
     - **PPTX:** Slide list, text box editing, speaker notes, reorder/add/delete slides, export PDF.
   - **Native safety limits:** Bounded ZIP entry count, max uncompressed ratio (`100:1`), max XML nesting depth (`128`), XXE disabled, **zero macro (VBA) execution**.
   - **APK overhead:** ~1–4 MB total; 100% F-Droid source-build compliant.
3. **Tier 2 — Optional Companion Plugin APK (High-Fidelity Fallback):**
   - Keep **LibreOfficeKit** (`+200–250 MB`, MPL-2.0) **out** of the core APK.
   - Define an optional `ExternalOfficeEngine` Intent/AIDL/SAF contract so a separate F-Droid-compatible companion plugin APK can supply desktop-grade layout fidelity and complex Office → PDF conversion if installed.
   - **ONLYOFFICE (AGPLv3)** and **Apache POI (no renderer, OOM risk)** remain disqualified.

---

## 6. Conversion Pipeline

A single, typed, stage-based `ConversionPipeline` (`document:convert`) backed by Rust `pdfcraft-create`, `pdfcraft-export`, `pdfcraft-office`, and `pdfcraft-ocr`:

- **Registry:** `ConversionRegistry.supports(sourceMime, targetMime)` drives both Android pickers and the Export/Create UI dynamically.
- **Pipeline stages:** `ValidateSource` → `IngestToWorkspace` (atomic `.part`, size & magic-byte check) → `Plan` (page count, memory budget, estimated output) → `Execute` (cancellable `JobToken`, progress callbacks `0..100%`) → `ValidateOutput` (non-empty, magic bytes, truncation report) → `Deliver` (SAF/MediaStore/Share/Open) → `CleanupTemp`.
- **Resource & truncation budgets:** Preserve existing PDF export caps (`MAX_FORM_DEPTH`, `MAX_FORM_VISITS`, `MAX_EXPORT_IMAGE_BYTES`) and always surface structured `ConversionWarning` banners to the user when content is omitted or approximated (e.g., complex Office charts rasterized or flattened).
- **Supported matrix (post-Phase 3):**
  - Images (`PNG/JPEG/TIFF/BMP/GIF`), Plain Text, Markdown, HTML → PDF
  - PDF → `DOCX`, `XLSX`, `PPTX`, `RTF`, `HTML`, `Markdown`, `PNG/JPEG/TIFF`
  - `DOCX`, `XLSX`, `PPTX`, `CSV` → PDF (Tier 1 pure-Rust; optional Tier 2 plugin for high-fidelity layout)

---

## 7. OCR & Scanner Architecture

- **Scanner (`feature:scanner`):**
  - Keep **zero `CAMERA` permission** by delegating capture to system `IMAGE_CAPTURE` (`FileProvider` `cache/camera/`) plus multi-page gallery picker (`PickVisualMedia`).
  - Pure Kotlin/Rust post-processing pipeline: EXIF orientation normalization (`androidx.exifinterface`), perspective/deskew & contrast enhancement, grayscale/B&W binarization presets, reorder/retake session persisted safely against process death (`ScanSession`).
- **OCR (`ai:ocr` + `crates/ocr`):**
  - Retain `ocrs 0.13.1` + `rten 0.26.0` (MIT/Apache-2.0).
  - Resolve PC-001 missing model defect: commit SHA-256-verified `text-detection.rten` and `text-recognition.rten` (~12 MB, CC-BY-SA-4.0) with `ATTRIBUTION.toml` entries and license text (or allow manual import into `filesDir/models/ocr/`).
  - Expose `ocr_status` → `Ready | MissingModels | Unsupported`. When models are missing, offer a clear **Import OCR Models** action rather than silently failing.
  - Run page-by-page inside `heavyWorkDispatcher` with `JobToken` cancellation and incremental progress ("Page 3 of 12"), writing an **invisible searchable text layer** with full undo support.
  - Auto-prompt OCR when `find_in_page` finds 0 glyphs across initial pages (preserving existing `AppViewModel.kt:497-501` UX).

---

## 8. Offline AI Architecture

**Strict rule:** 100% on-device local execution; zero cloud APIs, zero remote prompts, zero telemetry.

- **Process isolation:** Heavy inference runs inside `AiInferenceService` bound in `android:process=":ai"` via AIDL/Messenger IPC using streaming token callbacks and parcel/fd shared input (avoiding Android Binder's 1 MB transaction limit!).
- **Runtime engines:**
  - `rten` (in core process or `:ai`): OCR (`ocrs`), compact embedding model (e.g., MiniLM/BGE-small Q8, ~25–45 MB) for semantic search & RAG retrieval.
  - `llama.cpp` (`ggml`, MIT, `arm64-v8a` only, NDK compiled with NEON/dotprod): Quantized **GGUF** SLMs (0.5B–3B `Q4_K_M`) for summarize, explain, key-point extraction, citation-grounded Q&A, rewrite, and translate.
  - `whisper.cpp` (MIT, optional phase): Offline transcription of `VoiceRecorder` WAV comments.
- **Hardware gating (`DeviceCapabilityProbe`):**
  - Checks `arm64-v8a` ABI (`armeabi-v7a` disables LLM), total/available RAM (`< 6 GB`: OCR + small embeddings only; `6–8 GB`: up to 1.5B Q4; `8+ GB`: up to 3B–4B Q4), free storage, and `PowerManager` thermal status.
- **Prompt-injection & safety boundary:** Extracted document text is delimited as untrusted data. The local LLM **has zero tool-execution authority** — it cannot open URLs, save/delete files, send intents, or sign documents. Answers include **page/paragraph citations** pointing back to the PDF/Office viewer.
- **RAG pipeline (`ai:rag`):** Chunk extracted text (256–512 tokens with overlap, tagged with `DocumentKey` + page number + bounding rect) → embed locally via `rten` → store vectors in local SQLite/binary index → cosine top-K retrieval → inject citations into prompt.

---

## 9. Manual Model Import & Lifecycle

No model weights (except optional ~12 MB CC-BY-SA-4.0 OCR pair) are bundled in the APK, and the base build requires **zero `INTERNET` permission**.

- **Import flow (`ai:models`):**
  1. User picks a local `.gguf`, `.rten`, or `.bin` file via SAF `ACTION_OPEN_DOCUMENT`.
  2. Pre-flight check: verify free internal storage `>= 2× file size + 256 MB` safety margin.
  3. Streaming copy to `filesDir/models/<category>/.<id>.part` while computing **SHA-256** and validating magic header (`GGUF`, `RTEN`, Whisper magic), max metadata header size, and tensor-count bounds (rejects `pickle` / arbitrary code formats).
  4. Atomic rename into `filesDir/models/<category>/<sha256_16>.<ext>` and persist `ModelRecord` in local database (ID, display name, category, SHA-256, size, license note, RAM estimate, verified flag, import date).
- **Lifecycle states:** `Imported` → `Verified` → `Loading` → `Warm` (loaded in `:ai` process) → `IdleTimeout` (unloaded after configurable 5 min inactivity or `onTrimMemory`) → `Deleted`.
- **Corruption handling:** Optional on-demand SHA-256 re-verification; corrupted models are quarantined and never mapped into memory.
- **Offline compatibility guide:** Bundled static JSON/UI guide listing recommended open-license models, SHA-256 checksums, licenses, and RAM requirements — with zero automatic network fetching.

---

## 10. User-Managed Synchronization

Preserve PdfCraft's privacy-first, zero-vendor-lock-in stance: **no central PdfCraft cloud server**.

- **Default zero-permission tier (`sync:saf`):** Works with **no `INTERNET` permission** over any user-selected SAF tree (`OPEN_DOCUMENT_TREE`) managed by Syncthing, Nextcloud Android, FolderSync, or Cryptomator. Uses direct `ContentResolver` child queries (avoiding slow linear `DocumentFile` scans) and `takePersistableUriPermission`.
- **Optional native tier (`sync:webdav`):** Built in an opt-in flavor (`full` / `webdav`) or user-enabled module speaking RFC 4918 WebDAV (`PROPFIND`, `GET`, `PUT`, `DELETE`, `MKCOL`, `If-Match` ETag concurrency control) over HTTPS-only by default (explicit warning for LAN HTTP).
- **Content-addressed identity:** Sync metadata tracks `(documentSha256, relativePath, remoteEtag, remoteMtime, localMtime, lastSyncedSha256)`.
- **Conflict resolution:** Never silently overwrite divergent edits. Write conflict copies (`<name> (conflict <YYYY-MM-DD_HHmm> <device>).pdf`) and enqueue a user-facing resolution badge.
- **Sync exclusion allowlist (hard-coded):** Digital IDs (`.p12`/`.pfx`), credentials/passwords, `cacheDir/*`, decrypted temp files (`out-*`), AI model weights, and thumbnails are **never** synced.
- **Metadata sync:** Bookmarks and reading positions sync via compact JSON sidecars keyed by `documentSha256` with per-entry timestamps (last-write-wins merge).

---

## 11. Local Storage & Database

Transition structured metadata off fragmented ad-hoc JSON files while keeping atomic safety for simple configs:

| Storage Layer | Technology | Owns | Rationale |
| :--- | :--- | :--- | :--- |
| **Structured Metadata DB** | **AndroidX Room / SQLite** (Apache-2.0, schema migrations, WAL mode) in `core:database` | `documents` (keyed by `sha256` + last-known URI), `recent_entries`, `user_bookmarks`, `reading_positions`, `annotations_meta` (if cached), `sync_state`, `conflict_records`, `ai_models`, `ai_chunks_meta` | Atomic transactions, indexed queries across thousands of docs, clean migrations, testable in-memory. |
| **Vector Index** | Compact binary flat/IVF file per `DocumentKey` (inside `filesDir/ai-index/`) | `float16`/`int8` normalized chunk embeddings | Fast mmap/sequential SIMD cosine scan in Rust without pulling heavy native vector DB deps. |
| **Small UI Preferences** | **DataStore (Preferences)** (Apache-2.0) | Theme, dynamic color toggle, toolbar layout, reading mode prefs, TTS speed/lang, thermal/unload timeouts | Async, typed, corruption-safe replacement for `SharedPreferences`. |
| **Working Copies & Created Files** | App-private `filesDir/{Documents,Created,models}/` | Active document working files, imported models | Atomic `.part` → rename; canonical path confinement checks (`+ File.separator`). |
| **Secrets & Credentials** | **Android Keystore** (`AES/GCM/NoPadding`, hardware-backed where available) | Encrypted WebDAV app passwords; optional wrapped `.p12`/`.pfx` signing passwords/keys | Zero plaintext secrets on disk; `allowBackup="false"`. |
| **Ephemeral Cache** | `cacheDir/{thumbs,share,camera,attachments,temp}/` | `SHA-256`-keyed thumbnails, `FileProvider` share/camera files, short-lived print/export staging | Swept by `CacheCleaner` on startup + `onFinish()`/`onClose()` deterministic deletion. |

*Backward migration:* One-shot idempotent importer migrates existing `RecentFiles` and `UserBookmarks` JSON files into Room on first launch without losing user data, archiving old JSON after verified commit.

---

## 12. Security Boundaries

1. **Zero-permission baseline (`foss` flavor):** No `INTERNET`, no `READ/WRITE_EXTERNAL_STORAGE`, no `CAMERA`, no `ACCESS_NETWORK_STATE` (only needed in WebDAV-enabled build). `android:allowBackup="false"`.
2. **Untrusted input boundary:** PDF streams, OOXML archives, image decoders, WAV recordings, embedded Acrobat JS (`boa_engine` sandbox), and imported AI models are all treated as hostile:
   - Rust `#![forbid(unsafe_code)]`, panic-catching `catch_unwind` at every FFI entry, bounded recursion/memory/decompression ratios, zero macro execution.
   - `FileProvider` restricted strictly to `cache/share/` and `cache/camera/` (`exported="false"`).
3. **Ephemeral secret handling (`TempFileVault`):** Decrypted copies for printing (`unlockedCopy`) are tagged `isSensitiveTemp = true`, deleted inside `PrintDocumentAdapter.onFinish()` and failure paths, and purged unconditionally on `Application.onCreate()`.
4. **Intent & URL boundary (`LinkRouter`):** Enforce strict `ACTION_VIEW` scheme allowlist (`http`, `https`, `mailto`, `tel`); verify non-null host for web URLs; display all other schemes as inert text.
5. **Path confinement:** Every `File` reconstructed from persisted metadata (`DigitalIds.kt:60`, `DocumentFiles.kt:37`, `ModelRepository`, `SyncEngine`) must pass `canonicalPath.startsWith(root.canonicalPath + File.separator)`.
6. **Permission lifecycle:** Declare and request `POST_NOTIFICATIONS` on API 33+ for `ReadAloudService`; handle `ForegroundServiceStartNotAllowedException` gracefully without swallowing.
7. **Crypto & signing:** Verify `rsa` remains strictly verification-only (`aws-lc-rs` for signing); add optional `BiometricPrompt` gate before unlocking stored Digital IDs; validate `aws-lc-rs` builds cleanly from source without prebuilt binaries on F-Droid.
8. **AI isolation:** `:ai` process has no write access to `digital-ids/`, cannot invoke `LinkRouter` or `DocumentMutator`, and enforces prompt-injection framing.
9. **Supply chain:** Pin Rust `1.95`, GitHub Action commit SHAs, `validateDistributionUrl=true`, `cargo xtask deny` including `pdfcraft-android`, and release signing guard.

---

## 13. Background Processing

| Task Type | Mechanism | Constraints / Lifecycle |
| :--- | :--- | :--- |
| **Page / tile rendering & text hit-testing** | `core:bridge` coroutine dispatchers (`renders: 2`, `thumbnails: 1`) | Cancelled immediately when page scrolls off-screen or doc closes. |
| **Interactive mutations (annotate, form edit, sign)** | `commandDispatcher` (`IO.limitedParallelism(1)`) | Non-interruptible atomic commit + undo snapshot; flushed on `onStop()` / `ProcessLifecycleOwner`. |
| **Long document jobs (OCR, Office convert, combine, export, compress)** | `heavyWorkDispatcher` + `JobToken` (+ optional `dataSync` foreground notification for multi-minute jobs exceeding ~10s) | Progress `Flow<JobProgress>`, cancellable button, temp files cleaned on cancellation. |
| **Read Aloud (TTS)** | `ReadAloudService` (`foregroundServiceType="mediaPlayback"`) | Requires `POST_NOTIFICATIONS` on API 33+; clean stop on audio focus loss / notification stop action. |
| **Offline AI Inference (`:ai`)** | Bound `AiInferenceService` (auto-unbinds & unloads after idle timeout) | Respects `onTrimMemory` and `PowerManager` thermal status; streams cancellation back to `llama.cpp`. |
| **User-managed sync (`sync:engine`)** | **AndroidX `WorkManager`** (`CoroutineWorker`, exponential backoff, unique work per sync root) | Respects user constraints (`UNMETERED`, battery-not-low), flushes dirty doc copies first, survives process death. |
| **Startup cache hygiene** | `CacheCleaner` on `Dispatchers.IO` during `Application.onCreate()` | Deletes orphaned `out-*`, `dup-*`, `sign-*`, `new-id-*`, `voice-*`, and stale `.part` files older than threshold. |

---

## 14. Testing & Release Architecture

### Testing Pyramid
1. **Rust unit & property tests:** `cargo test --locked` across `pdfcraft-android`, `pdfcraft-automation`, `pdfcraft-annot`, `pdfcraft-engine`, `pdfcraft-export`, `pdfcraft-office`, `pdfcraft-ocr`, `pdfcraft-js`, `pdfcraft-sign` (including fuzz/regression tests for malformed PDFs, OOXML ZIP bombs, FFI panic guards, and cancellation).
2. **Kotlin JVM unit tests (`testDebugUnitTest`):** Extracted controllers, `LinkRouter` scheme tests, `DocumentCapabilities`, `TempFileVault`, `ConversionRegistry`, `ModelManager` header/SHA validation, `SyncEngine` conflict state machine, Room migration tests, Compose layout/snapshot helpers.
3. **Android instrumentation tests (`androidTest`):**
   - Core smoke: `NativeEngineLoadingTest`, `DocumentLifecycleTest`, `ViewerOperationsTest`, `AnnotationsAndMediaTest`.
   - New suites: `OfficeRoundTripTest`, `OcrOfflineTest`, `PrintTempCleanupTest`, `ReadAloudNotificationTest`, `SyncConflictTest`, `AiIsolationOomTest`, `TabletAdaptiveLayoutTest`.
4. **CI Matrix (`.github/workflows/android.yml`):**
   - Pinned Rust `1.95` + SHA-pinned GitHub Actions + `cargo xtask assets` + `cargo xtask deny` (covering `pdfcraft-android`) + full linked-crate `clippy -D warnings`.
   - Emulator matrix: **API 31** (`minSdk`, phone), **API 33** (phone), **API 36** (`targetSdk`, phone + **tablet `sw600dp`/`sw840dp`**).
   - Native binary gate: verify **16 KB ELF page-size alignment** (`readelf -l`) on `libpdfcraft_android.so` (and future `libpdfcraft_llm.so`) for Android 15+ Play requirement.

### Dual-Store Release Architecture
- **Product flavors:**
  - `foss` (**F-Droid target**): Zero `INTERNET` permission (unless WebDAV build variant explicitly chosen), zero proprietary SDKs, `vcsInfo.include = false`, `dependenciesInfo` stripped, `ArtProfile` disabled for byte-for-byte reproducibility, `--remap-path-prefix`, unsigned APK build (`-Ppdfcraft.unsigned=true`), per-ABI version codes (`base * 10 + abi`).
  - `play` (**Google Play target**): Same FOSS source code; AAB delivery, Play signing key via CI secrets, optional `ArtProfile` baseline profile for faster cold start.
- **Automated release evidence:** Generate fresh `SBOM.md`, `LICENCE_REPORT.md` (with verified `boa_engine` `Unlicense OR MIT`, `uniffi` `MPL-2.0`, `ATTRIBUTION.toml` asset count, OCR `CC-BY-SA-4.0`), `CHECKSUMS.txt`, and `apksigner verify` report on every tagged release.
