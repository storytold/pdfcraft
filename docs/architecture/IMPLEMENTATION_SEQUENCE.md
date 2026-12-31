# PdfCraft Android — Target Architecture Implementation Sequence (PC-002)

Incremental, low-risk rollout preserving all existing working PDF features and the shared Rust PDF engine. Every milestone must pass Rust + Kotlin + emulator gates before the next begins.

---

## Stage 0 — Stabilize & Establish Truthful Baseline (No Module Moves Yet)
**Goal:** Close P0 security, license, CI, and broken-UI defects directly on `android-port`.
1. **Temp file & intent hardening:** `TempFileVault` deletion in `PrintDocumentAdapter.onFinish()`, startup `cacheDir` sweep, `LinkRouter` scheme allowlist (`http`/`https`/`mailto`/`tel`), `PathGuard` (`+ File.separator`) in `DocumentFiles.kt:37` and `DigitalIds.kt:60`.
2. **Notification compliance:** Add `POST_NOTIFICATIONS` manifest + runtime flow and surface `ReadAloudService` start errors.
3. **License & CI gates:** Add scoped `uniffi*` (`MPL-2.0`) exception to `deny.toml` + bundle MPL-2.0 notice; fix `boa_engine` (`Unlicense OR MIT`) & `ATTRIBUTION.toml` (`327`) reports; verify `ai.storyteller.pdfcraft.png` & `aws-lc-rs` (`prebuilt-nasm`) for F-Droid; pin Rust `1.95` & Action SHAs; re-enable `validateDistributionUrl=true`; run `cargo xtask deny` and linked-crate clippy.
4. **UI truthfulness:** Hide/disable broken `PDF → XLSX` and `Office → PDF` triggers until Stage 4. Restore/import SHA-256-verified OCR `.rten` models.
- **Exit Gate:** CI passes on pinned Rust `1.95` with API 31, API 33, API 36 emulator tests and 16 KB `.so` alignment verification.

## Stage 1 — Core Foundation & FFI Hardening
**Goal:** Introduce Gradle `core:*` modules and harden `apps/pdfcraft-android/src/` without altering user flows.
1. Wrap every UniFFI export (`execute`, `file_thumbnail`, `digital_id_info`) in `catch_unwind` and add `JobToken` cooperative cancellation.
2. Create `core:model`, `core:common`, `core:security`, `core:storage`, `core:database` (Room + DataStore + one-shot JSON importer from `RecentFiles`/`UserBookmarks`), and `core:bridge`.
3. Switch document identity from URI / `SHA-1` to **`SHA-256` `DocumentKey`**.
4. Fix Gradle `outputs.upToDateWhen { false }` caching defects and finalize `armeabi-v7a` release policy.
- **Exit Gate:** All existing 13 JVM unit tests + 4 instrumentation tests + new Room migration & FFI panic tests green; zero regressions in PDF open/edit/save.

## Stage 2 — Document Layer & `AppViewModel` Decomposition
**Goal:** Decouple monolithic `AppViewModel.kt` (2,834 LOC) and isolate UI from UniFFI.
1. Create `document:api`, `document:pdf`, and `document:convert` (`ConversionRegistry` + `ConversionPipeline`).
2. Extract `feature:*` modules progressively (`settings`, `scanner`, `signing`, `pages`, `annotate`, `forms`, `export`, `viewer`, `home`).
3. Keep `feature:*` strictly free of cross-feature dependencies and direct `File`/`core` UniFFI imports.
- **Exit Gate:** `AppViewModel` reduced to thin shell orchestrator; Gradle arch tests verify DAG rules and zero `INTERNET` permission in `foss` manifest.

## Stage 3 — Material 3 Expressive & Adaptive Tablet Experience
**Goal:** Deliver modern phone, foldable, and tablet workstation UX.
1. Upgrade `core:designsystem` with Material 3 Expressive tokens + opt-in dynamic color (API 31+).
2. Add `WindowSizeClass` navigation rail, docked inspector pane (outline/comments/properties/AI), and dual-page tablet spread.
3. Expand localizations reusing open-license desktop `crates/ui-egui/src/i18n/*.tsv` catalogs.
4. Surface engine-ready tools (`Compare`, safe permanent `Redact` UI, `Measure`, `Preflight`).
- **Exit Gate:** Verified tablet (`sw600dp`/`sw840dp`) and phone instrumentation screenshots/tests pass on API 31 and API 36.

## Stage 4 — Offline Office Integration (`as_xlsx.rs` + `crates/office`)
**Goal:** Make Office features real, fast, safe, and F-Droid compliant.
1. Add `crates/export/src/as_xlsx.rs` → enable **PDF → XLSX** in `ConversionRegistry`.
2. Build pure-Rust `crates/office` (`calamine`, `rust_xlsxwriter`, `docx-rs`, `quick-xml`, bounded ZIP/XML limits, zero macro execution).
3. Add `document:office` + `feature:office` for structured DOCX/XLSX/PPTX viewing, editing, and **Office → PDF** conversion.
4. *Optional follow-up:* Define companion plugin IPC slot if desktop-fidelity LibreOfficeKit editing is demanded later.
- **Exit Gate:** Round-trip tests, ZIP-bomb/XXE regression tests, and `ConversionWarning` banners verified.

## Stage 5 — Offline AI Subsystem & Manual Model Import
**Goal:** Ship 100% offline, crash-isolated AI capabilities without bloating core APK.
1. Build `ai:models` (manual SAF import, SHA-256 verification, safe-format header gate, `ModelRecord` DB, disk/RAM checks) + `feature:ai` settings/import UI.
2. Build `ai:rag` (`rten` compact embeddings + local binary vector index keyed by `DocumentKey` for offline semantic search).
3. Build `ai:runtime-llama` (`android:process=":ai"`, `llama.cpp` MIT `arm64-v8a` GGUF, AIDL + FD streaming, thermal/RAM auto-unload, prompt-injection framing, citation links).
4. *Optional follow-up:* `whisper.cpp` offline transcription for `VoiceRecorder` WAV comments.
- **Exit Gate:** `:ai` forced OOM kill test leaves open PDF viewer untouched; zero network traffic verified.

## Stage 6 — User-Managed Sync (`sync:saf` → Optional `sync:webdav`)
**Goal:** Cross-device sync with zero central server and zero forced cloud permissions.
1. Build `sync:api` + `sync:engine` (`WorkManager`, ETag/SHA diffing, conflict-copy preservation, hard-coded exclusion of Digital IDs/creds/cache/models).
2. Ship **`sync:saf`** (zero `INTERNET` permission) for Syncthing, Nextcloud app, and Cryptomator folders, plus `documentSha256`-keyed bookmark/reading-position sidecars.
3. Ship optional **`sync:webdav`** flavor/module (HTTPS-only default, `If-Match` concurrency, Keystore-encrypted app passwords).
- **Exit Gate:** Concurrent edit conflict tests prove zero silent overwrites; `foss` merged manifest confirms no `INTERNET` permission.

## Stage 7 — Dual-Store Release Pipeline
1. Finalize `distribution:fdroid` (reproducible unsigned APKs, F-Droid metadata, SBOM & licenses check) and `distribution:play` (AAB, signing secrets, optional `ArtProfile`).
2. Automate release artifacts (`SBOM.md`, `LICENCE_REPORT.md`, `CHECKSUMS.txt`, `apksigner verify`, `readelf` 16 KB check).
