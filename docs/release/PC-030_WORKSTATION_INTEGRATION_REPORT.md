# PC-030: PdfCraft Complete Workstation Integration Report

**Date:** 2027-01-02  
**Scope:** End-to-end integration review of all 19 PdfCraft workstation subsystems across the verified Web/TypeScript Companion (`src/`) and the staged Android/Kotlin policy modules (`apps/pdfcraft-android/android/`).  
**Environment Boundary:** `cargo`, `rustc`, `java`, `javac`, `gradle`, `adb`, and `kotlinc` are unavailable in this container, and the authoritative Android Gradle app project (`app/build.gradle.kts`, `AndroidManifest.xml`, `MainActivity.kt` / Compose NavHost) resides outside this companion repository. Nothing disconnected or uncompilable is marked as passed.

---

## 1. Executive Summary

- **Web Companion Integration Status:** All **19** required areas are wired into a coherent, local-only single-shell workstation (`App.tsx` + `NavigationRail` / `PhoneBottomNav` + `SharedWorkspaceBar` + `AppErrorBoundary`) with unified format detection, non-destructive saving defaults, shared error recovery, layered `Escape` dismissal, and opt-in-only networking.
- **Android / Native Integration Status:** Kotlin policy mirrors and core modules exist under `apps/pdfcraft-android/android/` (21 unit test files + Compose design system & experience screens), but **are not compiled or linked to an Android `MainActivity` / `app/build.gradle.kts` / Rust `.so` in this workspace** — they are honestly classified below as **Partially Connected (Staged)** or **Disconnected (External Repo Required)**.
- **Full Regression Suite (Web Companion):**
  - `bun test` → **218 pass, 0 fail, 1,066 `expect()` calls** across **24 test files** (`3.52s`), including new `tests/workstationIntegration.test.ts`.
  - `compile_applet` (Vite prod build) → **Build succeeded**.
  - `lint_applet` (`tsc --noEmit`) → **0 errors**.
  - Live Chromium verification (`playwright-cli`) → **0 console errors, 0 warnings**, layered `Escape` confirmed, `Settings` links to Model Hub / Sync / Backup confirmed, tablet `768×1024` Quick tools wrap confirmed (`tabletOverflow: false`, `Protect` fully visible), phone `390×844` bottom navigation confirmed (`phoneOverflow: false`).

---

## 2. Module-by-Module Integration Status (All 19 Areas)

| # | Module / Area | Web Companion Status | Android / Rust Status | Notes & Evidence |
| :- | :--- | :--- | :--- | :--- |
| 1 | **App Architecture** | **Connected** | **Partially Connected (Staged)** | Web: `main.tsx` (`AppErrorBoundary`), `App.tsx`, `NavigationRail` / `PhoneBottomNav`, `SharedWorkspaceBar`, unified `src/document/` router & queue. Android: `:core:*` modules staged; `app/build.gradle.kts` & `MainActivity.kt` live in external repo. |
| 2 | **Document Library** | **Connected** | **Partially Connected (Staged)** | Web: `DocumentsView.tsx`, `localLibrary.ts`, IndexedDB storage, collections, tags, folders, Recently Deleted, search privacy index, history, batch ops, permission state guards. Android: `LocalDocumentLibrary.kt` + `PdfCraftDatabase.kt` staged (`NOT RUNNABLE`). |
| 3 | **PDF Reader** | **Connected** | **Partially Connected (Staged)** | Web: `PdfViewer.tsx`, `PdfPageFrame.tsx`, `ReaderSidePanel.tsx`, `ReaderDialogs.tsx`, outline, bookmarks, search, night mode, continuous scroll, read aloud, password unlock, safe link dialog. Android: `PdfReaderState.kt` staged. |
| 4 | **PDF Editor** | **Connected** | **Partially Connected (Staged)** | Web: `PdfEditWorkspace.tsx`, `EditWorkspaceObjectsCanvas.tsx`, `OrganizeCropModals.tsx` (organize/rotate/crop/edit copy or validated overwrite). Android: `PdfEditTransaction.kt` staged. |
| 5 | **PDF Annotations** | **Connected** | **Partially Connected (Staged)** | Web: ink, highlight/underline/strike/squiggly, comments, text, shapes, attachments, audio notes, `AnnotationInspector.tsx`, undo/redo, persistence via `saveDocAnnotations`. Android: policy mirror staged. |
| 6 | **Forms & Signatures** | **Connected** | **Partially Connected (Staged)** | Web: `FormsPanel.tsx`, `SignatureModal.tsx`, `SecurityAndSignaturesPanel.tsx`, `acroFormModel.ts`, `safeScriptSandbox.ts`, `pdfSignatureCore.ts` (PAdES-B-B). Android: `FormSandboxPolicy.kt` staged; hardware StrongBox signing pending on device. |
| 7 | **DOCX Editor** | **Connected** | **Partially Connected (Staged)** | Web: `DocxEditorWorkspace.tsx`, `docxCodec.ts`, `docxModel.ts`, copy/overwrite (now refreshes `pageCount`), PDF export, search indexing. Android: `DocxEditorPolicy.kt` staged. |
| 8 | **XLSX Editor** | **Connected** | **Partially Connected (Staged)** | Web: `XlsxEditorWorkspace.tsx`, `XlsxChartPanel.tsx`, `xlsxCodec.ts`, `formulaEngine.ts`, CSV/PDF export, copy/overwrite. Android: `XlsxEditorPolicy.kt` staged. |
| 9 | **PPTX Editor** | **Connected** | **Partially Connected (Staged)** | Web: `PptxEditorWorkspace.tsx`, `PptxSlideCanvas.tsx`, `pptxCodec.ts`, `pptxPdfExport.ts`, copy/overwrite. Android: `PptxEditorPolicy.kt` staged. |
| 10 | **Universal Conversion** | **Connected** | **Partially Connected (Staged)** | Web: `UniversalConverterModal.tsx`, `SharedWorkspaceBar` background jobs, `ConversionJobsDrawer`, `sharedConversionQueue`, all 19 formats routed cleanly (including `txt`/`csv`/`markdown`/`html` safe inert preview). Android: `ConversionPipelinePolicy.kt` staged. |
| 11 | **Scanner** | **Connected** | **Partially Connected (Staged)** | Web: `DocumentScannerWorkspace.tsx`, `imageProcessing.ts`, `canvasBridge.ts`, saves PDF into library. Android: `DocumentScannerPolicy.kt` staged; real CameraX hardware capture pending on device. |
| 12 | **OCR** | **Connected** | **Partially Connected (Staged)** | Web: `OcrWorkspace.tsx`, `ocrEngine.ts`, `ocrBrowserBridge.ts`, searchable PDF export. Android: `OfflineOcrPolicy.kt` staged; native Tesseract packs pending on device. |
| 13 | **Offline AI** | **Connected** | **Partially Connected (Staged)** | Web: `OfflineAiPanel.tsx`, `assistantEngine.ts`, `promptGuard.ts`, `localRag.ts`, now toggled from `SharedWorkspaceBar` across **all** document workspaces (PDF, DOCX, XLSX, PPTX, Extended) and mobile/tablet. Android: `OfflineAssistantPolicy.kt` staged; native `llama.cpp` inference pending on host. |
| 14 | **Model Manager** | **Connected** | **Partially Connected (Staged)** | Web: `AiModelHubModal.tsx` (now linked from **Tools**, **OfflineAiPanel**, and **Settings**, with capture-phase `Escape`), `modelCatalog.ts`, `modelPipeline.ts`, `ggufValidator.ts`. `networkDiscoveryEnabled: false` by default. Android: `AiModelManagerPolicy.kt` staged. |
| 15 | **Sync Providers** | **Connected** | **Partially Connected (Staged)** | Web: `SyncManagerModal.tsx`, `syncEngine.ts`, `syncProviders.ts`, `syncSecurity.ts`. Default `enabled: false`, `uploadAuthorized: false`, `providerId: 'local-folder'`. Unified save routing & re-indexing on incoming synced files. Android: `SyncEnginePolicy.kt` staged. |
| 16 | **Backup & Recovery** | **Connected** | **Partially Connected (Staged)** | Web: `BackupRecoveryModal.tsx`, `backupCodec.ts`, `backupStorageBridge.ts` (`.pcbak` encrypted archive, SHA-256 verification, selective restore, zero silent overwrite, unified `storeDocumentByRoute`). Android: `BackupRecoveryPolicy.kt` staged. |
| 17 | **Professional Tools** | **Connected** | **Partially Connected (Staged)** | Web: `ProfessionalToolkitModal.tsx`, `proToolsEngine.ts` (16 tools including verified irreversible redaction, metadata cleanup, honest PDF/A-2b audit, accessibility audit, batch rename, watermark, page numbering, handoffs to combine/compress/convert/compare/backup/OCR). Android: `ProToolkitPolicy.kt` staged. |
| 18 | **Security** | **Connected** | **Partially Connected (Staged)** | Web: `pdfCryptoCore.ts` (`.pcvault`), `pdfSignatureCore.ts`, `digitalIdStore.ts`, `securityStorage.ts` (IndexedDB only, zero private keys in `localStorage`), `AppErrorBoundary`, PC-027 SSRF/XXE/DRM/prompt-guard hardening. Android: `SecurityPrimitives.kt` & `PdfSecurityKeystorePolicy.kt` staged. |
| 19 | **Settings** | **Connected** | **Partially Connected (Staged)** | Web: `SettingsView.tsx` (theme, author, reading prefs, local storage, accurate soft-delete copy, keyboard shortcuts, privacy statement, plus direct links to **Model Hub**, **Sync**, and **Backup**). Duplicate dead `SettingsModal` mount removed from `App.tsx`. Android: screen spec staged in `PdfCraftExperienceScreens.kt`. |
| — | **Authoritative Android App Shell & Rust JNI Binaries** | N/A | **Disconnected (External Repo)** | `app/build.gradle.kts`, `AndroidManifest.xml`, `MainActivity.kt`, Compose `NavHost`, `cargo`/NDK `.so` builds, and Play/F-Droid/GitHub signed binaries live outside this companion container and must be assembled and tested on the Android/Rust host. |

---

## 3. Interface Incompatibilities & Duplicates Resolved in PC-030

1. **Removed duplicate/orphaned legacy components:**
   - Deleted unused `src/components/BottomNav.tsx` (superseded by `PhoneBottomNav` in `AppShellNav.tsx`).
   - Deleted unused `src/components/FilesView.tsx` (superseded by `DocumentsView.tsx`).
   - Deleted unused `src/components/SearchView.tsx` (superseded by inline search & privacy index in `DocumentsView.tsx`).
   - Removed unreachable `settingsOpen` state and `<SettingsModal>` mount in `src/App.tsx` (superseded by `SettingsView` tab).
2. **Unified document routing & file picker `accept` (all 19 formats):**
   - `App.tsx` now uses `SUPPORTED_OPEN_ACCEPT` from `src/document/workspaceRouter.ts` instead of a hardcoded 4-format list.
   - Expanded `SUPPORTED_OPEN_ACCEPT` and `getWorkspaceForFormat` to route `txt`, `csv`, `markdown`, and `html` safely to `ExtendedDocumentWorkspace` (inert read-only text preview, scripts disabled) instead of returning `'unsupported'` or falling through to `<PdfViewer>`.
   - Aligned `inferFormatFromName` (`src/library/localLibrary.ts`) aliases (`markdown`, `htm`, `tab`, `log`) with `inferFormatFromFileName` (`src/document/workspaceRouter.ts`).
3. **Unified persistence, MIME resolution, & search extraction:**
   - Added `storeExtendedDoc` and `storeDocumentByRoute` in `src/App.tsx` and reused them across `importFiles`, `MoveCopyRenameModal` copy (previously always called `storeNewPdf`), `SyncManagerModal.onSaveSyncedFile` (previously used naive extension checks and skipped version bump/re-indexing), and `BackupRecoveryModal.onSaveRestoredDocument`.
   - Replaced hardcoded 5-MIME ternary in `handleShareDoc` with `getMimeTypeForFormat(resolveWorkspaceRoute(bytes, doc.name).format)`.
   - Extracted shared `extractSearchableText(fmt, bytes)` used by both `indexDocumentContentIfAllowed` and `handleRebuildSearchIndex` (now also indexes `txt`, `csv`, `markdown`, `html`, `tsv`, `xml`, `json`).
   - Fixed `handleOverwriteOffice` to also recalculate `pageCount` when saving a `docx` document.
4. **Shared error recovery & consistent lifecycle / keyboard handling:**
   - Added local-only `/src/components/AppErrorBoundary.tsx` wrapping `<App />` in `/src/main.tsx` (zero external crash telemetry; preserves local storage).
   - Fixed `App.tsx` global `Escape` order so `modelHubOpen`, `syncManagerOpen`, `backupOpen`, `proToolkit.open`, `ocrState.open`, and `aiOpen` all close cleanly **before** `activeDocId`.
   - Added capture-phase `Escape` handler to `src/components/AiModelHubModal.tsx`.
5. **Cross-workspace AI Assistant & responsive phone/tablet navigation:**
   - Added a compact **Assistant** toggle button inside `SharedWorkspaceBar.tsx` and rendered `OfflineAiPanel` consistently beside **every** open document workspace (PDF, DOCX, XLSX, PPTX, Extended) on phone, tablet, and desktop.
   - Added **Local AI Model Hub** (`Manage models`) entry in `SettingsView.tsx` alongside Sync and Backup, and updated the "Clear local library" dialog copy to accurately state that documents move to Recently deleted.
   - Added `sm:flex-wrap sm:overflow-visible` to the Quick tools row in `HomeView.tsx` so the 7th card (`Protect`) wraps cleanly at `768×1024` instead of clipping.
6. **Eliminated intermittent crypto test flake:**
   - Fixed `tests/securityAuditRegression.test.ts` SignerInfo serial mutation check to account for optional ASN.1 DER leading `0x00` sign bytes on high-bit random serial numbers.

---

## 4. Local-Only & No-Cloud-Dependency Audit

- **Network call inventory in `src/`:** Only two modules invoke `fetchImpl` (both user-triggered, disabled by default, zero telemetry):
  1. `src/ai/modelPipeline.ts` — gated by `DEFAULT_AI_MODEL_STATE.networkDiscoveryEnabled === false`.
  2. `src/sync/syncProviders.ts` — gated by `createDefaultSyncPersistedState().config.enabled === false` and `uploadAuthorized === false` (`providerId: 'local-folder'`).
- **Privacy defaults verified:** `DEFAULT_SEARCH_PRIVACY.indexContent === false`. Zero analytics, zero crash reporting endpoints, zero hidden downloads, zero private keys in `localStorage`.
- **Live Chromium request check:** Zero external network requests during startup and workstation navigation.

---

## 5. Remaining Disconnected / Release-Blocking Items (Authoritative Android/Rust Host)

1. Wire all staged Kotlin modules (`:core:*`, `:feature:*`) into the full `apps/pdfcraft-android/android/app/build.gradle.kts`, `AndroidManifest.xml`, and `MainActivity.kt` Compose `NavHost`.
2. Build and sign native Rust libraries (`arm64-v8a`, `x86_64`, NDK `29.0.14206865`, 16 KB ELF alignment) and verify `cargo test --workspace` and `./gradlew testDebugUnitTest`.
3. Verify hardware-only integrations on physical Android 12+ devices: CameraX scanner capture, StrongBox/TEE keystore signing, SAF `ACTION_OPEN_DOCUMENT_TREE` persistent URIs, WorkManager scheduled sync/backup, Tesseract language packs, and native `llama.cpp` inference.
4. Complete PC-029 distribution gates (`uniffi` `MPL-2.0` `deny.toml` exception, `rsa` RC review, `SEC-03` manifest check, curated model SHA-256 pins, final store graphics, and explicit approval before publishing).
