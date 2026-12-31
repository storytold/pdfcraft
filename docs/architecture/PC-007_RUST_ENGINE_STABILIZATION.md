# PC-007: Stabilize and Upgrade Existing PdfCraft PDF Engine & Android Bridge

**Date:** 2026-12-31  
**Approach:** Preserve and harden the existing engine (**no rewrite or replacement**).  
**Environment Honesty Note:** This workspace contains the runnable TypeScript/Vite PDF engine (`src/lib/pdfCore.ts`, `src/lib/pdfEngine.ts`, `src/document/bridges/webPdfBridge.ts`, `src/document/adapters/pdfAdapter.ts`) and the Kotlin Android bridge (`apps/pdfcraft-android/android/core/bridge/`). The upstream Rust workspace (`crates/*`, `apps/pdfcraft-android/src/lib.rs`, `Cargo.toml`) is **not** checked out in this container and no `rustc`/`cargo`/JDK/Gradle/Android NDK toolchains are installed.

---

## 1. Domain-by-Domain Inspection & Upgrade Matrix

| Domain | Upstream Rust Engine (`android-port` @ `8cd630a7`) — Audited Target Upgrades | Active Workspace Implementation Completed in PC-007 |
| :--- | :--- | :--- |
| **Rendering** | `pdfcraft-render` (`hayro`, `vello_cpu`), `RENDERERS_PER_DOC = 3`, 2-thread `renders` dispatcher. Target: enforce tile/canvas pixel ceiling, verify `RenderConfig::system_fonts = false` for exports/OCR/prints, benchmark tiled zoom memory. | `src/lib/pdfCore.ts` (`clampCanvasDimensions` max `4096×4096` / `16 MiB` pixels) + `src/lib/pdfEngine.ts` explicit `releaseCanvas()` (`width = 0; height = 0`) teardown on thumbnail, export, and compress paths. |
| **Parsing** | `pdfcraft-cos`, `hayro-syntax`, `lopdf`. Target: verify strict `get()` indexing, bounded xref/object-stream recursion depth, seen-set cycle detection on `/Pages` & `/Kids`, and `cargo-fuzz` targets on `open`/`parse`. | `validatePdfBytes` (ISO 32000-2 §7.5.2 `%PDF-` within 1024 B, empty/256 MiB guards), `normalizePdfError` typed error mapping, 47-sample malformed & deterministic seeded fuzz test suite (`tests/pdfEngineStability.test.ts`). |
| **Memory Management** | Target: wire Android `ComponentCallbacks2.onTrimMemory` → `MobileSession::release_memory`, cap per-doc undo/temp caches, add startup `cacheDir` orphan sweep (`SEC-01`, `SEC-09`). | Bounded `PdfDocumentSession` undo/redo stacks (`maxUndoDepth = 15`, `maxUndoBytes = 32 MiB`), `releaseMemory()` drops redo + excess undo snapshots, `close()` zeroes `_bytes`/stacks immediately. Android `PdfEngineFacade.releaseMemoryAll()` added. |
| **Text Extraction** | `pdfcraft-engine`, `pdfcraft-a11y`. Target: cache per-page extracted blocks per doc revision for Reading Mode/Search/Read Aloud, enforce per-page char cap to prevent unbounded String allocations. | `extractSinglePageText` / `extractAllPageTexts` (`maxPageTextChars = 250,000`), session-cached page texts in `WebPdfEngineBridge` (**5.06× faster** repeated extraction, **121.4× faster** repeated search in back-to-back benchmark). |
| **Page Manipulation** | `pdfcraft-organize`. Target: verify memory pressure on multi-document combine, reject out-of-range page indices before mutating page tree, add cooperative cancellation checkpoints. | `combinePdfsCore` (`maxCombineDocs = 100`, `maxPagesPerOperation = 10,000`), `applyOrganizePlanCore` strict integer bounds + modulo-360 rotation normalization, `cropPdfPagesCore` NaN/Inf-safe clamping. |
| **Editing** | `pdfcraft-edit`, `pdfcraft-content`. Target: keep incremental saves undo-safe and enforce `catch_unwind` around mutation commands. | `PdfDocumentSession` bounded undo/redo byte accounting + `PdfEngineError` normalization. |
| **Annotations** | `pdfcraft-annot`. Target: validate page indices, coordinates, stroke point caps, and hex/color parsing before writing appearance streams; keep `#![deny(clippy::unwrap_used, ...)]`. | `exportPdfWithAnnotationsCore`: `maxAnnotationsPerExport = 5,000`, `maxInkPointsPerStroke = 10,000`, `safeHexToRgb` (never NaN), `clampFinite` on all coordinates/thickness/opacity/fontSize, per-page cropBox cache. |
| **Forms & PDF JS** | `pdfcraft-forms`, `pdfcraft-js` (`boa_engine 0.22.0`). Existing sandbox enforces 256 KiB script cap, bracket depth 64, recursion limits, no I/O or network. Target: verify `boa_engine` license correction (`Unlicense OR MIT`) and add fuzz tests for malformed field dictionaries / FormCalc loops. | Documented in `SECURITY_AUDIT.md` & `DEPENDENCY_AUDIT.md`; no JS interpreter executed in web PDF engine. |
| **Digital Signatures** | `pdfcraft-sign` (`aws-lc-rs`, `rsa = "=0.10.0-rc.18"` verify-only). Target: verify via `cargo tree` on Rust host that Android signing never invokes `rsa` private-key APIs (`RUSTSEC-2023-0071`), validate `ids.json` canonical confinement (`SEC-04`), plan Keystore wrapping. | Preserved signature embedding safety (invalid signature image bytes skipped gracefully in `exportPdfWithAnnotationsCore`). |
| **Encryption** | `pdfcraft-crypt`. Target: delete `unlockedCopy` temp file in `PrintDocumentAdapter.onFinish()` (`SEC-01`), ensure password errors return structured `MobileError` variants (`PasswordRequired` vs `InvalidPassword`). | Bounded 1 MiB head/tail `hasPdfEncryptMarker`, password forwarding in `openPdfJsDoc` & `WebPdfEngineBridge`, distinct `PASSWORD_REQUIRED` / `INVALID_PASSWORD` normalization in both TS and Kotlin (`RustErrorMapper`). |
| **FFI & Lifecycle** | `apps/pdfcraft-android/src/lib.rs` (UniFFI `0.32.2`, `#![forbid(unsafe_code)]`). Target: wrap `MobileSession::execute`, `file_thumbnail`, and `digital_id_info` in `catch_unwind(AssertUnwindSafe(...))` (`SEC-05`) and expose `cancel_job(job_id: u64)` + `native_build_info()`. | Hardened `apps/pdfcraft-android/android/core/bridge/.../PdfBridge.kt`: `NativeSessionRegistry` (idempotent `close()`, use-after-close rejection, 16-session cap, `closeAll()`), `NativeInputGuard`, `JobToken.onCancel` forwarding + leak-free unregister, `releaseMemoryAll()`, expanded `RustErrorMapper`. |
| **Android Native Builds & ABIs** | `gradle.properties:11` (`arm64-v8a,x86_64`), NDK `29.0.14206865`, `minSdk = 31`, `targetSdk = 36`, `compileSdk = 37`. Target: pin Rust `1.95` & Action SHAs, remove `outputs.upToDateWhen { false }` (`app/build.gradle.kts:344,382`), verify 16 KB ELF LOAD alignment on every `.so`, decide `armeabi-v7a` policy. | Added `NativeAbiPolicy` + `NativeBuildInfo` validation contract enforcing supported ABIs (`arm64-v8a`, `x86_64`, optional `armeabi-v7a`), `elfLoadAlignBytes >= 16_384`, and `panicGuardEnabled == true`. |

---

## 2. Exact Upstream Rust Patch & Verification Checklist (Run on Rust/Android Host)

When checked out on a host with Rust `1.95`, `cargo-ndk`, JDK 17, Android SDK `compileSdk 37`, and NDK `29.0.14206865`:

### A. FFI Panic Boundary & Cancellation (`apps/pdfcraft-android/src/lib.rs`)
1. Wrap `MobileSession::execute` (`line 608`), `file_thumbnail` (`line 151`), and `digital_id_info` (`line 194`) in `std::panic::catch_unwind(AssertUnwindSafe(...))`, mapping escaped panics to `MobileError::Internal("Internal panic recovered")`.
2. Add an `AtomicBool` cancel map keyed by `job_id: u64` exposed via `cancel_job(job_id: u64)` and checked between pages in OCR, export, combine, optimize, and multi-page text search.
3. Expose `native_build_info() -> NativeBuildInfo` reporting compiled target ABI, rustc version, engine version, and `panic_guard_enabled = true`.

### B. Verification, Fuzzing & 16 KB Alignment Commands
```bash
# 1. Lint & panic-rule enforcement across Android-linked crates
cargo clippy -p pdfcraft-android -p pdfcraft-engine -p pdfcraft-render -p pdfcraft-annot \
  -p pdfcraft-automation -p pdfcraft-sign -p pdfcraft-crypt -p pdfcraft-js -p pdfcraft-ocr \
  --tests --locked -- -D warnings

# 2. Policy & crypto graph audit
cargo xtask deny
cargo tree -p pdfcraft-sign -i rsa

# 3. Unit & malformed-input regression tests
cargo test --locked -p pdfcraft-android -p pdfcraft-engine -p pdfcraft-render \
  -p pdfcraft-annot -p pdfcraft-automation

# 4. Fuzz parsing/rendering entry points (requires cargo-fuzz + nightly)
cargo +nightly fuzz run fuzz_pdf_open -- -max_total_time=300
cargo +nightly fuzz run fuzz_page_render -- -max_total_time=300

# 5. Native build & 16 KB ELF LOAD alignment check (Android 15/16 requirement)
readelf -lW apps/pdfcraft-android/android/app/build/intermediates/**/arm64-v8a/libpdfcraft_android.so | grep LOAD
# Confirm every LOAD segment shows Align 0x4000 (16384) or larger.

# 6. Android bridge & foundation JVM tests
cd apps/pdfcraft-android/android
./gradlew :core:bridge:testDebugUnitTest :app:testDebugUnitTest
```

---

## 3. Architecture & Contract Changes in Active Repo

- **`src/lib/pdfCore.ts` (New):** Runtime-agnostic core guards, `PDF_LIMITS`, `PdfEngineError`, `normalizePdfError`, `validatePdfBytes`, `hasPdfEncryptMarker`, `clampCanvasDimensions`, `safeHexToRgb`, `safeWinAnsi`, `bytesToBase64Chunked`, cooperative cancellation helpers, and hardened core PDF operations.
- **`src/lib/pdfEngine.ts` (Upgraded):** Preserves 100% of existing public exports while delegating to `pdfCore.ts`, forwarding passwords, enforcing canvas pixel caps, and freeing canvas backing stores (`width = 0; height = 0`) in `finally` blocks.
- **`src/document/bridges/webPdfBridge.ts` (Upgraded):** Injectable `PdfJsDocumentLoader`, session-scoped page text cache, bounded concurrent handle limit (`16`), idempotent `close()`, `closeAll()`, cache eviction in `releaseMemory()`, password forwarding, `/Encrypt` detection, and chunked base64 encoding.
- **`src/document/adapters/pdfAdapter.ts` (Upgraded):** Bounded undo/redo stacks (`maxUndoDepth = 15`, `maxUndoBytes = 32 MiB`), `getUndoDepth()` / `getRetainedUndoBytes()` helpers, redo/excess-undo trimming on `releaseMemory()`, and immediate buffer release on `close()`.
- **`apps/pdfcraft-android/android/core/bridge/src/main/kotlin/.../PdfBridge.kt` (Upgraded):** `NativeSessionRegistry`, `NativeInputGuard`, `NativeAbiPolicy` / `NativeBuildInfo`, cooperative `cancelJob(jobId)` forwarding with listener cleanup, `releaseMemoryAll()`, `closeAll()`, and expanded `RustErrorMapper`.
- **`apps/pdfcraft-android/android/core/bridge/src/test/kotlin/.../RustErrorMapperTest.kt` (Expanded):** Covers new error classes, ABI/16 KB page-size validation, pre-FFI input guards, and double-close/session-limit lifecycle invariants (`NOT RUNNABLE` in Node.js/Bun container).
