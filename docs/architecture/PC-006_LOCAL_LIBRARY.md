# PC-006: Complete Local Document Library

## Surfaces Delivered

### 1. Web Companion (`src/`) — Built, linted, unit-tested, and browser-verified
- **Pure domain engine (`src/library/localLibrary.ts`)**
  - Strict SAF URI validator (`validateDocumentSourceUri`) rejecting `/sdcard/...`, `/storage/...`, `file://`, Windows drive paths, and path traversal.
  - Legacy-compatible metadata normalization (`normalizeDocMeta`) for `favorites`, `starred` (pinned), `folder` (collection), `localFolder`, `tags`, `format`, `version`, `deletedAt`, `permissionState`, and `contentIndexedAt`.
  - Overwrite protection (`checkNameConflict`, `buildUniqueCopyName`, `sanitizeDocumentName`).
  - SAF permission revocation & recovery state transitions (`transitionPermissionState`, `canAccessDocumentBytes`).
  - Privacy-controlled local search indexer (`buildSearchIndexEntry`, `isExcludedFromContentIndex`, `purgeContentFromIndex`) with opt-in PDF text extraction (`extractPdfTexts` from `src/lib/pdfEngine.ts`), per-folder and per-collection exclusions, and one-click purge.
  - Large-library query, multi-facet filter (`All`, `Recent`, `Pinned`, `Favorites`, `Collections`, `Tags`, `Folders`, `Recently deleted`), format/date filtering, ranking, sorting, and incremental pagination (`paginateResults`).
  - Soft-delete (`moveDocsToTrash`), recovery (`restoreDocsFromTrash`), retention expiry sweep (`findExpiredTrashIds`), batch tag/move helpers, and capped activity audit log (`appendHistoryEvent`).
- **Persistence (`src/lib/storage.ts`)**
  - Persists library metadata, preferences (`collections`, `tags`, `localFolders`, `trashRetentionDays`, `searchPrivacy`), document history events, and quota-safe local search index snapshots.
- **Workspace UI (`src/components/DocumentsView.tsx`, `src/components/LibraryModals.tsx`, `src/App.tsx`)**
  - Full document workspace with expandable Format/Date/Scope filters, multi-select + batch actions (`Pin`, `Favorite`, `Add tag`, `Move`, `Combine`, `Move to trash`, `Restore`, `Delete permanently`), inline Collection/Tag/Folder creation, Document Inspector (`Rename`, `Duplicate`, `Move`, `Copy`, `Share` with download fallback, `Export`, `History`, `Edit`, `Compress`, `Download`, SAF re-grant banner), `MoveCopyRenameModal`, `DocumentHistoryModal`, `SearchPrivacyModal`, and `BatchMoveModal`.
  - All existing screens and modals (`HomeView`, `BottomNav`, `FilesView`, `SearchView`, `PdfViewer`, `ToolModals`, `OrganizeCropModals`, `SignatureModal`) are preserved.

### 2. Android SAF / Room Library Layer (`apps/pdfcraft-android/android/`) — Source complete, `NOT RUNNABLE` here
- `core/library/src/main/kotlin/io/github/dikshant363/pdfcraft/core/library/LocalDocumentLibrary.kt`: SAF `takePersistableUriPermission` wrapper, `SafUriValidator`, permission revocation & recovery flow, overwrite-safe conflict resolver, soft-delete trash with 30-day retention sweep, privacy-gated search index, and `ACTION_OPEN_DOCUMENT` / `ACTION_OPEN_DOCUMENT_TREE` intent builders.
- `core/library/src/test/kotlin/io/github/dikshant363/pdfcraft/core/library/LocalDocumentLibraryTest.kt`: JUnit tests for URI safety, revocation/recovery, overwrite protection, trash recovery, and privacy-controlled indexing.

## Verification Status (Verified 2026-12-31)
- `compile_applet` (`vite build`): **PASS** (`Build succeeded - the applet is compiled`).
- `lint_applet` (`tsc --noEmit`): **PASS**.
- `bun test tests/localLibrary.test.ts tests/documentAdapters.test.ts`: **21 pass, 0 fail**.
- `npx --yes tsx --test tests/localLibrary.test.ts`: **7 pass, 0 fail**.
- Playwright browser check (`390x844` mobile Documents view, `.playwright-cli/pc006-verify-mobile-r2.png`): **PASS** (0 errors, 0 warnings; untruncated `Documents` header, visible `Select` control in toolbar).
- Android Gradle / JUnit (`LocalDocumentLibraryTest`) & Rust builds: `NOT RUNNABLE` in this Node.js/Bun environment (no JDK / Android SDK / Gradle / `cargo`).
- Full 14-point audit, fixes (URI `%2e%2e`/`\` hardening, multi-file import collision snapshot, share permission guard + MIME mapping, batch history events, opt-out index purge, Kotlin first-copy naming parity, mobile `Select`/Trash actions & header layout), and risks are recorded in `docs/audit/PC-006_VERIFICATION_REPORT.md`.
