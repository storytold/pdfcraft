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

---

## PC-021 On-Device AI Design Status (2027-01-02)

- **Delivered (Design Only — Zero Code/Dependency Changes):** Full 10-document architecture suite under `docs/ai/` (`AI_ARCHITECTURE.md`, `INFERENCE_ENGINE_EVALUATION.md`, `MODEL_COMPATIBILITY.md`, `MODEL_MANAGEMENT.md`, `LOCAL_RAG_ARCHITECTURE.md`, `DOCUMENT_INTELLIGENCE.md`, `DEVICE_RESOURCE_PROFILES.md`, `PRIVACY_AND_SECURITY.md`, `AI_BENCHMARKS.md`, `AI_IMPLEMENTATION_ROADMAP.md`).
- **Recommended Stack (Pending Approval):** `llama.cpp` (`ggml-org/llama.cpp`, MIT, GGUF, `arm64-v8a` CPU baseline + opt-in Vulkan/OpenCL) inside isolated `:ai` process + `sqlite-vec` (MIT/Apache-2.0) + FTS5 hybrid RAG + existing `rten`/`Tesseract 5` OCR reuse; zero cloud AI, zero silent downloads, zero `INTERNET` permission in `foss` builds.
- **Gated Next Milestones (DO NOT START UNTIL PC-021 APPROVED):**
  - `PC-022`: Manual SAF model import, bounded GGUF validator, registry, `AIResourceMonitor`, Model Manager UI, and optional isolated `:ai` `llama.cpp` runtime.
  - `PC-023`: `AIDocumentProcessor` (across PDF, DOCX, XLSX, PPTX, `PC-020` OCR, `PC-018` formats), hybrid RAG + citation verifier, assistant UI (phone sheet + tablet side panel), and real-device benchmark report.

---

## PC-022 Manual Offline AI Model Import & AI Model Hub Status (2027-01-02)

- **Implemented on Web Companion (Zero New Dependencies):** Core types, device profiler & RAM+KV-cache suitability (`src/ai/aiModelTypes.ts`), bounded GGUF v2/v3 parser & executable blocker (`src/ai/ggufValidator.ts`), curated HTTPS-allowlisted catalog & filters (`src/ai/modelCatalog.ts`), shared validation/install pipeline + lifecycle + opt-in resumable `Range` download manager (`src/ai/modelPipeline.ts`), IndexedDB persistence bridge defaulting `networkDiscoveryEnabled: false` (`src/ai/aiModelStorageBridge.ts`), responsive 5-tab `AiModelHubModal.tsx` wired into `OfflineAiPanel.tsx`, `ToolsView.tsx`, and `App.tsx`, Android Kotlin policy mirror (`apps/pdfcraft-android/android/core/ai-models/AiModelManagerPolicy.kt` + test), comprehensive tests (`tests/aiModelManager.test.ts`), and docs (`docs/ai/PC-022_MODEL_MANAGER_AND_HUB.md`).
- **Remaining PC-022 items on Android/Rust CI host (`NOT RUNNABLE` here):**
  1. Execute `AiModelManagerPolicyTest.kt` via Gradle (`./gradlew :core:ai-models:test`) and wire OkHttp/WorkManager Range downloads + `ActivityResultContracts.OpenDocument` + `context.noBackupFilesDir/ai_models/`.
  2. Integrate native `llama.cpp` (`arm64-v8a` CPU baseline + opt-in Vulkan/OpenCL) inside an isolated `:ai` process for on-device token generation.
  3. Pin verified release SHA-256 checksums for curated catalog entries once model artifacts are mirrored/audited per release.

---

## PC-023 Offline AI Assistant Status (2027-01-02)

- **Milestone Verification Complete (Web):** Nonce-fenced prompt-injection guard & Luhn-checked redaction detector (`src/ai/promptGuard.ts`), deterministic local embeddings + hybrid BM25 RAG with strict `documentKey` isolation & citation verification (`src/ai/localRag.ts`), unified multi-format section extractor & spreadsheet stats (`src/ai/documentContextExtractor.ts`), 14-task offline assistant engine (`src/ai/assistantEngine.ts`), responsive `OfflineAiPanel.tsx`, Android Kotlin policy mirror (`apps/pdfcraft-android/android/feature/assistant/`), regression tests (`tests/offlineAiAssistant.test.ts`), and verification report (`docs/audit/PC-023_VERIFICATION_REPORT.md`).
- **Verification Results:** `bun test` (**163 pass, 0 fail, 594 `expect()`** across 18 files), `compile_applet` (pass), `lint_applet` (pass), `bun audit` (**0 vulnerabilities**), and live Chromium offline verification (`setOffline(true)` at `1440×900`, `768×1024`, `390×844`: `externalReqs: []`, `0` warnings, `0` page errors, `0` overflow).
- **Defects Fixed During Verification:** Stripped zero-width/bidi Unicode smuggling (TS + Kotlin mirror); masked `api-secret`/`password=...` completely with zero leaked trailing characters; fixed empty-string `allowedDocumentKey` isolation; wired PC-018 codecs (`.odt`/`.ods`/`.odp`/`.epub`/`.rtf`/`.xml`) and offline pure-JS PDF stream fallback; scanned `compare` diffs for injections; anchored viewer floating zoom pill (`absolute right-4 bottom-3`) so it never overlaps the Assistant sidebar; hid redundant floating `Assistant` toggle pill when open; added capture-phase `Escape` priority (`alertdialog` before mobile drawer).
- **Remaining PC-023 items (Android/Rust CI & Web follow-ups):**
  1. (`NOT RUNNABLE` here) Execute `OfflineAssistantPolicyTest.kt` via Gradle (`./gradlew :feature:assistant:test`) and connect UI tasks to native `llama.cpp` (`:ai` process) with real GGUF token streaming & multilingual neural translation.
  2. (`NOT RUNNABLE` here) Replace deterministic Web hashed embeddings with optional local GGUF embedding model vectors (`nomic-embed-text-v1.5` / `multilingual-e5-small`) persisted in `sqlite-vec` + FTS5 on Android.
  3. Wire PC-006 `searchPrivacy` per-document exclusions into `OfflineAiPanel` `semantic-search`.
  4. Add `Escape` dismissal to `AiModelHubModal` and support direct `.txt` open/import in the home importer if desired.
  5. Pre-cache `pdf.worker.mjs` (or Service Worker) for zero-console-error cold-offline PDF canvas rendering on Web.

---

## PC-024 User-Managed Document Synchronization Status (2027-01-02)

- **Implemented & Verified on Web Companion (Zero New Dependencies):** Provider abstraction & catalog (`src/sync/syncTypes.ts`), hard security guardrails & blocklist (`src/sync/syncSecurity.ts`), Local Folder/SAF+Syncthing & RFC 4918 WebDAV/Nextcloud adapters + OAuth 2.0 PKCE `S256` URL builders (`src/sync/syncProviders.ts`), conservative 3-way sync engine with write-ahead recovery journal, versioning, conflict resolution & SHA-256 verification (`src/sync/syncEngine.ts`), IndexedDB storage bridge (`src/sync/syncStorageBridge.ts`), responsive 4-tab `SyncManagerModal.tsx` wired into `ToolsView.tsx`, `SettingsView.tsx`, and `App.tsx`, Android 12+ Kotlin policy mirror (`apps/pdfcraft-android/android/feature/sync/`), integration & security tests (`tests/documentSync.test.ts`), and architecture/security docs (`docs/sync/PC-024_USER_MANAGED_SYNC.md`).
- **Verification Results:** `bun test` (**171 pass, 0 fail, 666 `expect()`** across 19 files — 8 new PC-024 suites), `compile_applet` (pass), `lint_applet` (`tsc --noEmit`, 0 errors), and live Chromium verification (`1440×900`, `768×1024`, `390×844`: `localOnlyVisible: true`, `initiallyDisabled: true`, `1 uploaded`, WebDAV HTTPS rejection verified, Google Drive PKCE contract verified, `.gguf`/`.pcvault` blocklist shown, `0` horizontal overflow, `Escape` close verified, `consoleErrors: []`, `consoleWarnings: []`, `pageErrors: []`, `externalReqs: []`).
- **Defect Fixed During Verification:** Separated UI draft provider selection (`providerDraft`) from persisted validated config in `SyncManagerModal.tsx` so clicking `WebDAV (Self-Hosted)` or `Nextcloud (WebDAV)` immediately displays server URL and credential fields before validation runs on `Save configuration` / `Test connection`.
- **Remaining PC-024 items on Android/Rust/Interop CI host (`NOT RUNNABLE` here):**
  1. Execute `SyncEnginePolicyTest.kt` via Gradle (`./gradlew :feature:sync:test`) and wire native SAF `DocumentFile` folder sync, OkHttp WebDAV client, Android Keystore token encryption, Custom Tabs OAuth 2.0 PKCE exchanges (with user/build-supplied public Client IDs), and `WorkManager` `NetworkType.UNMETERED` scheduled sync.
  2. Remote WebDAV servers in browsers require appropriate CORS headers (native Android OkHttp has no CORS restriction); verify against live Nextcloud/Synology/Apache WebDAV instances in CI.
  3. Optional follow-ups: surface validation alert inline near `Save configuration` on scrolled `Providers` forms, and add optional conflict diff preview for text/Office documents.

---

## PC-025 Backup and Recovery Status (2027-01-02)

- **Milestone Verification Complete (Web Companion — Zero New Dependencies):** Types & defaults (`src/backup/backupTypes.ts`), hardened `.pcbak` codec reusing `opcZip.ts` + `syncSecurity.ts` with default-on `PBKDF2-SHA256` (200k) + `AES-256-GCM`, manifest-bound SHA-256 hashes, single-entry partial-corruption detection, selective restore preview, non-destructive conflict resolution (`keep-both` default; explicit confirmation required for `replace` including model files), prototype-pollution sanitization, and write-ahead recovery journal (`src/backup/backupCodec.ts`), dedicated IndexedDB bridge & SAF-like picker (`src/backup/backupStorageBridge.ts`), 4-tab `BackupRecoveryModal.tsx` wired into `ToolsView.tsx`, `SettingsView.tsx`, and `App.tsx`, Android Kotlin policy mirror (`apps/pdfcraft-android/android/feature/backup/`), regression tests (`tests/backupAndRecovery.test.ts`), architecture doc (`docs/backup/PC-025_BACKUP_AND_RECOVERY.md`), and verification report (`docs/audit/PC-025_VERIFICATION_REPORT.md`).
- **Verification Results:** `bun test` (**177 pass, 0 fail, 741 `expect()`** across 20 files — 6 PC-025 suites), `compile_applet` (pass), `lint_applet` (`tsc --noEmit`, 0 errors), `bun audit` (**0 vulnerabilities** across 179 packages), static offline/security grep clean, and live Chromium offline verification (`setOffline(true)` at `1440×900`, `768×1024`, `390×844`: encrypted `v1` creation, wrong-password rejection, verified `SHA-256` preview, `keep-both` default, `replace` confirmation checkbox, non-destructive restore preserving original, completed journal, `overflow: false`, `tabClip: 0`, `closedOnEsc: true`, `pageErrors: []`, `consoleErrors: []`, `externalReqs: []`).
- **Defects Fixed During Verification:** Bound `metadata/docs.json`, `history.json`, `search-index.json`, `settings/preferences.json`, `models/metadata.json`, and annotation hashes directly in `BackupManifest` (survives missing/tampered `checksums.json`); evicted pruned IndexedDB backup blobs on retention trim; added `isValidModelStorageKey`, extension allowlist, pre-save SHA-256 re-verification, and `explicitOverwriteConfirmed` guard for `model-file:` restore (mirrored in `BackupRecoveryPolicy.kt` + test); implemented non-destructive `docsMeta` merge in `App.tsx`; routed restored extended non-PDF files via `resolveWorkspaceRoute`; added `sanitizeJsonObject` prototype-pollution guard + per-item `JSON.parse` safety; cleared ephemeral passphrases on modal close and added abort checks in load loops.
- **Remaining PC-025 items on Android/Rust/CI host (`NOT RUNNABLE` here):**
  1. Execute `BackupRecoveryPolicyTest.kt` via Gradle (`./gradlew :feature:backup:test`) and wire Android 12+ `ACTION_OPEN_DOCUMENT_TREE` + `takePersistableUriPermission` streaming backup/restore (for multi-GB model weights) and `android:allowBackup="false"` / `dataExtractionRules`.
  2. Optional follow-ups: pre-cache `pdf.worker.mjs` for zero-error cold-offline dev-mode PDF viewing, add scheduled local backup reminder option, and surface validation errors inline near bottom action buttons when scrolled.

---

## PC-026 Professional PdfCraft Tools Status (2027-01-02)

- **Implemented & Verified on Web Companion (Zero New Dependencies):** Catalog & shared types for all 16 tools (`src/pro/proToolsTypes.ts`), pure offline engine (`src/pro/proToolsEngine.ts`) implementing safe batch rename with undo map, metadata inspection/cleanup with post-write verification, honest ISO 19005-2 `PDF/A-2b` audit & best-effort preparation, weighted structural accessibility audit, WinAnsi-safe watermarks & page numbering, and verified irreversible redaction (`content-scrub` literal+hex stream rewriter + independent re-scan, and `rasterize-pages` fresh `PDFDocument.create()` rebuild). Responsive 4-group `ProfessionalToolkitModal.tsx` with built-in interactive panels and handoffs to `CombineModal`, `CompressModal`, `UniversalConverterModal`, `DocumentCompareModal`, and `BackupRecoveryModal`, wired into `ToolsView.tsx` and `App.tsx`. Added Android 12+ Kotlin policy mirror (`apps/pdfcraft-android/android/feature/pro/ProToolkitPolicy.kt` + `ProToolkitPolicyTest.kt`), security/integrity tests (`tests/proToolkit.test.ts`), and docs (`docs/pro/PC-026_PROFESSIONAL_TOOLS.md`).
- **Verification Results:** `compile_applet` (pass), `lint_applet` (`tsc --noEmit`, 0 errors), `tests/proToolkit.test.ts` (**7 pass, 0 fail, 68 `expect()`**; prior 20 files passed **177/177** in the same run), and live Chromium verification (`1440×900`, `768×1024`, `390×844`: metadata author inspection & cleanup, redaction confirmation refusal, verified irreversible redaction, honest PDF/A disclosure, accessibility score, batch rename preview, `Escape` dismissal, `overflow: false`, `dialogOverflow: false`, `pageErrors: []`, `consoleErrors: []`, `consoleWarnings: []`, `externalReqs: []`).
- **Defects Fixed During Verification:** Switched `recordEvent` action to `'imported'` (`App.tsx`), imported `formatBytes` from `../theme` (`ProfessionalToolkitModal.tsx`), upgraded `rasterize-pages` to rebuild in a fresh `PDFDocument.create()` so zero orphaned PDF objects survive, updated hex-string decoding & empty-`Annots` assertion in `tests/proToolkit.test.ts`, and adjusted Playwright locator for `#redact-terms`.
- **Remaining PC-026 items on Android/Rust/CI host (`NOT RUNNABLE` here):**
  1. Execute `ProToolkitPolicyTest.kt` via Gradle and bind Compose UI controls to the native Rust PDF engine for native redaction, PDF/A validation (e.g., veraPDF in CI), and ISO password encryption (`/V 5 /R 6`).
  2. Full ISO 19005-2 font subset embedding and veraPDF certification remain out of scope for the pure-TypeScript Web companion (disclosed honestly as `canClaimFullCertification = false`).

---

## PC-027 Complete Security & Privacy Audit Status (2027-01-02)

- **Audit Complete & Hardened (Web Companion — Zero New Dependencies):** Reviewed permissions, storage, SAF policies, imported document/ZIP/Office/PDF parsing, JS sandbox, digital signatures, certificate storage, temp files, AI model imports, prompt isolation, local embeddings, sync providers, logs, dependencies (`bun audit`: **0 vulnerabilities**, 179 packages), privacy disclosures, and third-party licenses. See `docs/audit/PC-027_SECURITY_PRIVACY_AUDIT.md` and `walkthrough.md`.
- **14 Confirmed Issues Fixed & Covered by Regression Tests:**
  - Sync/WebDAV/PKCE (`src/sync/syncSecurity.ts`, `syncProviders.ts`, `SyncEnginePolicy.kt`): IPv6-mapped IPv4 / link-local / ULA / unspecified / trailing-dot SSRF blocking; expanded secret redaction (`X-API-Key`, `refresh_token`, `api_key`, short tokens); `redirect: 'manual'`; constant-time `SHA-256` verification; `safeDecodeURIComponent` & bounded response reads; PKCE `state >= 16` & HTTPS/loopback redirects.
  - Archive & Format Parsing (`src/docx/opcZip.ts`, `src/formats/epubCodec.ts`, `src/formats/odfCodec.ts`): case-insensitive XML/XXE, EPUB DRM, and ODF encryption lookups; single- and double-quoted attribute matching.
  - AI Models & Prompt Guard (`src/ai/modelCatalog.ts`, `modelPipeline.ts`, `ggufValidator.ts`, `promptGuard.ts`, `AiModelManagerPolicy.kt`, `OfflineAssistantPolicy.kt`): credential/non-443/trailing-dot/`[::1]` URL rejection; post-redirect URL re-validation; download byte caps; strict `.gguf` extension allowlist; crypto-random nonces and sanitized `refId`/`location` attributes.
  - Crypto, Signatures & PDF Engine (`src/security/digitalIdStore.ts`, `pdfCryptoCore.ts`, `pdfSignatureCore.ts`, `src/lib/pdfEngine.ts`): Digital ID backup PBKDF2 iteration & salt/IV/ciphertext bounds; `.pcvault` metadata bounds & constant-time AAD comparison; explicit error when CMS `SignerInfo.sid` matches no embedded certificate; removed `fetch()` from image data-URL parsing.
- **Verification Results:** `tests/securityAuditRegression.test.ts` (**16 pass, 0 fail, 57 `expect()`**), `tests/documentSync.test.ts` (**all pass**), `compile_applet` (pass), `lint_applet` (`tsc --noEmit`, 0 errors), `bun audit` (**0 vulnerabilities**).
- **Remaining PC-027 items on Android/Rust/Release CI host (`NOT RUNNABLE` here):**
  1. Run Gradle unit tests for updated policy mirrors (`SyncEnginePolicy.kt`, `AiModelManagerPolicy.kt`, `OfflineAssistantPolicy.kt`), StrongBox/TEE hardware checks, and `android:allowBackup="false"` verification.
  2. Resolve prior Rust CI items (`docs/audit/SECURITY_AUDIT.md` `SEC-01`..`SEC-10`, `uniffi` MPL-2.0 `deny.toml` exception, `rsa` RC advisory review, `cargo-fuzz`, and 16 KB ELF alignment).
  3. Pin release SHA-256 checksums for every curated entry in `src/ai/modelCatalog.ts` once release artifacts are published.

---

## PC-028 Complete PdfCraft Quality Assurance Status (2027-01-02)

- **QA Execution Complete on Web Companion:** Added cross-format QA matrix (`tests/pc028QaMatrix.test.ts` covering all 12 required document types, golden-file structural checks, conversion fidelity, scanned CV/OCR, offline AI prompt safety, and malformed/malicious inputs) and real benchmark harness (`tests/pc028PerformanceBench.ts`). See `docs/audit/PC-028_QUALITY_ASSURANCE_REPORT.md`.
- **Verification Results:**
  - `bun test` → **211 pass, 0 fail, 929 `expect()`** across **23 files** (`7.29s`).
  - `compile_applet` (Vite prod build) → **Build succeeded**; `lint_applet` (`tsc --noEmit`) → **0 errors**.
  - Live Chromium QA (`playwright-cli`): startup `545 ms` DCL / `549 ms` load, `262` DOM nodes, `31.57 MiB` JS heap, `0` console errors/warnings, `0` horizontal overflow at `1440×900`, `1024×768`, `768×1024`, `390×844`, `32/32` buttons labeled, `2/2` inputs labeled, `2/2` images with `alt`, landmarks & `h1` verified.
  - Regression fixed: guarded `escapeXml(obj.name || 'Picture')` in `src/pptx/pptxCodec.ts:985`.
  - Minor UI polish noted: horizontal Quick tools scroll row clips the 7th card (`Protect`) at the right edge on `768×1024` tablet.
- **Required on Android / Rust / Hardware CI Host Before Native Release (`NOT RUNNABLE` here):**
  1. Execute all **21** staged Kotlin unit test files (`./gradlew testDebugUnitTest`), Compose UI tests (`Pc005ExperienceUiTest.kt`), and instrumentation suites.
  2. Run Rust unit/integration/FFI tests (`cargo test --workspace`, UniFFI/JNI tests, `cargo-fuzz`, 16 KB ELF alignment).
  3. Execute physical/emulator device matrix (Android 12 + current, low/mid/high-end, tablets, ARM64/x86_64), pixel-diff golden raster checks, native `llama.cpp` tok/s, and battery consumption telemetry.

---

## PC-029 Production Distribution Status (2027-01-02)

- **Three Compliant Distribution Tracks Prepared (Zero Releases Published or Uploaded):**
  1. **Google Play Store** (`play`/`full`): `docs/release/PLAY_STORE_AND_PRIVACY.md` (store listing copy, permissions justification, Data Safety declaration draft, store graphics checklist).
  2. **F-Droid** (`foss`): `docs/release/FDROID_RECIPE.yml` (reproducible recipe draft targeting `io.github.dikshant363.pdfcraft` `0.18.0` / `versionCode: 1800`, pinned Rust `1.95`, `SOURCE_DATE_EPOCH`, `--remap-path-prefix`, zero `INTERNET` permission).
  3. **Open-Source GitHub Releases** (`github`/`foss`): `docs/release/PC-029_PRODUCTION_DISTRIBUTION.md` and `docs/release/RELEASE_CHECKLIST.md` (artifact verification, SHA-256 checksums, `v0.18.0` draft release notes, offline-first guarantee).
- **Verified Outputs & Secret Hygiene:**
  - `npm run build` (`tsc --noEmit && vite build`) → **0 errors (`6.96s`)**; all 12 `dist/` files checksummed (SHA-256) in `PC-029_PRODUCTION_DISTRIBUTION.md` (non-blocking Vite >500 kB chunk warning noted for future code-splitting).
  - Secret scan found zero keystores/private credentials (`*.jks`, `*.keystore`, `*.p12`, `*.pfx`, `*.pem`, `*.key`, `keystore.properties`, `local.properties`).
  - Hardened `.gitignore` to ignore `*.jks`, `*.keystore`, `*.p12`, `*.pfx`, `keystore.properties`, `local.properties`, `*.apk`, and `*.aab`.
  - `.github/workflows/` left untouched per `AGENTS.md` CI rules; zero releases published or uploaded.
- **Remaining Blockers on Authoritative Android / Rust Release CI Host (`NOT RUNNABLE` here):**
  1. `apps/pdfcraft-android/android/app/build.gradle.kts` and `AndroidManifest.xml` are not present in this companion workspace; apply the flavor matrix, signing config (env/CI secrets only), and `foss` permission omission (`INTERNET` excluded) in the full Android repo.
  2. Compile and sign `arm64-v8a` / `x86_64` native Rust libraries (NDK `29.0.14206865`, 16 KB ELF alignment check), build `.aab` / `.apk`, and verify F-Droid reproducibility from the tagged commit SHA.
  3. Clear release compliance items before publishing: `uniffi` `MPL-2.0` `deny.toml` exception, `rsa = "=0.10.0-rc.18"` review, `SEC-03` (`POST_NOTIFICATIONS` / manifest check), curated model SHA-256 pins, final Play Store screenshots/feature graphic, and explicit owner approval before any upload or publish action.

---

## PC-030 Complete Workstation Integration Status (2027-01-02)

- **All 19 Workstation Areas Integrated & Verified on Web Companion:** See `docs/release/PC-030_WORKSTATION_INTEGRATION_REPORT.md` for the full connected / partially connected / disconnected matrix.
- **Duplicates & Incompatibilities Resolved:**
  - Deleted unused `BottomNav.tsx`, `FilesView.tsx`, `SearchView.tsx` and removed unreachable `SettingsModal` mount from `App.tsx`.
  - Unified `SUPPORTED_OPEN_ACCEPT` across all 19 formats and routed `txt`, `csv`, `markdown`, and `html` safely into `ExtendedDocumentWorkspace` (zero HTML script execution).
  - Extracted `storeDocumentByRoute`, `storeExtendedDoc`, and `extractSearchableText` in `App.tsx`; fixed copy/sync/backup persistence paths, `handleShareDoc` MIME resolution, `docx` overwrite `pageCount`, and `inferFormatFromName` alias parity.
  - Added local-only `AppErrorBoundary` (`src/main.tsx`), fixed layered `Escape` handling in `App.tsx` (all overlays + `aiOpen` close before `activeDocId`), and added capture-phase `Escape` to `AiModelHubModal.tsx`.
  - Added shared `Assistant` toggle to `SharedWorkspaceBar` across PDF, DOCX, XLSX, PPTX, and Extended workspaces; added **Local AI Model Hub** link in `SettingsView` + accurate soft-delete copy; fixed `HomeView` Quick tools wrapping on `768×1024` tablets.
  - Fixed intermittent DER high-bit serial padding flake in `tests/securityAuditRegression.test.ts`.
- **Verification Results:** `bun test` → **218 pass, 0 fail, 1,066 assertions across 24 files** (`tests/workstationIntegration.test.ts` included); `compile_applet` → **Build succeeded**; `lint_applet` (`tsc --noEmit`) → **0 errors**; live Chromium verification → **0 errors/warnings**, layered `Escape` & Settings links & `768×1024` wrap & `390×844` bottom nav all confirmed.
- **Remaining Native Android / Rust Integration Items (`NOT RUNNABLE` here):** Wire staged Kotlin modules into the external `app/build.gradle.kts` / `AndroidManifest.xml` / Compose `NavHost`, compile/sign native Rust `.so` binaries (NDK `29.0.14206865`, 16 KB ELF alignment), run physical-device hardware checks (CameraX, StrongBox, SAF trees, WorkManager, Tesseract packs, native `llama.cpp`), and clear PC-029 release gates.

---

## PC-031 Final Product & Engineering Audit Status (2027-01-02)

- **Independent Audit Complete (6 Reports Written under `docs/audit/`):** `FINAL_PRODUCT_AUDIT.md`, `FINAL_TEST_REPORT.md`, `SECURITY_AND_PRIVACY_REPORT.md`, `RELEASE_READINESS.md`, `KNOWN_LIMITATIONS.md`, and `NEXT_VERSION_ROADMAP.md`.
- **Freshly Executed Verification (Web Companion):** `bun test` (**218 pass, 0 fail, 1,066 assertions across 24 files, `3.75s`**), `bun run build` (**0 TS errors, `dist/` `6.6M` freshly SHA-256 checksummed**), `bun audit` (**0 vulnerabilities / 179 packages**), `bun run tests/pc028PerformanceBench.ts` (50p PDF open `71.9 ms`, DOCX→PDF `43.43 ms`, XLSX→PDF `14.82 ms`, PPTX→PDF `11.46 ms`, RAG+guard `7.19 ms`), and live Chromium check (`599 ms` DCL / `605 ms` load, `29.75 MiB` heap, `externalHosts: []`, `0` errors/warnings, `h1=1`, `0` unlabeled buttons, `overflowX: false`).
- **Open Findings Recorded (No Unapproved Code Changes Made):** `0/11` curated AI model entries carry pinned `expectedSha256` digests; `modelPipeline.ts` lacks `redirect: 'manual'`; `capabilities.ts` declares `nativeEditing: 'full'` on text formats while `ExtendedDocumentWorkspace.tsx` is read-only preview/export; `ATTRIBUTION.toml` & `ATTRIBUTION.md` are absent at repo root; single JS bundle `3,021.64 kB` (`800.37 kB` gzip) needs code-splitting; 5 UI files exceed 1,750 lines (`App.tsx` `2,341`).
- **Release Verdict:** **NOT PRODUCTION-READY** for Play Store, F-Droid, or GitHub native Android releases (`crates/`, `app/build.gradle.kts`, `AndroidManifest.xml`, and native toolchains absent; **nothing published or pushed**).


