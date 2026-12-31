# PC-007: Benchmark & Verification Report

**Date:** 2026-12-31  
**Runtime Used:** Bun `1.4.5` & Node.js `v22.24.0` (`linux-x64`)  
**Fixture:** Deterministic 60-page text PDF (`65,230 bytes`, 36 lines/page) + 1 MiB synthetic image buffer (`tests/pdfEngineBenchmark.ts`).  
**Scope Honesty Note:** Measurements below cover the **runnable web PDF engine** (`src/lib/pdfCore.ts`, `src/lib/pdfEngine.ts`, `src/document/bridges/webPdfBridge.ts`, `src/document/adapters/pdfAdapter.ts`). Upstream **Rust engine (`cargo bench`, `cargo test`, `cargo-fuzz`) and Android Kotlin/Gradle tests (`RustErrorMapperTest`) are `NOT RUNNABLE`** in this sandbox because `crates/*`, `rustc`/`cargo`, JDK, Gradle, and Android SDK/NDK are absent.

---

## 1. Measured Before-and-After Benchmarks

Commands executed:
```bash
bun run tests/pdfEngineBenchmark.ts --mode=baseline
bun run tests/pdfEngineBenchmark.ts --mode=upgraded
```

### Back-to-Back Comparison (Primary Reference)

| Workload | Baseline | Upgraded | Delta |
| :--- | ---: | ---: | :--- |
| `Bridge extractPageText ×8` (60p PDF) | `1,001.8 ms` | `197.9 ms` | **5.06× faster (−80.2%)** |
| `Repeated search ×3 queries` (60p PDF) | `303.5 ms` | `2.5 ms` | **121.4× faster (−99.2%)** |
| `Undo stack (30 edits)` | `30 snapshots / 1.87 MiB` | `15 snapshots / 0.93 MiB` | **−50.3% retained memory** (capped at 15 / 32 MiB) |
| `Base64 encode 1 MiB ×5` | `194.4 ms` | `33.3 ms` | **5.84× faster (−82.9%)** |
| `Combine 3×60p` (180p out, 195,171 B) | `99.7 ms` | `84.4 ms` | **−15.3%** (with added `%PDF-` header & page-limit validation) |

### Earlier Separate Runs (Recorded for Transparency)

- Initial baseline run before edits: `extractPageText ×8 = 1,257.7 ms`, `search ×3 = 313.3 ms`, `undo = 30 / 1.87 MiB`, `base64 = 188.8 ms`, `combine = 90.0 ms`.
- First upgraded run (cold): `extractPageText ×8 = 506.0 ms`, `search ×3 = 6.8 ms`, `undo = 15 / 0.93 MiB`, `base64 = 34.0 ms`, `combine = 195.7 ms` (cold JIT outlier; resolved to `84.4 ms` in back-to-back run above).

---

## 2. Checks Actually Executed & Results

| Check | Result | Output Summary |
| :--- | :--- | :--- |
| `compile_applet` (`tsc --noEmit && vite build`) | **PASS** | `Build succeeded - the applet is compiled` |
| `lint_applet` (`tsc --noEmit`) | **PASS** | `Linting completed successfully` |
| `bun test tests/pdfEngineStability.test.ts tests/localLibrary.test.ts tests/documentAdapters.test.ts` | **PASS** | **30 pass, 0 fail** (9 stability/fuzz + 7 library + 14 adapter) |
| `npx --yes tsx --test tests/pdfEngineStability.test.ts` | **PASS** | **9 pass, 0 fail** |
| `RustErrorMapperTest.kt` (Android JVM) | **NOT RUNNABLE** | No JDK/Gradle/Android SDK in container |
| Rust `cargo test` / `cargo clippy` / `cargo bench` / `cargo-fuzz` | **NOT RUNNABLE** | `crates/*` and Rust toolchain absent in container |
| Android `readelf` 16 KB ELF LOAD alignment check | **NOT RUNNABLE** | No `.so` build artifacts or NDK in container |

---

## 3. Malformed-PDF & Fuzz Coverage Executed

`tests/pdfEngineStability.test.ts` exercised:
- Empty buffer, `%PDF-` only, truncated header, header past 1,024-byte ISO 32000-2 offset, binary garbage.
- Self-referential `/Catalog → /Pages` cycle, `/Pages` cycle with `/Count 999999`, malformed negative `startxref` with oversized `xref` table.
- **40 deterministic seeded byte-mutation fuzz inputs** generated from a valid fixture PDF (1–12 random byte flips per sample).
- Extreme canvas dimensions (`50,000 × 30,000`), `NaN`/negative scales, invalid hex colors, `NaN` crop margins, out-of-range organize/annotation page indices, Unicode WinAnsi fallback, and oversized undo stacks.
- **Outcome:** Zero uncaught non-`Error` throws, zero hangs, zero leaked open handles (`bridge.openHandleCount === 0` after corpus).

---

## 4. Defects Found & Fixed During PC-007

1. `src/lib/pdfCore.ts` initially referenced Node's `Buffer` inside `bytesToBase64Chunked`, failing `tsc --noEmit` in the browser tsconfig. Replaced with a pure, zero-dependency 32 KiB chunked `String.fromCharCode.apply` + `btoa` encoder (**5.84× faster** than byte-by-byte concatenation and compiles cleanly everywhere).
2. `tests/pdfEngineStability.test.ts` & `tests/pdfEngineBenchmark.ts` imported non-existent `createCancellationToken` / `createMemorySource` instead of `createCancellationSource` / `InMemoryDocumentSource`, and had a hex literal typo (`0xpc007`). Fixed and re-verified.

---

## 5. Unresolved Risks & Required Follow-Up on Rust/Android Host

1. **Upstream Rust engine not modified/compiled here:** Apply the `catch_unwind`, `cancel_job`, `native_build_info`, and `cargo-fuzz` checklist in `docs/architecture/PC-007_RUST_ENGINE_STABILIZATION.md` on the actual `android-port` checkout with Rust `1.95` + NDK `29.0.14206865`.
2. **Android bridge Kotlin tests not executed:** Run `./gradlew :core:bridge:testDebugUnitTest` on CI to verify `PdfBridge.kt` and `RustErrorMapperTest.kt`.
3. **16 KB page-size verification pending:** Inspect compiled `arm64-v8a` / `x86_64` `.so` files with `readelf -lW` on CI for Android 15/16 compliance.
4. **Canvas rasterization in headless Node:** Thumbnail/page-to-data-URL/compress canvas paths are compile-checked and guard-tested (`clampCanvasDimensions`), but full browser canvas pixel-memory telemetry under 100+ page image PDFs remains unmeasured.
