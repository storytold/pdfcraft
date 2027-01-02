# PC-025 Milestone Verification Report — Local Backup & Recovery

**Date:** 2027-01-02  
**Scope:** PC-025 (User-Managed Local Backup & Recovery) — Web Companion + Android Kotlin Policy Mirror  
**Acceptance Verdict:** **Meets Web Companion Acceptance Criteria** (Android Gradle/SAF/Keystore & Rust targets are **`NOT RUNNABLE`** in this Linux container — missing `java`, `javac`, `gradle`, `adb`, `rustc`, `cargo`).

---

## 1. Verification Checklist (1–14)

| # | Check | Result | Evidence |
| :- | :--- | :--- | :--- |
| 1 | Inspect all changed files | **PASS** | Inspected `backupTypes.ts`, `backupCodec.ts`, `backupStorageBridge.ts`, `BackupRecoveryModal.tsx`, `App.tsx`, `ToolsView.tsx`, `SettingsView.tsx`, `BackupRecoveryPolicy.kt`, `BackupRecoveryPolicyTest.kt`, and `tests/backupAndRecovery.test.ts`. |
| 2 | Match approved requirements | **PASS** | User-selected SAF/vault destination, documents + metadata + settings + opt-in model metadata + explicit opt-in model files, AES-256-GCM/PBKDF2-SHA256, integrity checks, version chaining, restore preview, selective restore, non-destructive conflict resolution, interrupted-op recovery journal, zero PdfCraft cloud. |
| 3 | Build Android application | **NOT RUNNABLE** | `java`, `javac`, `gradle`, and `adb` are unavailable in this container. Kotlin policy mirror reviewed statically for API 31+ safety. |
| 4 | Build relevant Rust targets | **NOT RUNNABLE** | `rustc` and `cargo` are unavailable in this container. |
| 5 | Run unit tests | **PASS** | `bun test`: **177 pass, 0 fail, 741 `expect()` calls** across **20 files** (`5.84s`), including 6 PC-025 suites in `tests/backupAndRecovery.test.ts`. |
| 6 | Run integration / instrumentation tests | **PASS (Web) / NOT RUNNABLE (Android)** | Live Chromium offline backup/restore/conflict/journal/responsive tests passed via `playwright-cli`; Android JUnit instrumentation cannot run here. |
| 7 | Check dependency & license changes | **PASS** | Zero new npm dependencies added (`package.json` unchanged). `bun audit`: **0 vulnerabilities (checked 179 packages)**. |
| 8 | Check security implications | **PASS (Hardened)** | Static grep across `src/backup/` and `BackupRecoveryModal.tsx` returned zero matches for `fetch(`, `XMLHttpRequest`, `WebSocket`, `dangerouslySetInnerHTML`, `window.open`, `window.alert`, `eval(`, `new Function`, `innerHTML`, or `http(s)://`. Fixed 6 hardening & correctness defects detailed below. |
| 9 | Check Android 12 (API 31+) compatibility | **PASS (Static Policy)** | `BackupRecoveryPolicy.kt` uses pure Kotlin stdlib only, models `GRANTED`/`REVOKED`/`NEEDS_REGRANT`/`UNAVAILABLE` SAF states, blocks traversal/control chars/secret extensions, and mirrors `isValidModelStorageKey` + `canRestoreModelFile`. |
| 10 | Check offline operation | **PASS** | Verified with Chromium `setOffline(true)`: encrypted `v1` backup creation, wrong-password rejection, decryption, integrity preview, non-destructive restore (`keep-both`), and recovery journal all succeeded with `externalReqs: []`. *Note:* dev-server lazy `pdf.worker.mjs` logs 1 `ERR_INTERNET_DISCONNECTED` when opening a newly restored PDF while offline in Vite dev mode. |
| 11 | Check phone & tablet behavior | **PASS** | Verified `1440×900` (desktop), `768×1024` (tablet), and `390×844` (phone): `overflow: false`, `dialogOverflow: false`, `tabClip: 0`, `closedOnEsc: true`. |
| 12 | Identify regressions | **PASS** | No regressions in PC-001 through PC-024 (`177/177` tests pass). |
| 13 | Fix confirmed issues | **PASS** | All 7 confirmed defects discovered during verification were fixed (Section 3). |
| 14 | Rerun failed/affected tests | **PASS** | Re-ran `compile_applet`, `lint_applet` (`tsc --noEmit`), `bun test` (`177/177`), and live Chromium verification after all fixes. |

---

## 2. Files Changed / Verified

- `src/backup/backupTypes.ts` (added manifest-bound hash fields for metadata, settings, and model metadata)
- `src/backup/backupCodec.ts` (hardened verification, JSON sanitization, model storage-key traversal guard, model-file SHA-256 & overwrite guards, safe per-item JSON parsing)
- `src/backup/backupStorageBridge.ts` (inspected; IndexedDB vault & write-ahead journal)
- `src/components/BackupRecoveryModal.tsx` (evicted pruned vault archive blobs, cleared ephemeral passphrases on close, added abort checks in load loops)
- `src/App.tsx` (routed extended non-PDF restored files safely via `resolveWorkspaceRoute`; implemented non-destructive `docsMeta` merge for tags, folders, starred, and favorite)
- `src/components/ToolsView.tsx` & `src/components/SettingsView.tsx` (verified entry cards)
- `apps/pdfcraft-android/android/feature/backup/BackupRecoveryPolicy.kt` (added `isValidModelStorageKey` and `canRestoreModelFile`)
- `apps/pdfcraft-android/android/feature/backup/BackupRecoveryPolicyTest.kt` (added JUnit coverage for storage-key traversal and model-file overwrite confirmation)
- `tests/backupAndRecovery.test.ts` (added regression test suite #6)
- `docs/backup/PC-025_BACKUP_AND_RECOVERY.md`, `docs/audit/FEATURE_MATRIX.md` (§25), `docs/roadmap/IMPLEMENTATION_BACKLOG.md`

---

## 3. Defects Found & Fixed During Verification

1. **Unbound metadata/settings/model-metadata hashes when `checksums.json` is stripped or malformed (`backupTypes.ts`, `backupCodec.ts`):** Added `docsMetaSha256`, `historySha256`, `searchIndexSha256`, `settingsSha256`, and `modelsMetaSha256` directly to `BackupManifest` and verified them (plus annotation hashes) even when `checksums.json` is missing or invalid. Entries lacking a hash when `checksums.json` is absent are now flagged corrupted rather than restored unchecked.
2. **Orphaned IndexedDB archive blobs after version pruning (`BackupRecoveryModal.tsx`):** When `versions.length > maxVersionsRetained`, evicted version IDs are now deleted via `deleteLocalBackupArchive()`.
3. **Model-file restore missing path-traversal, extension, SHA-256, and overwrite-confirmation checks (`backupCodec.ts`, `BackupRecoveryPolicy.kt`):** Added `isValidModelStorageKey` (`models/` prefix, no `..`/slashes/control chars), enforced `isBlockedFromBackup`/`isAllowedModelFileExt`, re-verified SHA-256 before `saveModelFile`, and required `explicitOverwriteConfirmed === true` for `replace`.
4. **Restored `docsMeta` silently dropped (`App.tsx`):** Updated `onMergeLibraryMetadata` to merge document tags (union), `starred`/`favorite` flags, and `localFolder` non-destructively alongside `history` and `searchIndex`, and merge incoming folders/tags into `prefs`.
5. **Prototype-pollution & malformed JSON safety (`backupCodec.ts`):** Added `sanitizeJsonObject` to strip `__proto__`, `constructor`, and `prototype` keys from parsed JSON (`docsMeta`, `history`, `searchIndex`, `preferences`, model metadata), and wrapped per-item `JSON.parse` calls in `try/catch` so malformed JSON fails only that item instead of aborting the entire restore.
6. **Extended non-PDF restore routing (`App.tsx`):** Routed restored files via `resolveWorkspaceRoute` so extended formats (`.rtf`, `.odt`, `.ods`, `.odp`, `.epub`, `.xml`, `.json`, `.tsv`) are stored safely as extended documents instead of being passed to `storeNewPdf`.
7. **Ephemeral passphrase cleanup & load-loop abort checks (`BackupRecoveryModal.tsx`):** Cleared `password`, `confirmPassword`, `restorePassword`, and transient alert messages whenever the modal closes; checked `ctrl.signal.aborted` during `loadDocBytes` and model-loading loops.

---

## 4. Exact Tests Executed & Results

- `compile_applet`: **PASS** (`Build succeeded - the applet is compiled`)
- `lint_applet`: **PASS** (`tsc --noEmit`, 0 errors)
- `bun audit`: **PASS** (`No vulnerabilities found (checked 179 packages)`)
- `bun test`: **PASS** — **`177 pass, 0 fail, 741 expect() calls`** across **`20` files** (`5.84s`)
  - `tests/backupAndRecovery.test.ts`: **6/6 pass** (round-trip encrypted backup, AAD/ciphertext/KDF tampering, single-entry partial corruption & healthy restore, non-destructive conflict handling, SAF permissions/blocklist/traversal/cancel recovery/versioning, manifest-bound hash fallback + prototype stripping + model-file/settings guard regression).
- Live Chromium Verification (`playwright-cli`, offline + responsive):
  - Offline encrypted `v1` creation: **PASS**
  - Wrong-password rejection: **PASS** (`wrongPwRejected: true`)
  - Correct-password decryption & integrity banner: **PASS** (`integrityVerified: true`)
  - `keep-both` safe default & `replace` confirmation checkbox gated on selection: **PASS** (`beforeReplace: false`, `afterReplace: true`)
  - Non-destructive selective restore (`Restored 1 doc(s), metadata.`, original preserved, `(copy)` created): **PASS**
  - Recovery journal records completed operation: **PASS** (`hasCompletedJournal: true`)
  - Viewports `1440×900`, `768×1024`, `390×844`: `overflow: false`, `dialogOverflow: false`, `tabClip: 0`
  - Escape dismissal: **PASS** (`closedOnEsc: true`)
  - Final modal check: `pageErrors: []`, `consoleErrors: []`, `externalReqs: []`

---

## 5. Known Limitations, Unresolved Issues & Risks

- **Android & Rust CI gap (Unresolved in this container):** `BackupRecoveryPolicyTest.kt`, real Android 12+ `ACTION_OPEN_DOCUMENT_TREE` / `takePersistableUriPermission` streaming I/O, `android:allowBackup="false"` manifest rules, and Rust targets must be built and verified on an Android/Rust CI host and physical devices.
- **Browser storage ceiling:** Web IndexedDB vault enforces safe bounds (512 MiB codec / 256 MiB model blob). Multi-GB AI model backups require native Android `ContentResolver` streaming.
- **Vite dev-mode cold-offline PDF worker:** When Chromium goes offline *before* a newly opened PDF lazily loads `pdfjs-dist/build/pdf.worker.mjs?import` from Vite dev server, one `ERR_INTERNET_DISCONNECTED` console error occurs in the viewer (backup creation/decryption/restore itself works fully offline). Pre-caching the worker or a production Service Worker removes this in offline Web builds.
- **Low-risk follow-up:** `BackupRecoveryModal.tsx` still displays `errorMsg` at the top of the scroll area; showing inline validation feedback near bottom action buttons would improve long-scroll ergonomics on phones.
