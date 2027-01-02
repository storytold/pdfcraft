# PdfCraft Android — Implementation Backlog

**Task:** PC-001  
**Baseline:** `android-port` @ `8cd630a77f63afe150b1f53cf07d1d942758f4c6`  
**Note:** Sequencing prioritizes security, truthfulness, license compliance, and CI verification before new feature expansion.

---

## Top 5 Highest-Priority Implementation Tasks

1. **PC-002 — Security & Lifecycle P0 Fixes (Print Leak, URI Allowlist, `POST_NOTIFICATIONS`)**
   - Delete `unlockedCopy` temp PDF in `PrintDocumentAdapter.onFinish()` (`MainActivity.kt:172-193`, `AppViewModel.kt:587-600`) and add startup `cacheDir` sweep.
   - Enforce explicit `ACTION_VIEW` scheme allowlist (`http`, `https`, `mailto`, `tel`) in `AppViewModel.kt:470-489`.
   - Declare/request `POST_NOTIFICATIONS` and report `ReadAloudService` start failures instead of swallowing (`ReadAloudService.kt:142`).
   - Fix `DocumentFiles.kt:37` prefix check (`+ File.separator`) and `DigitalIds.kt:60` canonical path confinement check.
2. **PC-003 — License, Policy & Supply-Chain Baseline (`deny.toml`, `uniffi`, `boa_engine`, Icon)**
   - Resolve `uniffi` (`MPL-2.0`) exception in `deny.toml` and include MPL-2.0 text in `pdfcraftLicences` / Licences screen.
   - Correct `boa_engine 0.22.0` license (`Unlicense OR MIT`, not `MIT OR Apache-2.0`) and asset count (`327`, not `323`) in `LICENCE_REPORT.md` / `SBOM.md`.
   - Verify `ai.storyteller.pdfcraft.png` icon trademark compliance and `aws-lc-rs` (`prebuilt-nasm`) F-Droid source-build compatibility.
   - Pin Rust `1.95` and immutable Action SHAs in `.github/workflows/android.yml`; re-enable `validateDistributionUrl=true`; expand clippy & `cargo xtask deny` to cover all Android-linked crates.
3. **PC-004 — Fix Broken Office & OCR Promises (UI Truthfulness + OCR Models)**
   - Either hide/label unsupported actions or disable **PDF → XLSX** (`ToolScreens.kt:329`) and **Office → PDF** (`MainActivity.kt:197-206`) until implemented so users do not hit guaranteed runtime errors.
   - Resolve missing OCR models (`assets/models/text-detection.rten`, `text-recognition.rten`): commit SHA-256-verified CC-BY-SA-4.0 models with `ATTRIBUTION.toml` entries + license text (or add explicit manual SAF model import).
4. **PC-005 — FFI Panic Boundary & Expanded Verification Matrix**
   - Wrap `MobileSession::execute`, `file_thumbnail`, and `digital_id_info` in `catch_unwind` (`apps/pdfcraft-android/src/lib.rs`).
   - Add cooperative cancellation tokens for long operations (OCR, export, combine).
   - Expand CI emulator matrix to cover API 31 (`minSdk`), API 33, API 36 (`targetSdk`), tablet layout, and 16 KB page-size `.so` alignment verification.
5. **PC-006 — Modularize `AppViewModel.kt` & Content-Hash Identity Foundation**
   - Extract `PrintShareController`, `LinkRouter`, `DigitalIdRepository`, `CacheCleaner`, and `OcrController` from the 2,834-line `AppViewModel.kt`.
   - Introduce `SHA-256` document content-hash identity (replacing `SHA-1` thumbnail keys in `LocalFiles.kt:194` and URI-only bookmark keys) to unblock reliable cross-device sync and offline AI indexing.

---

## Phased Backlog

### Phase 1 — Stabilization, Security & Store Readiness (P0–P1)
| ID | Task | Area | Priority | Depends On | Acceptance Criteria |
| :--- | :--- | :--- | :--- | :--- | :--- |
| PC-002 | Fix decrypted print temp leak, URI allowlist, `POST_NOTIFICATIONS`, path checks | Security / Android | P0 | — | Decrypted file deleted on `onFinish()`; `intent://`/`file://` links blocked; Read Aloud works with permission prompt on API 33+; unit tests pass. |
| PC-003 | Fix `deny.toml`/MPL-2.0, `boa_engine` license, CI pinning, `validateDistributionUrl` | Policy / CI | P0 | — | `cargo xtask deny` passes including `pdfcraft-android`; accurate `LICENCE_REPORT.md` & `SBOM.md`; CI uses pinned Rust `1.95` & SHAs. |
| PC-004 | Fix broken Office UI promises & restore/import OCR `.rten` models | OCR / Office | P0 | PC-003 | No UI button triggers guaranteed unsupported error; Scan & OCR runs end-to-end offline on real device. |
| PC-005 | Add FFI `catch_unwind`, cancellation, API 31/36 & 16 KB page-size CI | Rust / CI | P1 | PC-003 | Forced panic test returns `MobileError`; API 31/33/36 instrumentation suite passes; `readelf` verifies 16 KB load alignment. |
| PC-006 | Remove `outputs.upToDateWhen { false }` defects; decide `armeabi-v7a` policy | Build / Packaging | P1 | PC-005 | Incremental Gradle builds cache properly; documented ABI release matrix (`arm64-v8a` ± `armeabi-v7a`). |
| PC-007 | Keystore-wrapped Digital ID / optional biometric gate | Security | P1 | PC-002 | Optional Keystore encryption for imported keys & canonical `ids.json` confinement tests. |

### Phase 2 — Architecture Refactor & Material 3 Expressive / Tablet UI (P1–P2)
| ID | Task | Area | Priority | Depends On | Acceptance Criteria |
| :--- | :--- | :--- | :--- | :--- | :--- |
| PC-008 | Decompose `AppViewModel.kt` into cohesive controllers & repositories | Architecture | P1 | PC-002 | `AppViewModel` reduced to thin orchestrator; JVM unit tests cover extracted controllers. |
| PC-009 | Adopt Material 3 Expressive tokens + opt-in Dynamic Color | UI / Design | P2 | PC-008 | Supports brand palette + dynamic color (API 31+), updated typography/motion/components. |
| PC-010 | Adaptive `WindowSizeClass` layouts for tablets & foldables | UI / Tablets | P2 | PC-009 | Navigation rail, side-by-side outline/comments pane, dual-page spread on expanded screens. |
| PC-011 | Localization expansion beyond English & Spanish | i18n | P2 | PC-009 | Reuse/port verified translations from desktop `crates/ui-egui/src/i18n/*.tsv` (open license). |
| PC-012 | Expose engine-only tools (`Compare`, `Redact` UI, `Measure`, `Preflight`, `Audit`) | PDF Features | P2 | PC-008 | Safe permanent redaction UI verified with text/raster inspection tests. |

### Phase 3 — Offline Office Workstation (P2)
| ID | Task | Area | Priority | Depends On | Acceptance Criteria |
| :--- | :--- | :--- | :--- | :--- | :--- |
| PC-013 | Implement `crates/export/src/as_xlsx.rs` (PDF → XLSX) | Rust / Export | P1 | PC-004 | Table inference writes valid `.xlsx`; verified via round-trip test & Android Export UI. |
| PC-014 | Create pure-Rust `pdfcraft-office` crate (`calamine`, `rust_xlsxwriter`, `docx-rs`, bounded ZIP) | Rust / Office | P2 | PC-013 | Safe offline read/extract + basic DOCX/XLSX/PPTX viewer & basic Office → PDF conversion with ZIP-bomb/XXE limits. |
| PC-015 | Evaluate optional LibreOfficeKit companion plugin APK (only if high-fidelity editing required) | Office / Packaging | P3 | PC-014 | Prototype IPC/SAF boundary & confirm core APK remains lightweight and MIT/Apache-2.0. |

### Phase 4 — Offline AI & User-Managed Sync (P2–P3)
| ID | Task | Area | Priority | Depends On | Acceptance Criteria |
| :--- | :--- | :--- | :--- | :--- | :--- |
| PC-016 | Build `ModelManager` with manual SAF import, SHA-256 verification & license registry | Offline AI | P2 | PC-004, PC-008 | Users import/verify/delete `.rten`/`.gguf`/`.bin` models fully offline with disk-space & magic checks. |
| PC-017 | Add offline semantic search via `rten` embeddings + local vector index | Offline AI | P2 | PC-016, PC-006 | Works without network; indexes chunks per doc `SHA-256`; incremental updates on edit. |
| PC-018 | Integrate isolated `:ai` process with `llama.cpp` (MIT, `arm64-v8a` GGUF) | Offline AI | P2 | PC-016 | Summarization & citation-grounded Q&A run offline; OOM kill in `:ai` never crashes viewer; thermal/RAM guards active. |
| PC-019 | Optional `whisper.cpp` (MIT) offline voice-comment transcription | Offline AI | P3 | PC-016 | Transcribes `VoiceRecorder` WAV clips locally into editable comment text. |
| PC-020 | Harden SAF external folder sync + content-hash bookmarks/state | Sync | P2 | PC-006 | Works with Syncthing / Nextcloud Android with zero `INTERNET` permission; preserves conflicts cleanly. |
| PC-021 | Optional opt-in WebDAV `SyncProvider` (`If-Match` conflict handling, Keystore creds) | Sync | P3 | PC-020 | Syncs against self-hosted Nextcloud/WebDAV over HTTPS; never syncs Digital IDs or temp files. |

---

## PC-003 Unified Document Adapter Verification Status (2026-12-30)

- **Verified in this environment (TS contract layer):** `src/document/` (10 files), `tests/documentAdapters.test.ts` (14 pass, 0 fail), `tsc --noEmit` (pass), `vite build` (pass). Details in `docs/audit/PC-003_VERIFICATION_REPORT.md`.
- **Remaining PC-003 follow-up items (do not start next milestone until resolved/scheduled):**
  1. Port/mirror `src/document/` contracts into Kotlin (`apps/pdfcraft-android/android/document/*`) backed by Rust `MobileSession` and verify with Gradle + `cargo` on an Android/Rust CI runner.
  2. Wire `webPdfBridge.ts` into `src/App.tsx` (or keep `pdfEngine.ts` direct until web migration is scheduled) and add browser-backed integration tests for `WebPdfEngineBridge` + canvas WebP→PNG→PDF transcoding.
  3. Add PDF byte-range/full-stream `/Encrypt` check in the Rust parser (TS bounded 1 MB head/tail scan is a fast pre-filter only).

---

## PC-004 Android Foundation Status (2026-12-31)

- **Delivered drop-in Kotlin/Compose foundation** under `apps/pdfcraft-android/android/` (`core:model`, `core:common`, `core:security`, `core:storage`, `core:database`, `core:designsystem`, `core:bridge`, `app/` DI/navigation/ViewModel/WorkManager shell, 4 JVM unit test suites, and `PC004_GRADLE_INTEGRATION.md`). Documented in `docs/architecture/ANDROID_FOUNDATION_PC004.md`.
- **Verification gap (`NOT RUNNABLE` here):** Container has no JDK/Gradle/Android SDK/Rust toolchain. Next step is compiling & running `./gradlew testDebugUnitTest :app:assembleDebug :app:lintDebug` on an Android/Rust CI host and wiring `PdfBridgeGateway` to generated UniFFI `MobileSession`.

---

## PC-006 Local Document Library Verification Status (2026-12-31)

- **Verified in this environment (Web companion):** `compile_applet` (pass), `lint_applet` / `tsc --noEmit` (pass), `bun test tests/localLibrary.test.ts tests/documentAdapters.test.ts` (21 pass, 0 fail), `npx --yes tsx --test tests/localLibrary.test.ts` (7 pass, 0 fail), and Playwright mobile verification (`390x844`, 0 console errors/warnings). Seven defects found and fixed; details in `docs/audit/PC-006_VERIFICATION_REPORT.md`.
- **Remaining PC-006 follow-up items (do not start next milestone until scheduled/verified on CI):**
  1. Compile and execute `LocalDocumentLibrary.kt` / `LocalDocumentLibraryTest.kt` via Gradle on an Android/Rust CI host (plus real-device SAF revocation/recovery tests on API 31–36).
  2. Wire `LocalDocumentLibrary` to Room DAOs and an FTS5 virtual table for large Android libraries (10k+ docs).
  3. Expose full single-item metadata/tag/move/copy/history sheet actions on mobile phones (`<1024px`) to match the `>=1024px` inspector pane.
  4. Expand Web `handleShareDoc` MIME inference once non-PDF/TXT formats are persisted locally.

---

## PC-007 PDF Engine & Bridge Stabilization Status (2026-12-31)

- **Verified in this environment (Web PDF engine & benchmark):** `src/lib/pdfCore.ts`, hardened `src/lib/pdfEngine.ts`, upgraded `src/document/bridges/webPdfBridge.ts`, bounded `src/document/adapters/pdfAdapter.ts`, `tests/pdfEngineStability.test.ts` (9 pass, 0 fail via `tsx --test`), full `bun test` suite (**30 pass, 0 fail**), `compile_applet` (pass), `lint_applet` (pass), and real before/after benchmarks (`docs/audit/PC-007_BENCHMARK_AND_VERIFICATION.md`).
- **Remaining PC-007 items on Rust/Android CI host (`NOT RUNNABLE` here):**
  1. Apply `catch_unwind` at `MobileSession::execute`, `file_thumbnail`, and `digital_id_info` plus `cancel_job(job_id)` / `native_build_info()` in `apps/pdfcraft-android/src/lib.rs`.
  2. Run workspace-wide `cargo clippy`, `cargo xtask deny`, `cargo tree -p pdfcraft-sign -i rsa`, `cargo test`, and `cargo-fuzz` (`fuzz_pdf_open`, `fuzz_page_render`).
  3. Compile and run `./gradlew :core:bridge:testDebugUnitTest` covering hardened `PdfBridge.kt` & `RustErrorMapperTest.kt`.
  4. Verify `readelf -lW` 16 KB ELF LOAD alignment on `arm64-v8a` / `x86_64` `.so` artifacts and resolve `outputs.upToDateWhen { false }` in `app/build.gradle.kts`.

---

## PC-008 PDF Reader Status (2026-12-31)

- **Verified in this environment (Web Reader):** `src/reader/readerModel.ts`, `src/components/ReaderDialogs.tsx`, `src/components/ReaderSidePanel.tsx`, `src/components/PdfPageFrame.tsx`, upgraded `src/components/PdfViewer.tsx`, `tests/pdfReader.test.ts` (7/7), full `bun test` suite (**37 pass, 0 fail**), `compile_applet` (pass), `lint_applet` (pass), and headless Chromium verification across desktop, navigator drawer, two-page spread, dark reading mode, and `390×844` mobile resize (0 console errors, 0 warnings). See `docs/architecture/PC-008_PDF_READER.md`.
- **Remaining PC-008 items on Android CI host (`NOT RUNNABLE` here):**
  1. Compile and execute `./gradlew :feature:reader:testDebugUnitTest` for `PdfReaderState.kt` and `PdfReaderStateTest.kt`.
  2. Wire `ReaderUiState` into Compose reader screens (outline/attachments/bookmarks sheets, two-page pager, low-memory `onTrimMemory` hook, and `SavedStateHandle` persistence).
  3. Execute `ViewerOperationsTest` and macrobenchmark/frame-timing instrumentation tests on Android 12+ phone and tablet emulators/devices.

---

## PC-009 PDF Editing Workspace Status (2026-12-31)

- **Verified in this environment (Web Editing Workspace):** `src/editor/editModel.ts`, `src/lib/pdfEditCore.ts`, `src/components/EditWorkspaceObjectsCanvas.tsx`, `src/components/PdfEditWorkspace.tsx`, `PdfViewer.tsx` / `App.tsx` integration, `tests/pdfEditWorkspace.test.ts` (7/7), full `bun test` suite (**44 pass, 0 fail**), `compile_applet` (pass), `lint_applet` (pass), and headless Chromium verification (0 console errors, 0 warnings). See `docs/architecture/PC-009_PDF_EDITING_WORKSPACE.md`.
- **Remaining PC-009 items on Android/Rust CI host (`NOT RUNNABLE` here):**
  1. Compile and run `./gradlew :feature:editor:testDebugUnitTest` covering `PdfEditTransaction.kt` and `PdfEditTransactionTest.kt`.
  2. Connect Compose editing workspace UI to the Rust PDF engine (`crates/*`) for native watermarks, metadata, object overlays, split/extract/merge, and temp-file atomic transactional saves.
  3. Add Rust engine integration tests for embedded-font text replacement fallback behavior on subsetted/CJK/scanned PDFs.

---

## PC-010 Annotations, AcroForms & Safe JS Sandbox Status (2026-12-31)

- **Verified in this environment (Web Annotations & Forms):** `src/forms/safeScriptSandbox.ts`, `src/forms/acroFormModel.ts`, `src/lib/pdfFormCore.ts`, extended `src/lib/pdfCore.ts`, `src/components/AnnotationInspector.tsx`, `src/components/FormsPanel.tsx`, upgraded `PdfPageFrame.tsx` / `PdfViewer.tsx` / `App.tsx`, `tests/pdfAnnotationsAndForms.test.ts`, full `bun test` suite (**53 pass, 0 fail**), `compile_applet` (pass), `lint_applet` (pass), and headless Chromium verification (0 console errors, 0 warnings). See `docs/architecture/PC-010_ANNOTATIONS_AND_FORMS.md`.
- **Remaining PC-010 items on Android/Rust CI host (`NOT RUNNABLE` here):**
  1. Compile and run `./gradlew :feature:forms:testDebugUnitTest` covering `FormSandboxPolicy.kt` and `FormSandboxPolicyTest.kt`.
  2. Wire native Android Compose form/annotation overlays to the Rust PDF engine (`crates/*`) including native annotation appearance streams, audio recording via `MediaRecorder`, and SAF attachment picking.
  3. Evaluate full PKCS#7/PAdES cryptographic AcroForm signature support and native sandboxed JS engine (e.g., Boa/QuickJS with hard memory & fuel limits) in a follow-up milestone.

---

## PC-011 Digital Signatures & PDF Security Status (2026-12-31)

- **Milestone Verification Complete (Web):** 10 defects found and fixed during verification (capture-phase `Escape` fix, CA-first `SignerInfo.sid` cert matching, `ESSCertIDv2.certHash` & SHA-256 enforcement, `pkcs8` zeroization, `.pcvault` KDF/IV/filename hardening, per-ID backup passphrases, synced printing checkbox, memoized warning banners, toast auto-dismiss, Android 12 `setUserAuthenticationParameters`). Re-verified: `compile_applet` (pass), `lint_applet` (pass), `bun test` (**64 pass, 0 fail**), `bun audit` (**0 vulnerabilities**), offline/static grep clean, and headless Chromium desktop/tablet/phone (**0 errors, 0 warnings**). See `docs/audit/PC-011_VERIFICATION_REPORT.md`.
- **Remaining PC-011 items on Android/Rust/Interop CI host (`NOT RUNNABLE` here):**
  1. Perform external cross-vendor interoperability testing of signed PDFs against Adobe Acrobat Reader, Foxit, macOS Preview, Poppler `pdfsig`, and EU DSS before claiming PKCS#7/PAdES standards compliance.
  2. Add `build.gradle.kts` for `feature/security`, compile and run `./gradlew :feature:security:testDebugUnitTest` covering `PdfSecurityKeystorePolicy.kt` and `PdfSecurityKeystorePolicyTest.kt`, and verify StrongBox→TEE fallback on physical Android 12+ hardware.
  3. Wire native ISO 32000-2 `/V 5 /R 6` per-object PDF encryption writing and PAdES-B-T / LTA (TSA/OCSP/CRL) through the Rust engine (`crates/sign`) on a Rust CI host.
  4. Resolve existing `uniffi` MPL-2.0 `deny.toml` exception and `rsa` RC advisory review (`SEC-07`) in `docs/audit/DEPENDENCY_AUDIT.md`.

---

## PC-012 Offline Office Engine Selection Status (2026-12-31)

- **Evaluation & Prototypes Complete (No Production Integration):** Delivered `docs/audit/OFFICE_ENGINE_EVALUATION.md` (22-criteria matrix across LibreOfficeKit/Collabora, ONLYOFFICE, Apache POI `6.0.x`, docx4j `17.x`, pure-Rust modular stack, Typst `0.15.1`, and external companion `Intent`), `docs/architecture/OFFICE_ENGINE_DECISION.md` (per-format recommendations + pre-integration license/CI gate), and isolated zero-dependency PoC prototypes under `prototypes/office-engines/` + `tests/officeEnginePrototypes.test.ts`.
- **Verified in this environment (TS/Bun PoC):** `bun test tests/officeEnginePrototypes.test.ts` (**6 pass, 0 fail, 36 expect()**) and `bun run prototypes/office-engines/benchmark.ts` (Small/Medium/Large measured medians & p95). Zero production files (`officeAdapter.ts`, `package.json`, `App.tsx`) modified.
- **Required before PC-014 production integration (`NOT RUNNABLE` here):**
  1. Run `cargo deny check licenses advisories bans` on the full transitive graphs of `calamine`, `ironcalc`, `umya-spreadsheet`, `rust_xlsxwriter`, `docx-rs`, `ppt-rs`, `quick-xml`, `zip`, and optional `typst`.
  2. Measure native Android `.so` size delta (`arm64-v8a`, `armeabi-v7a`, `x86_64`), 16 KB ELF alignment, and physical device PSS RAM / `cargo bench` latencies.
  3. Run real-world interoperability tests (Microsoft Word/Excel/PowerPoint & LibreOffice) and `cargo-fuzz` on OPC/ZIP + XML parsing boundaries.
  4. Resolve `PC-003` existing `uniffi` `MPL-2.0` `deny.toml` exception before introducing new crates.

---

## PC-013 Native DOCX Editing Status (2026-12-31)

- **Implemented & Verified on Web:** Zero-dependency OPC/ZIP + safe XML engine (`src/docx/opcZip.ts`), typed AST/undo/recovery/versioning (`src/docx/docxModel.ts`), round-trip codec + `pdf-lib` export + fidelity scorer (`src/docx/docxCodec.ts`), `DocxEditorWorkspace.tsx` (`CreateDocxModal` + live paginated editor), adapter/capability upgrade (`src/document/capabilities.ts`, `officeAdapter.ts`; XLSX/PPTX stay honestly Tier-0), `CreateConvertView.tsx`, `App.tsx`, and comprehensive corpus tests (`tests/docxEditor.test.ts`). See `docs/architecture/PC-013_DOCX_EDITOR.md`.
- **Measured Fidelity:** `100%` overall (`text=100%`, `struct=100%`, `fmt=100%`, `media=100%`, `deltas=[]`) across all 4 starter templates (`blank`, `letter`, `report`, `notes`) and the Rich Corpus (typography, XML escapes, nested lists, quote, shaded table, PNG image, headers/footers/page numbers, A4 margins, page break).
- **Remaining PC-013 items on Android/Rust/Interop CI host (`NOT RUNNABLE` here):**
  1. Compile and execute `DocxEditorPolicy.kt` / `DocxEditorPolicyTest.kt` via Gradle on an Android CI host and bind Compose DOCX UI to Rust `crates/office`.
  2. Run interoperability round-trip tests against real Microsoft Word and LibreOffice Writer documents (track changes, comments, footnotes, SmartArt, charts, OMML math, floating text boxes).
  3. Expand `cargo-fuzz` coverage to native OPC/ZIP + XML parsing boundaries before shipping native Rust DOCX editing.

---

## PC-014 Native XLSX Spreadsheet Editing Status (2027-01-01)

- **Implemented & Verified on Web:** Zero-dependency sparse workbook model (`src/xlsx/xlsxModel.ts`), zero-`eval` formula engine with 41 functions & verbatim formula preservation (`src/xlsx/formulaEngine.ts`), hardened OOXML codec reusing `src/docx/opcZip.ts` (`src/xlsx/xlsxCodec.ts`), vector landscape `pdf-lib` exporter (`src/xlsx/xlsxPdfExport.ts`), sparse `localStorage` recovery/versioning (`src/xlsx/xlsxRecovery.ts`), pure-SVG charts (`src/components/XlsxChartPanel.tsx`), virtualized editor workspace (`src/components/XlsxEditorWorkspace.tsx`), adapter/capability upgrade (`capabilities.ts`, `officeAdapter.ts`; `PPTX` stays honestly Tier-0), `CreateConvertView.tsx`, `App.tsx`, Android policy mirror (`apps/pdfcraft-android/android/feature/xlsx/`), and comprehensive tests (`tests/xlsxEditor.test.ts`). See `docs/architecture/PC-014_XLSX_EDITOR.md`.
- **Measured Fidelity & Performance:** **100.0%** overall across all 4 starter templates (`blank`, `budget`, `sales`, `inventory`); 10,000-row × 6-col (60,001 cells) sparse benchmark completed in **555.5 ms** (`build=34.1ms`, `recalc=36.0ms`, `serialize=136.9ms`, `parse=347.9ms`, `278,860` bytes ZIP).
- **Remaining PC-014 items on Android/Rust/Interop CI host (`NOT RUNNABLE` here):**
  1. Compile and execute `XlsxEditorPolicy.kt` / `XlsxEditorPolicyTest.kt` via Gradle on an Android CI host and bind Compose spreadsheet UI to Rust `crates/office` (`calamine` + `ironcalc` + `umya-spreadsheet` / `rust_xlsxwriter`).
  2. Run interoperability round-trip tests against real Microsoft Excel and LibreOffice Calc workbooks (PivotTables, slicers, conditional formatting, data validation, dynamic array formulas, external links).
  3. Expand `cargo-fuzz` coverage to native XLSX XML/formula parsing boundaries before shipping native Rust XLSX editing.

---

## PC-015 Native PPTX Presentation Editing Status (2027-01-01)

- **Implemented & Verified on Web:** Zero-dependency PresentationML model in EMUs (`src/pptx/pptxModel.ts`), hardened OOXML round-trip codec & fidelity scorer reusing `src/docx/opcZip.ts` (`src/pptx/pptxCodec.ts`), `pdf-lib` vector exporter with optional speaker notes pages (`src/pptx/pptxPdfExport.ts`), isolated `localStorage` recovery & version checkpoints (`src/pptx/pptxRecovery.ts`), interactive drag/resize/inline-edit canvas & slideshow overlay (`src/components/PptxSlideCanvas.tsx`), responsive editor & `CreatePptxModal` (`src/components/PptxEditorWorkspace.tsx`), adapter/capability upgrade (`capabilities.ts`, `officeAdapter.ts`), `CreateConvertView.tsx`, `App.tsx`, Android Kotlin policy mirror (`apps/pdfcraft-android/android/feature/pptx/`), and golden-file tests (`tests/pptxEditor.test.ts`). See `docs/architecture/PC-015_PPTX_EDITOR.md`.
- **Measured Fidelity & Performance:** **100.0%** across all 4 starter templates (`pitch`, `proposal`, `minimal`, `blank`); 40-slide / 126-object deck benchmark: `build=46.3ms`, `serialize=11.1ms`, `parse=22.0ms`, `101,111` bytes ZIP. Test suite: **89/89 passing** across 11 files (`315` assertions).
- **Defects Fixed During Verification:** `.rels` external link attribute-order detection (`opcZip.ts`), `<p:xfrm>` table/graphicFrame bounds parsing (`pptxCodec.ts`), table `<a:tcPr>` border-color shadowing cell fill (`pptxCodec.ts`), slideshow `Escape` bubbling to close the editor (`PptxSlideCanvas.tsx`, `App.tsx`), and mobile `< 768px` default collapsed filmstrip/inspector (`PptxEditorWorkspace.tsx`).
- **Remaining PC-015 items on Android/Rust/Interop CI host (`NOT RUNNABLE` here):**
  1. Compile and execute `PptxEditorPolicy.kt` / `PptxEditorPolicyTest.kt` via Gradle on an Android CI host and bind Compose presentation UI to Rust `crates/office`.
  2. Run interoperability round-trip tests against real Microsoft PowerPoint and LibreOffice Impress decks (complex animations, SmartArt, charts, embedded video/audio, custom geometries, gradient/image backgrounds).
  3. Expand `cargo-fuzz` coverage to native PPTX XML parsing boundaries before shipping native Rust PPTX editing.

---

## PC-016 Unified Office Workspace Integration Status (2027-01-01)

- **Milestone Verification Complete (Web):** Unified format router (`src/document/workspaceRouter.ts`), background conversion queue with progress/cancellation/retry (`src/document/conversionQueue.ts`), real `OfficeDocumentAdapter.convert()` (`DOCX→PDF`, `XLSX→PDF/CSV`, `PPTX→PDF`, original identity copy), runtime-agnostic comparison engine (`src/document/documentCompare.ts`), shared 36 px workspace bar + jobs drawer + compare modal + capabilities info modal (`src/components/SharedWorkspaceBar.tsx`), multi-format import/duplicate/download/rename fixes (`App.tsx`, `FileRowItem.tsx`, `ToolModals.tsx`), and integration tests (`tests/officeWorkspaceIntegration.test.ts`). See `docs/audit/PC-016_VERIFICATION_REPORT.md` & `docs/architecture/PC-016_UNIFIED_OFFICE_WORKSPACE.md`.
- **Verification:** `bun test` (**96 pass, 0 fail, 315 assertions** across 12 files), `compile_applet` (pass), `lint_applet` (pass), `bun audit` (**0 vulnerabilities** across 179 packages), offline/security grep clean, and headless Chromium desktop (`1440×900`), tablet (`768×1024`), & phone (`390×844`) (**0 errors, 0 warnings**).
- **Defects Fixed During Verification:** Bounded `FlateDecode` streaming decompression (`2 MiB` / `8 MiB`) against bombs (`documentCompare.ts`), added `docsRef` for fresh collision checks on sequential/retried background conversions (`App.tsx`), added `aria-modal="true"` and clean diff-marker gutter separation (`SharedWorkspaceBar.tsx`), decoupled Vite `?url` worker import from `documentCompare.ts`, fixed `loadDocBytes` import path, fixed `390px` mobile filename overlap, `"1 job"` grammar, and collision-only `(copy)` naming.
- **Remaining PC-016 items on Android/Rust/Interop CI host (`NOT RUNNABLE` here):**
  1. Port `workspaceRouter`, `ConversionQueue`, and `documentCompare` contracts into Kotlin/WorkManager + Rust `crates/office` and verify on Android 12+ phone/tablet hardware.
  2. Run external cross-vendor interoperability tests (Microsoft Word/Excel/PowerPoint and LibreOffice) on exported/round-tripped files and converted PDFs.

---

## PC-017 Universal Offline Document Conversion Status (2027-01-01)

- **Implemented & Verified on Web:** Runtime-agnostic conversion model (`src/conversion/conversionModel.ts`), offline 11-format pipeline with validation & honest fidelity reports (`src/conversion/conversionPipeline.ts`), browser `pdf.js`/canvas bridge (`src/conversion/browserBridges.ts`), responsive batch converter UI (`src/components/UniversalConverterModal.tsx`), `CreateConvertView`/`App.tsx` wiring, hex-string PDF text extraction (`documentCompare.ts`), Android Kotlin mirror (`apps/pdfcraft-android/android/feature/convert/`), and golden-file tests (`tests/universalConversion.test.ts`). See `docs/architecture/PC-017_UNIVERSAL_CONVERSION.md`.
- **Verification:** `bun test` (**102 pass, 0 fail** across 13 files), `compile_applet` (pass), `lint_applet` (pass), headless Chromium desktop (`1440×900`), tablet (`768×1024`), & phone (`390×844`) (**0 errors, 0 warnings**).
- **Remaining PC-017 items on Android/Rust/Interop CI host (`NOT RUNNABLE` here):**
  1. Compile and execute `ConversionPipelinePolicyTest.kt` via Gradle and wire WorkManager background batch conversion to Rust `crates/office` + `crates/export`.
  2. Run interoperability verification on converted PDFs/Office files in Microsoft Office, LibreOffice, and Adobe Acrobat Reader.

---

## PC-018 Expanded Document Format Support Status (2027-01-01)

- **Implemented & Verified on Web (19 total formats):** Evaluated 12 additional formats in `src/formats/formatEvaluation.ts` and `docs/architecture/PC-018_DOCUMENT_FORMATS.md`. Integrated **8** passing quality gates (`rtf`, `odt`, `ods`, `odp`, `epub`, `xml`, `json`, `tsv`) with zero-dependency clean-room codecs (`rtfCodec.ts`, `odfCodec.ts`, `epubCodec.ts`, `structuredTextCodec.ts`), `ExtendedDocumentAdapter` (honest read-only `editor: null` for ODF/EPUB), `ExtendedDocumentWorkspace.tsx`, router/capabilities/converter integration, Android Kotlin policy mirror (`ConversionPipelinePolicy.kt`), and comprehensive tests (`tests/extendedFormats.test.ts`). Intentionally **deferred 4** (`yaml`, `rst`, `latex`, `asciidoc`) behind quality gates and surfaced them transparently in `CreateConvertView.tsx`.
- **Verification:** `bun test` (**114 pass, 0 fail, 408 expect()** across 14 files), `compile_applet` (pass), `lint_applet` (pass), headless Chromium desktop (`1440×900`) & phone (`390×844`) (**0 errors, 0 warnings**).
- **Defects Fixed During Verification:** Corrected 32-bit central-dir offset in `writeOdfZip` (`odfCodec.ts`), aligned TSV↔CSV assertions to RFC 4180, replaced legacy hardcoded 11-format allowlist in `SharedWorkspaceBar.tsx` with `ALL_DOCUMENT_FORMATS` so extended formats show accurate badges/labels instead of `PDF`, and updated `DocActionsModal` (`ToolModals.tsx`) so rename/download/actions preserve real extensions and units (`sheets`/`slides`/`chapters`).
- **Remaining PC-018 items on Android/Rust/Interop CI host (`NOT RUNNABLE` here):**
  1. Compile and execute `ConversionPipelinePolicy.kt` via Gradle and evaluate Rust/native parsers for RTF/ODF/EPUB on Android 12+ hardware.
  2. Run external cross-vendor interoperability tests against real LibreOffice Writer/Calc/Impress, Calibre, and Adobe Digital Editions documents (including encrypted/complex ODF and EPUB fixtures).
  3. Revisit deferred formats (`YAML`, `RST`, `LaTeX`, `AsciiDoc`) only after approving lightweight, license-compatible offline engines.

---

## PC-019 On-Device Document Scanner Status (2027-01-01)

- **Implemented & Verified on Web:** Zero-dependency pure CV pipeline (`src/scanner/imageProcessing.ts`), runtime-agnostic model/presets/PDF builder (`src/scanner/scannerModel.ts`), EXIF-aware canvas bridge (`src/scanner/canvasBridge.ts`), full-screen responsive scanner workspace (`src/components/DocumentScannerWorkspace.tsx`), `App.tsx`/`CreateConvertView.tsx` wiring, Android Kotlin policy mirror (`apps/pdfcraft-android/android/feature/scanner/`), and automated tests (`tests/documentScanner.test.ts`). See `docs/architecture/PC-019_DOCUMENT_SCANNER.md`.
- **Verification:** `bun test` (**126 pass, 0 fail** across 15 files), `compile_applet` (pass), `lint_applet` (pass), headless Chromium desktop (`1440×900`), tablet (`768×1024`), & phone (`390×844`) (**0 errors, 0 warnings**). Confirmed `99% edge lock`, perspective unwarping, adaptive B&W shadow cleanup, reorder, and 2-page PDF save directly into the library viewer.
- **Defects Fixed During Verification:** Replaced Node `Buffer` base64 fallback with pure RFC 4648 decoder for strict browser `tsc` (`scannerModel.ts`), tuned low-light shadow/unevenness detection relative to dynamic range (`imageProcessing.ts`), replaced undefined `--pc-canvas` backdrop token with opaque `--pc-surface-container` (`DocumentScannerWorkspace.tsx`), and fixed mobile `390×844` vertical image scaling inside the review stage.
- **Remaining PC-019 items on Android/Hardware CI host (`NOT RUNNABLE` here):**
  1. Compile and run `DocumentScannerPolicyTest.kt` via Gradle and wire CameraX capture/torch/focus controls on Android 12+ phones and tablets.
  2. Test physical camera autofocus, flash, low-light noise, EXIF rotation from real gallery photos, and curved book-spine scans on target devices.
  3. Optionally add offline OCR text-layer embedding as a future enhancement.

---

## PC-020 Fully Offline OCR Status (2027-01-01)

- **Implemented & Verified on Web:** Engine evaluation (`docs/audit/OCR_ENGINE_EVALUATION.md`), architecture & corpus report (`docs/architecture/PC-020_OFFLINE_OCR.md`), honest language-pack registry & validator (`src/ocr/ocrModel.ts`), zero-dependency offline OCR engine & sequential batch queue (`src/ocr/ocrEngine.ts`), IndexedDB + `pdf.js` browser bridge (`src/ocr/ocrBrowserBridge.ts`), full-screen `OcrWorkspace.tsx`, `ToolsView`/`CreateConvertView`/`App.tsx` wiring, Android policy mirror (`apps/pdfcraft-android/android/feature/ocr/`), and automated tests (`tests/offlineOcr.test.ts`).
- **Measured Synthetic English Corpus:** `clean-memo` **100.0%** char / **100.0%** word (`98%` conf), `receipt-totals` **100.0%** char / **100.0%** word (`99%` conf), `shadowed-low-light` **100.0%** char / **100.0%** word (`99%` conf). Real-world multi-font English, Hindi (`hin`), and Gujarati (`guj`) are **not** covered by this synthetic corpus.
- **Verification:** `bun test` (**132 pass, 0 fail**, 408 expect() across 16 files), `bun audit` (**0 vulnerabilities** across 179 packages), `compile_applet` (pass), `lint_applet` (pass), and Chromium verification (`1440×900`, `1024×768`, `768×1024`, `390×844` landscape/portrait, plus `setOffline(true)`): `boxDelta: 0` SVG alignment, `0` horizontal overflow, `0` external requests, honest gating (`downloadBtns: 0`), stale-state reset on re-run, and `Save Searchable PDF` opening directly in the viewer.
- **Hardening applied during verification:** Blocked control characters in pack filenames; validated `.pcocr` glyph features are finite in `[0, 1]` with string length caps; enforced `.traineddata` offset `>= headerLen` and exact signed 64-bit `-1` absent markers; cleared stale OCR results/edits/images before re-runs; switched `OfflineOcrPolicy.parsePageRange` to `toIntOrNull()` and documented target asset state for `eng`.
- **Remaining PC-020 items on Android/Rust/Asset CI host (`NOT RUNNABLE` here):**
  1. Integrate native Tesseract 5 (`tessdata_fast`, Apache-2.0) in `crates/ocr` for Android (`arm64-v8a`, `armeabi-v7a`, `x86_64`, 16 KB aligned), unify Kotlin feature package names when wiring Gradle, and run `OfflineOcrPolicyTest.kt`.
  2. Bundle or explicitly provide SHA-256-verified `eng.traineddata`, `hin.traineddata`, and `guj.traineddata` plus OFL Unicode TTF font subsets (`Noto Sans Devanagari`/`Gujarati` via `craft-fonts`) for searchable Indic PDFs — never Adobe-installed font copies.
  3. Measure real-world multi-font/camera OCR accuracy (CER/WER) across English, Hindi, and Gujarati document corpora before marking Hindi/Gujarati supported.
  4. Optional follow-ups: pre-cache `pdf.worker.mjs` for cold-offline Web PDF viewing, and spill per-page JPEG preview buffers to OPFS/IndexedDB for 100+ page OCR batches.


