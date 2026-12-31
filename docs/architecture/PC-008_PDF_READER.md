# PC-008: PdfCraft PDF Reader Architecture & Verification

**Date:** 2026-12-31  
**Status:** Verified (Web Companion) / Uncompiled (`NOT RUNNABLE` Android Kotlin drop-in)  
**Zero new npm dependencies added** (uses existing `pdfjs-dist`, `pdf-lib`, `lucide-react`).

## 1. Scope & Modules

| Module | Path | Responsibility |
| :--- | :--- | :--- |
| Pure Reader Domain | `src/reader/readerModel.ts` | View-mode math (`continuous`, `single`, `two-page`), zoom/rotation/page clamping, reading progress, windowed virtualization (`±2` pages / `±1` low-memory), strict external link allowlist (`http:`, `https:`, `mailto:`, `tel:`), bookmarks CRUD, attachment MIME/size formatting, `localStorage` persistence (`pdfcraft_reader_state_v1`), `ThumbnailLruCache`. |
| Reader Dialogs | `src/components/ReaderDialogs.tsx` | `PasswordUnlockDialog` (never persists passwords) and `ExternalLinkDialog` (confirms allowed schemes, blocks `javascript:`, `file:`, `intent:`, `data:`, `content:`). |
| Reader Side Navigator | `src/components/ReaderSidePanel.tsx` | Docked/drawer panel with 4 tabs: **Pages** (lazy LRU thumbnails), **Outline** (nested PDF TOC), **Marks** (bookmarks CRUD), **Files** (embedded attachments download). |
| Per-Page Frame Renderer | `src/components/PdfPageFrame.tsx` | Windowed canvas rendering with `clampCanvasDimensions` pixel caps, explicit canvas backing-store teardown (`width = 0; height = 0`) on eviction/unmount, debounced viewport resize/rotation re-fitting (`lg` breakpoint `1024px` for side-by-side spreads), selectable HTML text layer (`Util.transform`), clickable internal/external link overlays (`vp.convertToViewportRectangle`), plus preserved ink/highlight/text/Fill&Sign/comment layers. |
| Reader Shell | `src/components/PdfViewer.tsx` | Orchestrates reading progress bar, editable page-jump input, view-mode cycle (`continuous` / `single` / `two-page`), view rotation (`0/90/180/270°`), keyboard shortcuts (`Ctrl/Cmd+F`, `+/−/0`, `ArrowLeft`/`ArrowRight`/`PageUp`/`PageDown`), `Ctrl/Cmd+wheel` zoom, Copy page text, dark reading mode, reflow reading mode, text-to-speech, search, `visibilitychange` low-memory trim, and state restoration across reloads. |
| Android Reader State (Drop-in) | `apps/pdfcraft-android/android/feature/reader/.../PdfReaderState.kt` | `ReaderUiState` supporting `CONTINUOUS`/`SINGLE`/`TWO_PAGE`, spreads, `shouldCachePageBitmap` low-memory window, `SavedStateHandle`-ready snapshot map serialization, rotation, and bookmarks. |
| Android Unit Tests (Drop-in) | `apps/pdfcraft-android/android/feature/reader/.../PdfReaderStateTest.kt` | JVM unit tests covering spread calculation, reading progress, low-memory bitmap window, and rotation/recreation snapshot restoration. |
| Web Regression Tests | `tests/pdfReader.test.ts` | 7 unit/regression tests covering spreads, clamping/progress, 250-page low-memory virtualization window, external link scheme allowlist, bookmark CRUD, LRU cache eviction/trim, and attachment helpers. |

## 2. Memory, Virtualization & Lifecycle

- **Windowed Canvas Rendering:** In continuous scrolling, only pages within `±2` of `currentPage` mount canvases and selectable text layers (`±1` when `document.hidden` triggers low-memory mode). Evicted frames immediately release GPU/backing-store memory via `canvas.width = 0; canvas.height = 0`.
- **Thumbnail LRU Cache:** `ThumbnailLruCache` bounds decoded thumbnail data URLs and trims under `visibilitychange` pressure.
- **Rotation & Viewport Resize:** `PdfViewer` tracks a single debounced (120 ms) `viewportWidth` listener (both `resize` and `orientationchange`) and passes it into `PdfPageFrame` so portrait/landscape rotation re-fits canvases smoothly and wraps two-page spreads to full-width single columns below `1024px`.
- **State Persistence:** Per-document reading state (`lastPage`, `zoom`, `viewMode`, `rotation`, `bookmarks`) persists in `localStorage` (`pdfcraft_reader_state_v1`). Passwords are **never** stored. Document reload resets only run when `doc.id` changes, preventing view-mode toggles from discarding password sessions or thumbnail caches.
- **External Link Security:** `validateExternalLink` strictly permits only `http:`, `https:`, `mailto:`, and `tel:`, rejecting `javascript:`, `file:`, `intent:`, `data:`, `content:`, and malformed URIs (matching Android `SEC-02` parity).

## 3. Defects Found & Fixed During Verification

1. **`tests/pdfEngineStability.test.ts` handle leak on corrupt fuzz sample:** Wrapped `bridge.extractPageText` in `try/finally` so `bridge.close(openedId)` always executes even when a mutated PDF throws during stream extraction (`37/37` `bun test` green).
2. **`PdfViewer.tsx` `setState`-in-render React warning:** Moved `onUpdatePrefs({ continuousScroll })` outside the `setViewMode` updater function.
3. **`PdfViewer.tsx` stale `viewMode` reset race:** Removed `prefs.continuousScroll` from the document-reset `useEffect` dependency array (reading initial default via ref) so cycling `continuous → single → two-page` no longer overwrites state from stale `localStorage` or wipes thumbnail/password caches.
4. **`App.tsx` floating `Assistant` pill & toast overlap:** Anchored `Assistant` cleanly inside the viewer pane at `absolute right-4 bottom-[136px]` above the page-jump pill, and raised reader-mode toasts to `bottom-[84px]` so the bottom annotation toolbar stays unobstructed.
5. **`PdfPageFrame.tsx` mobile/rotation clipping:** Added debounced `viewportWidth` re-fitting and matched the `1024px` (`lg`) side-by-side spread breakpoint so wrapped two-page views stay crisp and centered on `390×844` phones.

## 4. Verification Results

### Executed in This Container
- **`compile_applet`:** Passed (`Build succeeded - the applet is compiled`).
- **`lint_applet` (`tsc --noEmit`):** Passed with 0 errors.
- **`bun test tests/pdfReader.test.ts tests/pdfEngineStability.test.ts tests/localLibrary.test.ts tests/documentAdapters.test.ts`:** **37 pass, 0 fail**.
- **`npx --yes tsx --test tests/pdfReader.test.ts`:** **7 pass, 0 fail**.
- **Headless Chromium (`playwright-cli`):** Verified multi-page (8-page) PDF creation, windowed virtualization (only pages 1–3 rendered canvases/text layers, pages 4–8 lightweight placeholders), Navigator drawer thumbnails & bookmark badge, `continuous → single → two-page` spread cycling, Dark reading mode, and `390×844` mobile resize/refit. Final console: **0 errors, 0 warnings**.
  - Captures stored under `.playwright-cli/`: `pc008-reader-desktop-v2.png`, `pc008-reader-navigator.png`, `pc008-reader-twopage.png`, `pc008-reader-dark.png`, `pc008-reader-mobile-v2.png`.

### Not Runnable in This Container (Run on Android/Rust CI Host)
This Linux container has no `rustc`, `cargo`, `java`, `gradle`, or `adb`, and upstream `crates/*` is not checked out here.
```bash
# On Android/Rust CI host:
./gradlew :feature:reader:testDebugUnitTest
./gradlew :app:connectedDebugAndroidTest -Pandroid.testInstrumentationRunnerArguments.class=ViewerOperationsTest
```
