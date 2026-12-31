# PC-009: PdfCraft PDF Editing Workspace Architecture & Verification

**Date:** 2026-12-31  
**Status:** Verified (Web Companion) / Uncompiled (`NOT RUNNABLE` Android Kotlin drop-in)  
**Zero new npm dependencies added** (uses existing `pdf-lib`, `pdfjs-dist`, `lucide-react`).

## 1. Modules & Responsibilities

| Module | Path | Responsibility |
| :--- | :--- | :--- |
| Pure Edit Domain Model | `src/editor/editModel.ts` | Immutable `EditWorkspaceState`, bounded undo/redo `EditHistoryStack` (30 steps), object rect clamping, page-plan operations (`move`/`duplicate`/`delete`/`rotate`) with object index remapping, template token expansion (`{page}`, `{total}`, `{date}`), strict `parsePageRanges`, `assertSaveTargetAllowed` overwrite guard, interrupted-session recovery journal (`pdfcraft_edit_recovery_v1`), and `TEXT_EDITING_DISCLOSURE`. |
| Pure PDF Edit Engine | `src/lib/pdfEditCore.ts` | Runtime-agnostic `pdf-lib` processor: `applyEditWorkspaceCore` (page reorder/duplicate/delete/rotate/blank, crop, watermark, header/footer, page numbers, added text, overlay replacement text-patch, PNG/JPEG image embed, metadata), `splitPdfByRangesCore`, `extractPdfPagesCore`, `readPdfMetadataCore`, `validateSavedPdfBytes`, and `executeTransactionalPdfSave`. Source bytes are never mutated. |
| Interactive Live Edit Preview | `src/components/EditWorkspaceObjectsCanvas.tsx` | Renders the actual PDF page via `pdf.js` (`clampCanvasDimensions` + `canvas.width = 0` teardown) with drag/drop positioning and corner-handle resizing for text, overlay text-patch, and image objects, plus live watermark, header/footer, page-number, and crop overlays. |
| Editing Workspace UI | `src/components/PdfEditWorkspace.tsx` | Full-screen Material 3 Expressive workspace with 5 tabs (`Objects`, `Pages`, `Watermark`, `Metadata`, `Split & Merge`), honest existing-text disclosure, Undo/Redo, recovery banner, and transactional Save modal (`Save a copy` default; `Overwrite original` requires explicit confirmation checkbox). |
| Android Drop-in Policy | `apps/pdfcraft-android/android/feature/editor/.../PdfEditTransaction.kt` | Transactional save policy enforcing overwrite confirmation, range parsing, post-save header/page-count validation, and recovery freshness. |
| Android Unit Tests | `apps/pdfcraft-android/android/feature/editor/.../PdfEditTransactionTest.kt` | JVM unit tests for overwrite blocking, range parsing, and output validation (`NOT RUNNABLE` in this container). |
| Edit-Save-Reopen Integrity Tests | `tests/pdfEditWorkspace.test.ts` | 7 unit & end-to-end `pdf-lib` round-trip integrity tests covering honest disclosure, overwrite guard, undo/redo bounds, range validation, object remapping, full edit-save-reopen (text + patch + PNG + page ops + crop + watermark + header/footer + page numbers + metadata), split/extract/merge + corrupt save rejection, and recovery journal. |

## 2. Safety & Fidelity Guarantees

- **Never Silently Overwrite Source:** `assertSaveTargetAllowed` (Web) and `PdfEditTransactionPolicy.resolveSaveTarget` (Android) throw unless `overwriteConfirmed === true`. The Save dialog defaults to **`Save a copy (recommended)`** and keeps the **`Overwrite & validate`** button disabled until the user checks explicit confirmation.
- **Transactional Save & Post-Save Validation:** Every save builds bytes from an immutable clone of the source, re-parses the saved output via `validateSavedPdfBytes` (checking `%PDF-` header within 1024 B, xref readability, and expected page count), and aborts before commit if validation fails.
- **Interrupted Operation Recovery:** Uncommitted edits are debounced into `localStorage` (`pdfcraft_edit_recovery_v1`, 7-day expiry, oversized images stripped to protect quota). Reopening the workspace presents explicit **Recover** / **Discard** actions.
- **Honest Text-Editing Scope:** Universal in-place reflow/rewriting of arbitrary embedded subset fonts, vector outlines, or scanned PDFs is explicitly disclosed as not guaranteed. Adding new text, placing opaque overlay replacement patches (`text_patch`), and editing metadata preserve original layout.

## 3. Defects Found & Fixed During Verification

1. **`tests/pdfEditWorkspace.test.ts` page-plan index trace:** Adjusted test deletion from index `3` to index `2` so the rotated page remained at index `2` for the reopened rotation check.
2. **Inspector race while PDF metadata loads:** Disabled object quick-add buttons (`disabled={loading || !!loadError}`) and added `data-ready` on the workspace dialog so clicks during initial `pdf.js` load can never be overwritten when initial history initializes.
3. **Mobile `390×844` chrome height:** Shortened the mobile header title to `Edit PDF` and clamped the honest disclosure bar to 2 lines below `sm:` (full text preserved at `sm:`+).

## 4. Verification Results

### Executed in This Container
- **`compile_applet`:** Passed (`Build succeeded - the applet is compiled`).
- **`lint_applet` (`tsc --noEmit`):** Passed with 0 errors.
- **`bun test` (all 5 suites):** **44 pass, 0 fail**.
- **`npx --yes tsx --test tests/pdfEditWorkspace.test.ts`:** **7 pass, 0 fail**.
- **Headless Chromium (`playwright-cli`):** Verified adding text block + cover/replace text patch, live watermark + page number preview, `Overwrite original` button disabled until explicit confirmation checkbox is checked, transactional **`Save copy`** returning **`Validated:`** toast, and `390×844` mobile layout (**0 console errors, 0 warnings**).
  - Captures stored under `.playwright-cli/`: `pc009-edit-workspace-desktop-v2.png`, `pc009-save-modal.png`, `pc009-edit-workspace-mobile-v2.png`.

### Not Runnable in This Container (Run on Android/Rust CI Host)
This Linux container has no `rustc`, `cargo`, `java`, `gradle`, or `adb`, and upstream `crates/*` is not checked out here.
```bash
./gradlew :feature:editor:testDebugUnitTest
```
