# PC-028: Complete PdfCraft Quality Assurance Report

**Date:** 2027-01-02  
**Environment Audited:** Linux `x64`, `Bun 1.4.5`, `Node v22.24.0` / `v26.3.0` (Bun runtime), `playwright-cli 0.1.22` (Headless Chromium), Vite dev/prod build.  
**Honesty Guarantee:** Untested or toolchain-blocked checks are explicitly marked **`NOT RUNNABLE / NOT TESTED`** and are **never** marked as passed.

---

## 1. Test Strategy & Execution Summary Matrix

| Test Category | Status | Actual Execution Result | Evidence / Blocker |
| :--- | :--- | :--- | :--- |
| **Web / TS Unit & Integration Tests** | **PASS** | **211 pass, 0 fail, 929 assertions** across **23 test files** (`7.29s`) | `bun test` (includes `tests/pc028QaMatrix.test.ts` & `tests/securityAuditRegression.test.ts`) |
| **Format Compatibility & Conversion Fidelity** | **PASS** | Complex PDF, `.pcvault` PDF, PAdES-B-B signed PDF, AcroForm PDF, DOCX (tables+image, **100%**), XLSX (formulas+sheets, **100%**), PPTX (layouts+image, **100%**), CSV, Markdown, HTML, scanned CV+OCR, RTF/EPUB/ODT | `tests/pc028QaMatrix.test.ts`, `docxEditor.test.ts`, `xlsxEditor.test.ts`, `pptxEditor.test.ts`, `extendedFormats.test.ts`, `universalConversion.test.ts` |
| **Golden-File Structural Checks** | **PASS** | Exact page counts, sizes, rotations, SHA-256 digests, round-trip `overallScore`/`overallPct` = `100%`, HTML script stripping | `tests/pc028QaMatrix.test.ts`, `tests/pptxEditor.test.ts`, `tests/docxEditor.test.ts`, `tests/xlsxEditor.test.ts` |
| **AI Offline & Prompt Safety Tests** | **PASS** | All 14 local assistant tasks, document isolation, streaming/cancel, prompt-injection & delimiter blocking, crypto nonces | `tests/offlineAiAssistant.test.ts`, `tests/pc028QaMatrix.test.ts`, `tests/securityAuditRegression.test.ts` |
| **Model Import & Hub Tests** | **PASS** | GGUF v2/v3 validation, strict `.gguf` allowlist, executable blocking, Range resume, redirect allowlist, size caps | `tests/aiModelManager.test.ts`, `tests/securityAuditRegression.test.ts` |
| **Sync & Backup Tests** | **PASS** | Local-only defaults, SSRF/IPv6 blocking, redirect rejection, constant-time SHA-256 check, 3-way conflict, `.pcbak` recovery | `tests/documentSync.test.ts`, `tests/backupAndRecovery.test.ts`, `tests/securityAuditRegression.test.ts` |
| **Security Tests** | **PASS** | `0` vulnerabilities across 179 packages (`bun audit`); 16/16 PC-027 security regression tests pass | `tests/securityAuditRegression.test.ts`, `docs/audit/PC-027_SECURITY_PRIVACY_AUDIT.md` |
| **Web Production Build & Type Check** | **PASS** | `compile_applet` succeeded; `lint_applet` (`tsc --noEmit`) **0 errors** | Vite build + TypeScript strict check |
| **Live Browser UI & Accessibility Tests** | **PASS** | `0` console errors, `0` warnings, `0` horizontal overflow (`1440×900`, `1024×768`, `768×1024`, `390×844`); `32/32` buttons labeled, `2/2` inputs labeled, `2/2` images with `alt`, `lang="en"`, `h1=1`, landmarks present | `playwright-cli` live Chromium pass + 3 viewport screenshots |
| **Performance Benchmark (Web/TS Engine)** | **MEASURED** | See Section 3 below (real measured ms, bytes, RSS/Heap RAM) | `bun run tests/pc028PerformanceBench.ts` |
| **Kotlin Unit Tests (21 staged `*Test.kt` files)** | **`NOT RUNNABLE`** | **NOT TESTED** — `java`, `javac`, `gradle`, `kotlinc` absent in container | Run `./gradlew testDebugUnitTest` on Android CI host |
| **Compose UI Tests** | **`NOT RUNNABLE`** | **NOT TESTED** — Android SDK / emulator absent (`Pc005ExperienceUiTest.kt` staged) | Run on Android CI emulator |
| **Rust Unit & Integration Tests** | **`NOT RUNNABLE`** | **NOT TESTED** — `rustc` / `cargo` absent in container | Run `cargo test --workspace` on Rust CI host |
| **FFI Tests (UniFFI / JNI)** | **`NOT RUNNABLE`** | **NOT TESTED** — Rust + Android NDK toolchains absent | Run on CI host with `cargo-ndk` + Gradle |
| **Android Instrumentation Tests** | **`NOT RUNNABLE`** | **NOT TESTED** — `adb` / devices / emulators absent | Run `./gradlew connectedDebugAndroidTest` |
| **Device Matrix (Android 12, current, low/mid/high-end, tablets, ARM64, x86_64)** | **`NOT RUNNABLE`** | **NOT TESTED** on physical Android hardware (only responsive web viewports `1440×900`, `1024×768`, `768×1024`, `390×844` tested in Chromium) | Requires physical/emulator matrix in CI |
| **Pixel-Diff Golden-File Raster Rendering** | **`NOT TESTED`** | Structural/round-trip goldens verified; cross-DPI Skia/PDFium pixel diffs require native CI renderer | Planned on native CI host |
| **Native AI Tokens/Sec (`llama.cpp`)** | **`NOT RUNNABLE`** | **NOT TESTED** — no native GGUF inference binary here (only JS/TS RAG & guard overhead measured) | Measure on ARM64 Android hardware |
| **Battery Consumption** | **`NOT RUNNABLE`** | **NOT TESTED** — requires physical Android battery telemetry | Measure via Android Battery Historian / Perfetto |

---

## 2. Document-Type Coverage Matrix (PC-028 Brief)

| Required Document Type | Test Coverage | Status |
| :--- | :--- | :--- |
| Complex PDF (mixed page sizes, rotation, image, table) | `pc028QaMatrix.test.ts` (`3` pages: Letter portrait, Landscape `90°`, A4 + PNG + table) | **PASS** |
| Password-protected PDF (`.pcvault` AES-256-GCM) | Encrypt, wrong-password rejection, decrypt round-trip, permissions check, unencrypted `/Encrypt` detection | **PASS** |
| Signed PDF (PAdES-B-B incremental) | Sign, `hasPdfDigitalSignatures`, verify valid (`digestValid && signatureValid`), detect tampered byte | **PASS** |
| Form PDF (AcroForm) | Inspect fields, fill text field, export & re-inspect value, flatten removes fields | **PASS** |
| DOCX with tables & images | Round-trip fidelity = **100%**, table + embedded PNG preserved, DOCX→PDF export | **PASS** |
| XLSX with formulas & multiple sheets | Round-trip fidelity = **100%**, CSV export/re-parse, XLSX→PDF export | **PASS** |
| PPTX with layouts & images | Round-trip fidelity = **100%**, embedded PNG in `pres.media` preserved, PPTX→PDF with notes | **PASS** |
| CSV | RFC 4180 quoted commas/newlines, CSV→PDF conversion & validation | **PASS** |
| Markdown | Headings/lists/bold/italic/code, MD→TXT & MD→PDF conversion | **PASS** |
| HTML | `<script>` & `<iframe>` stripped during HTML→TXT & HTML→PDF conversions | **PASS** |
| Scanned documents | White-page synthetic image → perspective warp/B&W enhance + bitmap text scene → offline OCR (`INVOICE`, `2027`) | **PASS** |
| Corrupted & malformed files | Garbage/truncated PDF, truncated ZIP, `../` traversal, XXE XML, truncated GGUF, corrupt `.pcbak`, bad EPUB/ODT, unterminated RTF | **PASS** |

---

## 3. Real Measured Performance & Resource Metrics

### A. Browser Startup, DOM & Memory (Headless Chromium, `http://localhost:3000`)
| Metric | Measured Value |
| :--- | :--- |
| `DOMContentLoaded` | **545 ms** |
| Full `load` Event | **549 ms** |
| Initial DOM Nodes | **262** |
| JS Heap Used / Total | **31.57 MiB / 35.57 MiB** |
| Console Errors / Warnings | **0 / 0** |
| Horizontal Overflow (`1440×900`, `1024×768`, `768×1024`, `390×844`) | **`false` at all 4 viewports** |

### B. Document Engine Benchmark (`bun run tests/pc028PerformanceBench.ts`, Linux `x64`, Bun `1.4.5`)
| Workload | Source Size | Open Time | Conversion / Op Time | Output Size |
| :--- | :--- | :--- | :--- | :--- |
| **50-page PDF** (build + open + text extract) | `46,798 B` | **322.67 ms** *(prior run: 111.27 ms)* | **28.49 ms**/page avg extract; **188.16 ms** AES-256-GCM encrypt | `62,804 B` (`.pcvault`) |
| **DOCX** (report + 4 tables) | `3,974 B` | **12.83 ms** | **168.45 ms** → PDF | `3,308 B` |
| **XLSX** (budget workbook + formulas) | `5,715 B` | **14.86 ms** | **102.18 ms** → PDF | `3,696 B` |
| **PPTX** (pitch deck) | `18,592 B` | **70.91 ms** | **20.66 ms** → PDF | `3,778 B` |
| **Offline AI Local RAG + Prompt Guard** | `15` chunks | — | **7.99 ms** (chunk + retrieve 6 + frame) | — |
| **Peak Process Memory (RSS / Heap)** | — | — | **308.25 MiB RSS / 15.41 MiB Heap** | — |

*Note: Single-run sandbox CPU variance accounts for the delta between the first run (`pdf50.openMs = 111.27 ms`, `docx.toPdfMs = 49.72 ms`) and the concurrent-load run above.*

### C. Unavailable Hardware/Native Metrics (`NOT RUNNABLE`)
- Native Android cold/warm startup time (`am start -W`)
- Native Rust PDFium/hayro raster frame latency (`ms/frame`)
- Native `llama.cpp` GGUF inference speed (`tokens/sec`) on ARM64 / x86_64
- Physical device battery drain (`mAh` / `% per hour`)

---

## 4. Live Accessibility & Responsive Visual Audit

- **Automated DOM Accessibility Check (`1440×900`):**
  - `<html lang="en">` present; `<title>PdfCraft</title>` synced.
  - Landmarks: `<header>`, `<nav>`, `<main>` all present.
  - Headings: `<h1>` count = `1`.
  - Controls: `32` buttons (`0` unlabeled), `2` inputs (`0` unlabeled), `2` images (`0` missing `alt`).
- **Visual Inspection Observations:**
  - **Desktop (`1440×900`):** Balanced sidebar, clean header, all 7 Quick tools visible without clipping, clear empty-state CTA.
  - **Tablet (`768×1024`):** Clean 2-column quick actions; horizontal scroll row for Quick tools clips the 7th card (`Protect`) on the right edge (functional scroll, minor polish candidate to add a subtle fade cue or wrap).
  - **Phone (`390×844`):** Clean bottom tab bar with zero overflow or overlap; Quick tools row horizontally scrolls (`Organize` peeks at right edge as a scroll affordance).

---

## 5. Confirmed Regressions Found & Fixed During PC-028

| ID | Severity | Issue | Fix & Verification |
| :--- | :--- | :--- | :--- |
| **QA-01** | **Medium** | `serializeObjectXml` in `src/pptx/pptxCodec.ts:985` passed `obj.name` directly to `escapeXml()` without a fallback, throwing `TypeError` if an image object omitted `name`. | Added fallback `escapeXml(obj.name || 'Picture')`. Re-verified: full `bun test` (**211/211**), `compile_applet`, and `lint_applet` pass. |
| **QA-02** | **Low (Polish)** | Quick tools horizontal scroll row on `768×1024` tablet clips the final card (`Protect`) at the viewport edge. | Non-blocking (scroll works cleanly without page overflow); logged as UI polish backlog item. |

---

## 6. Release Readiness Assessment

- **Web Companion:** **Ready** for internal/preview release (`211/211` tests passing, `0` known vulnerabilities, `0` console errors, `0` build/type errors, real startup & conversion benchmarks recorded).
- **Native Android App (`apps/pdfcraft-android`):** **Blocked pending CI execution** — Kotlin unit tests (21 files staged), Compose UI tests, Rust unit/integration/FFI tests, Android 12/current hardware matrix, ARM64/x86_64 `.so` alignment, native `llama.cpp` tok/s, and battery benchmarks must be executed on a CI host with JDK/Gradle/Android NDK/Rust installed before Play Store or F-Droid release.
