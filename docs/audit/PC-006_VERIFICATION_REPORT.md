# PC-006 Milestone Verification Report — Complete Local Document Library

**Date:** 2026-12-31  
**Milestone Verified:** PC-006 (`Complete Local Document Library`)  
**Next Milestone Started:** **No** (stopped at verification gate as instructed)  
**Environment:** Linux container with Node.js `v22.24.0`, Bun `1.4.5`, npm/npx `10.9.9`, headless Chromium (`playwright-cli`). **No** `java`/`javac`/`gradle`/`rustc`/`cargo`/`adb`/`ANDROID_HOME`.

---

## Acceptance Verdict

**CONDITIONALLY MET — Web Companion Verified, Android/Rust Targets Pending CI**

- **Web companion (`src/`):** **PASS** — meets PC-006 local library requirements, compiles cleanly, passes `tsc --noEmit`, passes 21/21 unit tests (`bun test`) and 7/7 unit tests (`npx --yes tsx --test`), and passes mobile/desktop browser verification with 0 console errors and 0 warnings.
- **Android SAF / Room layer (`apps/pdfcraft-android/android/core/library/`):** **STATICALLY REVIEWED / NOT EXECUTABLE HERE** — source and JUnit test suite are aligned with the TypeScript engine after fixing URI validation and conflict-naming parity, but Gradle build, Kotlin compilation, JUnit execution, and Rust engine builds could not run in this container.

---

## 14-Point Verification Checklist

| # | Check | Result | Evidence / Notes |
| :- | :--- | :--- | :--- |
| 1 | Inspect all changed files | **PASS** | Reviewed `src/library/localLibrary.ts`, `src/types.ts`, `src/lib/storage.ts`, `src/components/LibraryModals.tsx`, `src/components/DocumentsView.tsx`, `src/App.tsx`, `tests/localLibrary.test.ts`, `LocalDocumentLibrary.kt`, and `LocalDocumentLibraryTest.kt`. |
| 2 | Implementation matches approved requirements | **PASS (Web) / Source Complete (Android)** | Recent, Pinned, Favorites, Collections, Tags, Local Folders, filename/metadata/opt-in content search, format & date filters, rename, duplicate, move, copy, share, export, soft-delete, recently deleted with retention sweep, multi-select, batch actions, history log, SAF URI enforcement, overwrite protection, permission revocation/recovery, and large-library pagination implemented. |
| 3 | Build Android application | **NOT RUNNABLE** | No JDK, Gradle wrapper runtime, or Android SDK installed in container. |
| 4 | Build relevant Rust targets | **NOT RUNNABLE** | No `rustc` or `cargo` toolchain installed in container. |
| 5 | Run relevant unit tests | **PASS (TS) / NOT RUNNABLE (JVM)** | `bun test tests/localLibrary.test.ts tests/documentAdapters.test.ts` (**21 pass, 0 fail**); `npx --yes tsx --test tests/localLibrary.test.ts` (**7 pass, 0 fail**). `LocalDocumentLibraryTest.kt` is `NOT RUNNABLE` here. |
| 6 | Integration & instrumentation tests | **PARTIAL (Browser Only)** | Headless Chromium verified live app routing, empty states, toolbar, mobile layout, zero console errors/warnings. Android instrumentation tests (`Pc005ExperienceUiTest`, SAF integration tests) are `NOT RUNNABLE` here. |
| 7 | Check dependency & license changes | **PASS** | Zero new packages added to `package.json` / `bun.lock`. No Adobe assets, no proprietary fonts, no non-open licenses introduced. |
| 8 | Check security implications | **PASS (After Fixes)** | Hardened both TS and Kotlin SAF URI validators against `%2e%2e` encoded traversal and `\` backslashes. Added revoked-permission guard on `handleShareDoc`. Toggling `indexContent` off now purges `contentIndexedAt` and logs `index_purged`. |
| 9 | Check Android 12 (API 31) compatibility | **PASS (Static)** | `LocalDocumentLibrary.kt` uses only `ACTION_OPEN_DOCUMENT`, `ACTION_OPEN_DOCUMENT_TREE`, `EXTRA_INITIAL_URI` (API 26+), `takePersistableUriPermission` / `releasePersistableUriPermission` (API 19+), and standard Kotlin stdlib. Zero API > 31 calls. |
| 10 | Check offline operation | **PASS** | Zero cloud/network calls, zero `INTERNET` permission added to Android files. Content indexing uses local `extractPdfTexts` and defaults to opt-in off. |
| 11 | Check phone & tablet behavior | **PASS (After Fixes)** | Fixed mobile `Select` button visibility and moved it into the mobile toolbar row (`sm:hidden`) so `Documents` title no longer truncates at `390x844`. Added inline `Restore` / `Delete` actions on `<lg` trashed list rows. |
| 12 | Identify regressions | **PASS** | Detected and fixed stale `docs` snapshot collision during multi-file import, missing history logging on batch ops, `contentIndexedAt` retention bug on opt-out, mobile `Select` visibility gap, and mobile header title truncation after moving `Select` into the header. |
| 13 | Fix confirmed issues | **PASS** | All 7 confirmed defects fixed across 5 code files + 2 test files (listed below). |
| 14 | Rerun failed/affected checks after final edit | **PASS** | `compile_applet`, `lint_applet` (`tsc --noEmit`), `bun test` (21/21), `npx --yes tsx --test` (7/7), `restart_dev_server`, and `playwright-cli` mobile capture (`.playwright-cli/pc006-verify-mobile-r2.png`) all passed after the last code edit. |

---

## Defects Found & Fixed During Verification

1. **SAF URI encoded traversal & backslash bypass (TS):** `src/library/localLibrary.ts` — hardened `validateDocumentSourceUri` to reject `%2e%2e` and `\`.
2. **Multi-file import stale collision snapshot:** `src/App.tsx` — tracked `workingDocs` across the multi-file import loop so simultaneous files with duplicate names resolve unique names accurately instead of colliding against stale React state.
3. **Share guard & MIME inference:** `src/App.tsx` — blocked `handleShareDoc` when `canAccessDocumentBytes` is false (revoked SAF permission) and inferred MIME type (`text/plain` vs `application/pdf`).
4. **Missing history log events on batch actions:** `src/App.tsx` — added `DocHistoryEvent` logging to `handleBatchTag`, `handleBatchPin`, `handleBatchFavorite`, and `BatchMoveModal` `onConfirm`.
5. **Opt-out content index cleanup:** `src/App.tsx` — toggling `indexContent` off in `SearchPrivacyModal` now calls `handlePurgeSearchIndex()` to clear `contentIndexedAt` and record `index_purged`.
6. **Android URI validator & first-copy naming parity:** `apps/pdfcraft-android/android/core/library/src/main/kotlin/io/github/dikshant363/pdfcraft/core/library/LocalDocumentLibrary.kt` — rejected `%2e%2e`, `\`, and Windows drive paths; aligned first-copy naming to `$base (copy)$ext` before `(copy 2)` (matching TS engine).
7. **Mobile multi-select, Trash controls, and header layout:** `src/components/DocumentsView.tsx` — exposed `Select` on `<sm` phones in the second toolbar row (keeping header `Documents` untruncated at `390x844`, verified visually via `.playwright-cli/pc006-verify-mobile-r2.png`) and added inline `Restore`/`Delete` buttons on `<lg` trashed list rows where the desktop inspector is hidden.

---

## Files Changed in This Verification Pass

- `src/library/localLibrary.ts`
- `src/App.tsx`
- `src/components/DocumentsView.tsx`
- `tests/localLibrary.test.ts` (added `%2e%2e` and `\` assertions)
- `apps/pdfcraft-android/android/core/library/src/main/kotlin/io/github/dikshant363/pdfcraft/core/library/LocalDocumentLibrary.kt`
- `apps/pdfcraft-android/android/core/library/src/test/kotlin/io/github/dikshant363/pdfcraft/core/library/LocalDocumentLibraryTest.kt` (updated first-copy expectation to `"Report (copy).pdf"` + added `%2e%2e`, `\`, and Windows drive path assertions)
- `docs/audit/PC-006_VERIFICATION_REPORT.md` (new)
- `docs/architecture/PC-006_LOCAL_LIBRARY.md` (updated)
- `docs/audit/FEATURE_MATRIX.md` (updated)
- `docs/roadmap/IMPLEMENTATION_BACKLOG.md` (updated)

---

## Tests Actually Executed

- `compile_applet` (`vite build`): **PASS** (`Build succeeded - the applet is compiled`).
- `lint_applet` (`tsc --noEmit`): **PASS** (`Linting completed successfully`).
- `bun test tests/localLibrary.test.ts tests/documentAdapters.test.ts`: **PASS** (`21 pass, 0 fail`).
- `npx --yes tsx --test tests/localLibrary.test.ts`: **PASS** (`7 pass, 0 fail`).
- `playwright-cli` browser check (`390x844` mobile Documents view, `.playwright-cli/pc006-verify-mobile-r2.png`): **PASS** (`Total messages: 3 (Errors: 0, Warnings: 0)`; header `Documents 0` untruncated, `Select` button visible and tappable).
- **Not executed (environment lacks toolchain):** Android Gradle build, Kotlin compilation, `LocalDocumentLibraryTest.kt`, `Pc005ExperienceUiTest.kt`, Rust `cargo` builds/tests, on-device SAF permission revocation/recovery testing.

---

## Unresolved Issues & Risks

1. **Android/Rust CI Execution Pending (High):** Neither `LocalDocumentLibrary.kt` nor `LocalDocumentLibraryTest.kt` has been compiled by `kotlinc`/Gradle yet; syntax or API signature issues could still surface on Android CI.
2. **Room/FTS5 Integration Pending (Medium):** `LocalDocumentLibrary.kt` currently models an in-memory contract/repository and must be wired to Room DAOs and an FTS5 virtual table before shipping large Android libraries (10k+ docs).
3. **Mobile Inspector Parity (Low–Medium):** On phones (`<1024px`), multi-select batch actions and inline Trash `Restore`/`Delete` are accessible, while full single-item metadata/tag/move/copy/history editing still lives primarily in the `>=1024px` inspector pane.
4. **Web Storage Quota & MIME Coverage (Low):** `localStorage` caps large content search indexes (handled via graceful fallback to filename/metadata tokens in `saveSearchIndex`). Web `handleShareDoc` falls back to download where `navigator.share` file sharing is unsupported and currently maps only `txt` vs `pdf` MIME types.
