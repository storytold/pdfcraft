# PdfCraft Multi-Agent Engineering Team Charter

**Owner:** Principal Architect  
**Status:** Active Governance Baseline (Design & Coordination Only — no product code changed)  
**Aligned With:** `AGENTS.md`, `docs/architecture/MODULE_DEPENDENCY_GRAPH.md`, `docs/architecture/API_INTERFACES.md`, `docs/architecture/IMPLEMENTATION_SEQUENCE.md`, `docs/architecture/DOCUMENT_ADAPTER_API.md`, `docs/roadmap/IMPLEMENTATION_BACKLOG.md`

---

## 1. Command Structure & Non-Negotiable Rules

### Principal Architect (Single Integration Authority)
The Principal Architect owns:
- All architecture decisions and ADRs (`docs/architecture/ARCHITECTURE_DECISIONS.md`).
- Shared contract freezes (`core:model`, `core:common`, `document:api`, `ai:api`, `sync:api`, `src/document/types.ts`, and UniFFI exported signatures in `apps/pdfcraft-android/src/lib.rs`).
- Cross-module wiring (`apps/pdfcraft-android/android/app/`, root `settings.gradle.kts`, `Cargo.toml`, `build-logic/`).
- Final code review, conflict resolution, and integration of every agent contribution.

### Hard Guardrails (Apply to Every Agent)
1. **No destructive or external release actions:** No agent may publish, push, tag, force-update, delete branches, drop files, or rewrite git history without explicit user approval.
2. **Preserve the Rust PDF engine:** Never rewrite `crates/*` PDF core crates. Extend via additive APIs, UniFFI wrappers, and new feature crates (`crates/office`, `crates/export/src/as_xlsx.rs`).
3. **Offline & privacy invariants:** Zero cloud AI, zero automatic model downloads, zero `INTERNET` permission in the `foss` F-Droid build (only opt-in `sync:webdav` may declare `INTERNET`).
4. **Asset & license compliance (`AGENTS.md §1–§2`):** Lucide icons and openly licensed assets only; never use Adobe assets/fonts/code; every new asset requires an `ATTRIBUTION.toml` entry and license file.
5. **Never-crash discipline (`AGENTS.md §4`):** Non-test Rust uses `Result` and `?`, zero `unsafe`, bounded input parsing, and `catch_unwind` at every FFI boundary.
6. **Exclusive ownership:** An agent may only edit files assigned to it below. Requests touching another agent's files or any frozen shared interface go through the Principal Architect first.
7. **Honest verification:** Never claim builds or runtime tests passed in an environment lacking the required toolchain (e.g., report Android/Rust checks as `NOT RUNNABLE` in Node.js/Bun-only sandboxes).

---

## 2. Pre-Parallel Coordination Checklist (Mandatory Gate)

Before **any** parallel work wave begins, the Principal Architect signs off on all five items:

1. **Shared interfaces agreed & frozen:** Contract signatures in `API_INTERFACES.md` (and TS mirror `src/document/types.ts`) bumped/locked with zero TBD breaking fields.
2. **Exclusive file/module ownership verified:** Every file in the wave maps to exactly **one** agent in Section 3 (zero dual-owner files).
3. **Acceptance criteria defined:** Concrete, testable pass/fail criteria (unit tests, integration tests, manifest assertions, security checks) recorded per task.
4. **Integration points specified:** Exact DI bindings, event/flow types, `AppResult<T>` error mappings, and `JobToken` cancellation hooks documented.
5. **Dependencies mapped:** Blocking upstream artifacts identified; downstream agents work against frozen interfaces/fakes until the upstream PR lands.

---

## 3. Specialized Engineering Agents & Exclusive Ownership

### Agent 1 — Android Architecture
- **Responsibilities:** Kotlin/Gradle multi-module architecture, Jetpack Compose & Material 3 Expressive (`core:designsystem`), Navigation, ViewModels, `AppViewModel.kt` decomposition, app lifecycle, adaptive phone/foldable/tablet `WindowSizeClass` layouts, Android 12 (`minSdk = 31`) through API 36 compatibility.
- **Exclusive Ownership:**
  - `apps/pdfcraft-android/android/core/designsystem/`
  - `apps/pdfcraft-android/android/feature/home/`
  - `apps/pdfcraft-android/android/feature/viewer/`
  - `apps/pdfcraft-android/android/feature/pages/`
  - `apps/pdfcraft-android/android/feature/annotate/`
  - `apps/pdfcraft-android/android/feature/forms/`
  - `apps/pdfcraft-android/android/feature/signing/`
  - `apps/pdfcraft-android/android/feature/export/`
  - `apps/pdfcraft-android/android/feature/settings/`
  - Web UI migration surface when approved: `src/App.tsx`, `src/components/` *(no direct edits to `src/document/` core)*
- **Shared Interfaces Consumed:** `core:model`, `core:common`, `document:api`, `ai:api`, `sync:api` (read-only).
- **Never:** Import UniFFI generated types (`io.github.dikshant363.pdfcraft.core.*`), construct raw `filesDir`/`cacheDir` `File` paths in features, hardcode format lists, or add cross-`feature:*` dependencies.
- **Acceptance Criteria:** `feature:*` DAG rules pass; `AppViewModel.kt` reduced to thin orchestrator; Material 3 Expressive + opt-in Dynamic Color works on API 31+; dual-pane tablet layout (`sw600dp`/`sw840dp`) verified; `POST_NOTIFICATIONS` + `ReadAloudService` error handling fixed.
- **Integration Points:** Connects feature screens to `DocumentSession`, `ConversionRegistry`, `OcrEngine`, `AiRuntime`, and `SyncCoordinator` through Principal-Architect-owned `:app` DI.
- **Backlog IDs:** `PC-002` (notification UX), `PC-004` (UI truthfulness), `PC-008`, `PC-009`, `PC-010`, `PC-011`, `PC-012`.

---

### Agent 2 — Rust PDF Engine
- **Responsibilities:** Existing Rust PDF workspace (rendering, parsing, editing, annotations, forms, signing, redaction, optimize, organize), UniFFI bridge (`MobileSession`), `catch_unwind` FFI hardening, `cancel_job` / `JobToken` cooperative cancellation, memory trimming, performance, and parser security.
- **Exclusive Ownership:**
  - `crates/engine/`, `crates/render/`, `crates/cos/`, `crates/annot/`, `crates/edit/`, `crates/content/`, `crates/create/`, `crates/forms/`, `crates/sign/`, `crates/crypt/`, `crates/js/`, `crates/ocr/`, `crates/redact/`, `crates/optimize/`, `crates/organize/`, `crates/compare/`, `crates/preflight/`, `crates/audit/`, `crates/measure/`, `crates/a11y/`, `crates/automation/`
  - `apps/pdfcraft-android/src/` (UniFFI bridge)
  - `apps/pdfcraft-android/bindgen/`
  - `apps/pdfcraft-android/android/core/bridge/`
  - `apps/pdfcraft-android/android/document/pdf/`
  - TS mirror PDF adapter: `src/document/adapters/pdfAdapter.ts`
- **Shared Interfaces:** Proposes additive UniFFI changes in `MobileSession` / `MobileError` (frozen by Principal Architect before Agent 1/3/5 consume them).
- **Never:** Rewrite the existing PDF engine, leave panicking shortcuts (`unwrap`/`expect`/`panic!`) in non-test code, introduce `unsafe`, or break `PdfDocumentAdapter` / `core:bridge` isolation.
- **Acceptance Criteria:** Every UniFFI export wrapped in `catch_unwind` returning `MobileError::InternalPanic`; `cancel_job(job_id)` aborts long operations safely; `readelf` verifies 16 KB `.so` page alignment; forced-panic regression tests pass; zero regressions on PDF open/render/edit/save.
- **Integration Points:** Exposes `Engine` / `PdfEngineBridge` to `document:pdf`, `document:convert`, and `ai:ocr`.
- **Backlog IDs:** `PC-005` (FFI panic + cancellation), `PC-006` (ABI/alignment engine side), `PC-012` (engine-to-UI exposure support).

---

### Agent 3 — Office Documents
- **Responsibilities:** Pure-Rust OOXML engine (`DOCX`, `XLSX`, `PPTX`), `PDF → XLSX` table writer, Office engine prototypes, native editing data models, safe container parsing (bounded ZIP/XML, zero macro execution, OLE encryption detection), and conversion fidelity + warning reporting.
- **Exclusive Ownership:**
  - `crates/export/src/as_xlsx.rs` *(new)*
  - `crates/office/` *(new)*
  - `apps/pdfcraft-android/android/document/office/`
  - `apps/pdfcraft-android/android/document/convert/`
  - `apps/pdfcraft-android/android/feature/office/`
  - TS mirror Office adapter: `src/document/adapters/officeAdapter.ts`
- **Shared Interfaces Consumed:** `document:api` (`DocumentAdapter`, `OfficeDocumentSession`, `ConversionRegistry`, `ConversionPipeline`), `core:bridge` (read-only).
- **Never:** Execute VBA/macros, inflate unbounded ZIP entries, fetch external XML/DTDs (XXE/SSRF), or advertise unimplemented Office editing/conversion as supported.
- **Acceptance Criteria:** `PDF → XLSX` produces valid round-tripped `.xlsx` files; `crates/office` passes ZIP-bomb, XXE, malformed-XML, and encrypted-OLE rejection tests; `ConversionWarning` accurately flags truncated/unsupported elements; `Office → PDF` conversion verified offline.
- **Integration Points:** Registers `OfficeDocumentAdapter` and `as_xlsx` target in `ConversionRegistry`; calls Agent 2's PDF creation writer for `Office → PDF` output.
- **Backlog IDs:** `PC-004` (honest capability flags), `PC-013`, `PC-014`, `PC-015`.

---

### Agent 4 — AI/ML
- **Responsibilities:** 100% offline inference, manual SAF model import (`ModelRepository`), SHA-256 + magic-header validation, license metadata registry, local embeddings & chunking (`ai:rag`), citation-grounded retrieval, and crash-isolated `:ai` process hosting `llama.cpp` (and optional `whisper.cpp`).
- **Exclusive Ownership:**
  - `apps/pdfcraft-android/android/ai/models/`
  - `apps/pdfcraft-android/android/ai/rag/`
  - `apps/pdfcraft-android/android/ai/runtime-llama/` (`android:process=":ai"`, AIDL `IAiInferenceService`)
  - `apps/pdfcraft-android/android/feature/ai/`
- **Shared Interfaces Consumed:** `ai:api` (`ModelRepository`, `AiRuntime`, `EmbeddingIndex`), `core:storage`, `core:database`, `core:security`, `document:api` (`DocumentKey`, plain text extraction).
- **Never:** Add cloud AI endpoints, auto-download models, run LLM inference in the main UI/PDF process, pass >1 MB prompts over raw Binder transactions (must use `ParcelFileDescriptor`), or treat untrusted PDF text as system instructions (prompt-injection framing required).
- **Acceptance Criteria:** Manual SAF import rejects corrupt/truncated/wrong-header files and verifies SHA-256; forced OOM kill of `:ai` leaves active PDF viewer intact; semantic search indexes incrementally by `DocumentKey` (SHA-256); thermal/RAM auto-unload verified; zero network calls.
- **Integration Points:** Supplies `ModelRepository` to Agent 5 (`ai:ocr`) for `.rten` model verification/import; consumes extracted text chunks from `document:api` (`Agent 1/2/3`).
- **Backlog IDs:** `PC-016`, `PC-017`, `PC-018`, `PC-019`.

---

### Agent 5 — Scanner and OCR
- **Responsibilities:** System camera capture (`IMAGE_CAPTURE` — no unnecessary `CAMERA` permission), image preprocessing/deskew, page queue, OCR orchestration (`OcrEngine`), language package handling (`.rten` detection/recognition via `ocrs`/`rten`), and searchable PDF text-layer generation.
- **Exclusive Ownership:**
  - `apps/pdfcraft-android/android/ai/ocr/`
  - `apps/pdfcraft-android/android/feature/scanner/`
  - TS mirror image adapter: `src/document/adapters/imageAdapter.ts`
- **Shared Interfaces Consumed:** `ai:api` (`OcrEngine`, `ModelRepository`), `core:bridge` (`ocr_*` cancellable calls), `document:api`.
- **Never:** Add mandatory `CAMERA` permission when system capture suffices, bundle unattributed/unlicensed models, auto-download language packs, or silently swallow missing-model states (must report `OcrAvailability.MissingModels`).
- **Acceptance Criteria:** Scan-to-searchable-PDF runs end-to-end offline; cancellation via `JobToken` interrupts multi-page OCR cleanly; missing `.rten` models trigger guided manual import via Agent 4's `ModelRepository`; JPG/PNG/WebP header checks prevent decompression bombs.
- **Integration Points:** Calls Agent 2's `ocr_recognize_cancellable` and `pdfcraft-create`; imports/validates OCR `.rten` models through Agent 4's `ModelRepository`.
- **Backlog IDs:** `PC-004` (OCR model availability), `PC-016` (OCR model category integration), searchable-PDF pipeline verification.

---

### Agent 6 — Storage and Sync
- **Responsibilities:** SAF (`content://`) & MediaStore handling, local app storage (`DocumentFiles`, `CacheCleaner`), Room/SQLite + DataStore schema/migrations (`core:database`), SHA-256 `DocumentKey` identity migration (replacing `SHA-1` thumbnail keys and URI-only bookmarks), encrypted backups, user-managed sync providers (`sync:saf` zero-`INTERNET` + optional flavor-gated `sync:webdav`), conflict-copy resolution, and `TempFileVault` / `PathGuard` / `LinkRouter` / Keystore primitives.
- **Exclusive Ownership:**
  - `apps/pdfcraft-android/android/core/security/`
  - `apps/pdfcraft-android/android/core/storage/`
  - `apps/pdfcraft-android/android/core/database/`
  - `apps/pdfcraft-android/android/sync/saf/`
  - `apps/pdfcraft-android/android/sync/webdav/` *(opt-in flavor; sole module allowed to declare `INTERNET`)*
  - `apps/pdfcraft-android/android/sync/engine/`
  - `apps/pdfcraft-android/android/feature/sync/`
  - TS mirror runtime & text persistence helpers: `src/document/runtime.ts`, `src/document/adapters/textAdapter.ts`
- **Shared Interfaces Consumed:** `sync:api` (`SyncProvider`, `SyncCoordinator`, `ConflictResolution`), `core:model`, `core:common`.
- **Never:** Silently overwrite concurrent edits, sync Digital IDs / `.p12`/`.pfx` / passwords / temp caches / AI models, leave decrypted print temp files behind after `PrintDocumentAdapter.onFinish()`, or allow `INTERNET` into `sync:saf` / `foss` manifests.
- **Acceptance Criteria:** `PathGuard` enforces canonical path + `File.separator`; `LinkRouter` allowlists `http`/`https`/`mailto`/`tel` only; `TempFileVault` scrubs decrypted print files on `onFinish()` and sweeps orphans on startup; Room migrations + one-shot JSON importer tested; concurrent-edit tests prove `KEEP_BOTH_CONFLICT_COPY` preserves both files; `foss` merged manifest contains zero `INTERNET` permission.
- **Integration Points:** Provides `DocumentSource`, `TempFileVault`, `PathGuard`, `LinkRouter`, and Room DAOs to Agents 1, 2, 3, 4, and 5; exposes `SyncCoordinator` to `:app` and `feature:sync`.
- **Backlog IDs:** `PC-002` (print leak, URI allowlist, path checks), `PC-006` (SHA-256 identity), `PC-007`, `PC-020`, `PC-021`.

---

### Agent 7 — QA and Security
- **Responsibilities:** Unit/integration/instrumentation test suites, regression testing, fuzzing (`cargo xtask fuzz`), security audits, `deny.toml` / SBOM / license compliance (`uniffi` MPL-2.0, `boa_engine` `Unlicense OR MIT`, asset attribution), manifest assertions (`foss` zero-`INTERNET`), performance & 16 KB `.so` alignment verification, and release readiness verification (`distribution:fdroid`, `distribution:play`).
- **Exclusive Ownership:**
  - `apps/pdfcraft-android/android/app/src/androidTest/` *(read/write test files only)*
  - `apps/pdfcraft-android/android/distribution/fdroid/`
  - `apps/pdfcraft-android/android/distribution/play/`
  - `deny.toml` *(subject to Principal Architect sign-off)*
  - `docs/audit/` *(verification, security, dependency, and release reports)*
  - TS test suite: `tests/`
- **Shared Interfaces Consumed:** Read-only access to all modules and contracts.
- **Never:** Modify production feature logic to silence failing tests, waive security findings, skip license verification, or trigger store publishing/git pushes.
- **Acceptance Criteria:** Full test matrix covers API 31 (`minSdk`), API 33, API 36 (`targetSdk`), phone + tablet; `cargo xtask deny` and `cargo xtask assets` pass; merged `foss` manifest asserts zero `INTERNET`; `readelf` verifies 16 KB alignment; reproducible F-Droid metadata and `SBOM.md` / `LICENCE_REPORT.md` match actual locked dependencies.
- **Integration Points:** Acts as mandatory **exit-gate sign-off** before the Principal Architect merges any wave into the integration branch.
- **Backlog IDs:** `PC-003` (policy/license/CI pinning), `PC-005` (verification matrix), Stage 7 release gates.

---

## 4. Shared Interfaces & Files Owned Strictly by Principal Architect

No engineering agent may edit these files unilaterally. Changes require a brief Interface Change Request (ICR) approved by the Principal Architect and broadcast to affected agents:

- `apps/pdfcraft-android/android/core/model/` (`PdfCraftError`, `AppResult`, `DocumentKey`, `DocumentFormat`, `DocumentCapability`)
- `apps/pdfcraft-android/android/core/common/` (`JobToken`, `JobProgress`, dispatchers)
- `apps/pdfcraft-android/android/document/api/` (`DocumentAdapter`, `DocumentSession`, `OfficeDocumentSession`, `ConversionRegistry`, `ConversionPipeline`)
- `apps/pdfcraft-android/android/ai/api/` (`OcrEngine`, `ModelRepository`, `AiRuntime`, `EmbeddingIndex`)
- `apps/pdfcraft-android/android/sync/api/` (`SyncProvider`, `SyncCoordinator`, `ConflictResolution`)
- `apps/pdfcraft-android/android/app/` (DI wiring, `MainActivity.kt`, `AndroidManifest.xml`), `build-logic/`, root `settings.gradle.kts`, `Cargo.toml`
- `src/document/types.ts`, `src/document/capabilities.ts`, `src/document/registry.ts`, `src/document/index.ts`, `src/document/bridges/webPdfBridge.ts`
- `docs/architecture/ARCHITECTURE_DECISIONS.md` & `docs/architecture/API_INTERFACES.md`

---

## 5. Parallel Execution Waves (Mapped to Implementation Sequence)

| Wave | Goal | Parallel Agents Active | Prerequisite / Interface Freeze | Exit Gate (Agent 7 + Architect) |
| :---: | :--- | :--- | :--- | :--- |
| **Wave 0** | Stage 0 stabilization (`PC-002`..`PC-004`) | Agent 6 (print leak, URI/path guards), Agent 1 (POST_NOTIFICATIONS, hide broken Office triggers), Agent 7 (`deny.toml`, licenses, CI pins) | Principal Architect approves error/permission contract | CI green on pinned Rust `1.95`; security/license P0s closed |
| **Wave 1** | Stage 1 core & FFI hardening (`PC-005`..`PC-007`) | Agent 2 (`catch_unwind`, `cancel_job`), Agent 6 (`core:security`, `core:storage`, `core:database`, `DocumentKey`), Agent 7 (FFI panic + Room tests) | Freeze `core:model`, `core:common`, `MobileError` | Forced-panic FFI test + Room migration tests + 16 KB `.so` check pass |
| **Wave 2** | Stage 2–3 modularization & M3 Expressive (`PC-008`..`PC-012`) | Agent 1 (`core:designsystem`, `feature:*` extraction, tablet UI), Agent 2 (`document:pdf`, engine-only tool bridges), Agent 5 (`feature:scanner`, `ai:ocr` wiring) | Freeze `document:api` | DAG arch tests pass; phone & tablet screenshots verified on API 31/36 |
| **Wave 3** | Stage 4–6 parallel subsystems (`PC-013`..`PC-021`) | Agent 3 (`as_xlsx.rs`, `crates/office`, `document:office`, `feature:office`), Agent 4 (`ai:models`, `ai:rag`, `ai:runtime-llama`), Agent 6 (`sync:saf`, opt-in `sync:webdav`, `sync:engine`) | Freeze `document:api`, `ai:api`, `sync:api` | ZIP-bomb/XXE tests; `:ai` OOM isolation test; conflict-copy sync tests; `foss` zero-`INTERNET` check |
| **Wave 4** | Stage 7 dual-store release prep | Agent 7 (`distribution:fdroid`, `distribution:play`, SBOM, `apksigner`), Principal Architect final integration | All Wave 0–3 gates signed off | Reproducible artifacts & user-approved release checklist |

---

## 6. Mandatory Agent Handoff Report Template

Every agent submits this exact 5-section report before the Principal Architect reviews or integrates its work:

```markdown
## Agent Handoff — [Agent # — Name] | Task: [PC-XXX]

1. **Changed Files**
   - Exact repo-relative paths (confirming every path is within exclusive ownership).

2. **Technical Decisions**
   - Key design choices, trade-offs, and any proposed ADR/ICR needed (do not edit frozen interfaces directly).

3. **Tests**
   - Exact commands executed, pass/fail counts, and any checks marked `NOT RUNNABLE` with reason (missing toolchain/device).

4. **Known Issues**
   - Unresolved defects, edge cases, platform limitations, or security/performance caveats.

5. **Integration Instructions**
   - Exact DI bindings, manifest entries, permissions, build-flag updates, or follow-up steps for the Principal Architect and downstream agents.
```

---

## 7. Conflict-Prevention & Escalation Protocol

1. **One file, one writer:** If two agents need changes in the same file, the non-owner files an integration note for the owner instead of editing it.
2. **Interface changes go through ICR:** If a task reveals a missing field or error code in a frozen contract, pause that interface edit, request an ICR from the Principal Architect, and bump the interface in one dedicated integration commit before dependents resume.
3. **Current TS workspace mapping:** While this sandbox runs Node.js/Bun/TypeScript without Android/Rust toolchains, the exact ownership rules apply to `src/document/` and `tests/`, and native Android/Rust tasks remain queued for a Rust/Gradle CI environment.
4. **No silent destructive ops:** Any request involving publishing, pushing, branch deletion, or deleting user data/history requires explicit user approval routed through the Principal Architect.
