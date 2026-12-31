# PdfCraft Android — Engineering Baseline Audit

**Date:** 2026-12-30  
**Target Repository:** `https://github.com/dikshant363/pdfcraft-android`  
**Authoritative Android Branch:** `android-port` @ `8cd630a77f63afe150b1f53cf07d1d942758f4c6`  
**Audit Mode:** Read-only baseline audit (no features implemented, no source code modified, no dependencies changed, no package identifiers changed, nothing pushed).

---

## 1. Environment & Workspace Context

Two distinct trees were involved in this session and must not be conflated:

1. **Upstream Android/Rust repository (audited read-only):** Cloned shallowly (`--depth=1`) to `/tmp/pdfcraft-audit` from `https://github.com/dikshant363/pdfcraft-android.git` (2,119 tracked files on `android-port`).
2. **Active AI Studio workspace (`/app/applet`):** Because this runtime environment is a Node.js 22 (`linux-x64`) web sandbox without Rust, JDK, Gradle, or Android SDK/NDK, the earlier repository import step migrated `/app/applet` into a standalone React 18 + TypeScript + Vite web port (`src/`, `public/`, `package.json`, `bun.lock`, `index.html`, `vite.config.ts`, `tsconfig.json`). Root project metadata files (`AGENTS.md`, `README.md`, `LICENSE-APACHE`, `LICENSE-MIT`, `NOTICE`) remain in `/app/applet`. All audit findings below describe the **real upstream Android/Rust repository** unless explicitly labeled `[Web Workspace /app/applet]`.

### Available vs Missing Toolchains

| Tool | Status in Audit Environment | Evidence / Command |
| :--- | :--- | :--- |
| `node` / `npm` / `bun` | Available | `/usr/local/bin/node`, `/usr/local/bin/npm`, `/usr/local/bin/bun` |
| `cargo` / `rustc` / `cargo-ndk` | **Missing** | Not installed; Rust compilation, clippy, `cargo xtask`, and unit tests are **unverifiable** here |
| `java` / `javac` / `gradle` | **Missing** | Not installed; Android Gradle build and JVM unit tests are **unverifiable** here |
| Android SDK / NDK / `adb` / emulator | **Missing** | Not installed; APK/AAB packaging and instrumentation tests are **unverifiable** here |

---

## 2. Branch Inventory & Authoritative Branch

- **Remote branch count:** **53** heads (`git -C /tmp/pdfcraft-audit ls-remote --heads origin | wc -l`).
- **Authoritative Android implementation branch:** **`android-port`** (`HEAD` on origin).

| Branch / Tag | Commit SHA | Commit Date | Role & Comparison vs `android-port` |
| :--- | :--- | :--- | :--- |
| **`android-port`** (HEAD) | `8cd630a77f63afe150b1f53cf07d1d942758f4c6` | 2026-12-11 23:42:53 +0530 | **Authoritative Android branch.** Latest commit: `"Add architecture diagram to README"`. Contains full `apps/pdfcraft-android/` Kotlin + Rust UniFFI bridge plus 33 Rust crates. |
| `android/development` (also `v0.18.0-rc.1`) | `fcad24cf23cd46924163a5103587445e93113431` | 2026-11-03 | Behind `android-port` by **78 files (+2,379 / -309)**, including 15 Android/docs/bridge files (`DigitalIds.kt`, `LocalFiles.kt`, `RecentFiles.kt`, `UserBookmarks.kt`, `AppViewModel.kt`, `Forms.kt`, `PageImages.kt`, `PagesScreen.kt`, `ViewerScreen.kt`, `VoiceRecorder.kt`, `FormFieldCommitTest.kt`, `src/lib.rs`, `src/sound.rs`, `README.md`, `apps/pdfcraft-android/README.md`). |
| `backup/android-port-pre-sync` | `ad72d9afbb2cdd2b14b4c191a855e7de6962be92` | 2026-11-02 | Historical snapshot behind `android-port` by **165 files (+9,346 / -1,404)**. |
| `main` | `e2615187279bd5a916c4fe56abc0a135156e005d` | 2026-11-02 | Upstream desktop merge (`#5569`). `apps/` contains only `pdfcraft-cli`, `pdfcraft-web`, `pdfcraft` — **no `apps/pdfcraft-android/` directory**. |
| `feature/android-reader` | `f35a18fe5500c44c9267376c93394346d3851adc` | 2026-11-02 | Older ancestor; same commit as `feature/android-rendering`. |
| `feature/android-rendering` | `f35a18fe5500c44c9267376c93394346d3851adc` | 2026-11-02 | Older ancestor; same commit as `feature/android-reader`. |

---

## 3. Repository Structure Summary (`android-port`)

- **Rust workspace (`Cargo.toml:1-5`):**
  - `resolver = "3"`, `edition = "2024"`, `rust-version = "1.95"`, `version = "0.18.0"`, `license = "MIT OR Apache-2.0"`.
  - `members = ["crates/*", "apps/*", "apps/pdfcraft-android/bindgen", "xtask"]`.
  - `default-members = ["crates/*", "apps/pdfcraft", "apps/pdfcraft-cli", "xtask"]` (**excludes `apps/pdfcraft-android` from bare `cargo` commands**).
  - `exclude = ["vendor"]`.
  - **33 crates** in `crates/`: `a11y`, `annot`, `audit`, `automation`, `compare`, `content`, `cos`, `create`, `crypt`, `edit`, `engine`, `export`, `filters`, `fonts`, `forms`, `geom`, `js`, `measure`, `model`, `ocr`, `optimize`, `oracle`, `organize`, `platform`, `preflight`, `print`, `redact`, `render`, `sign`, `testkit`, `ui-egui`, `xfa`, `xfdf`.
  - **10 vendored/retained crates** in `vendor/` (`hayro`, `hayro-cmap`, `hayro-interpret`, `hayro-jbig2`, `hayro-postscript`, `hayro-syntax`, `lopdf`, `vello_common`, `vello_cpu` as active `[patch.crates-io]` path patches; `egui-wgpu` and `winit` retained only for provenance/source guards — `Cargo.toml:118-130`).
- **Android Rust bridge (`apps/pdfcraft-android/`):**
  - `Cargo.toml`, `uniffi.toml`, `bindgen/Cargo.toml`, `fetch-models.sh`, `src/lib.rs`, `src/sound.rs`.
  - Builds `libpdfcraft_android.so` via `cargo-ndk`, exports `MobileSession` via UniFFI `0.32.2` library mode to package `io.github.dikshant363.pdfcraft.core`.
- **Android Kotlin/Compose app (`apps/pdfcraft-android/android/`):**
  - **53** `main` Kotlin files (**16,469 LOC** total; `AppViewModel.kt` alone is **2,834 lines**, `ToolScreens.kt` is 847 lines, `Edit.kt` is 715 lines, `ViewerScreen.kt` is 670 lines).
  - **71** registered automation tools in `crates/automation/src/tools.rs`; Rust bridge (`apps/pdfcraft-android/src/`) is **1,506 LOC** (`lib.rs`: 940, `sound.rs`: 123, `tests.rs`: 443).
  - **13** JVM unit test files (`app/src/test/java/`).
  - **4** instrumentation test files (`app/src/androidTest/java/`): `NativeEngineLoadingTest`, `DocumentLifecycleTest`, `ViewerOperationsTest`, `AnnotationsAndMediaTest`.
  - **Offline posture:** `INTERNET` permission is **absent** from `AndroidManifest.xml` (zero network/sync code).
  - **Localization:** Only default English (`values/`) and Spanish (`values-es/`) exist under `app/src/main/res/`. `generateLocaleConfig = true` is set (`app/build.gradle.kts:328`).
  - **Assets:** `app/src/main/assets/` contains only `licences/LICENSE-adobe-cmaps.txt`. Fonts (`Inter-*.ttf`), Lucide SVG icons, app icon PNG, and license files are generated/copied from workspace `assets/` and `vendor/` at Gradle build time (`app/build.gradle.kts:353-388`).

---

## 4. Android SDK, Gradle, ABI & Packaging Baseline

| Setting | Value | Evidence |
| :--- | :--- | :--- |
| `applicationId` / `namespace` | `io.github.dikshant363.pdfcraft` (debug suffix `.debug`) | `apps/pdfcraft-android/android/app/build.gradle.kts:240,245,280` |
| `compileSdk` | `37` | `apps/pdfcraft-android/android/app/build.gradle.kts:241` |
| `minSdk` | `31` (Android 12) | `apps/pdfcraft-android/android/app/build.gradle.kts:14,246` |
| `targetSdk` | `36` (Android 16) | `apps/pdfcraft-android/android/app/build.gradle.kts:247` |
| `ndkVersion` | `29.0.14206865` | `apps/pdfcraft-android/android/app/build.gradle.kts:242` |
| Java compatibility | `JavaVersion.VERSION_17` | `apps/pdfcraft-android/android/app/build.gradle.kts:319-320` |
| Gradle wrapper | `9.6.1` (`distributionSha256Sum` present, **`validateDistributionUrl=false`**) | `apps/pdfcraft-android/android/gradle/wrapper/gradle-wrapper.properties` |
| AGP / Kotlin / Compose BOM | `9.2.1` / `2.3.21` / `2026.09.00` | `apps/pdfcraft-android/android/gradle/libs.versions.toml` |
| Version / VersionCode | `0.18.0-rc.1` / `180001` (`* 10 + abi` → `1800010` multi-ABI) | `gradle.properties:16-17`, `app/build.gradle.kts:22-45` |
| Default ABIs | `arm64-v8a,x86_64` (**`armeabi-v7a` omitted from defaults**) | `gradle.properties:11`, `app/build.gradle.kts:13` |
| Reproducibility | `--remap-path-prefix` (`app/build.gradle.kts:85-88`), `vcsInfo { include = false }` (line 295), `dependenciesInfo` excluded from APK/AAB (lines 300–303), `ArtProfile` tasks disabled (lines 393–395) | `apps/pdfcraft-android/android/app/build.gradle.kts` |
| Release signing guard | Rejects silent debug-key fallback unless `-Ppdfcraft.unsigned=true` or `-Ppdfcraft.allowDebugSignedRelease=true` | `apps/pdfcraft-android/android/app/build.gradle.kts:53-58,254-276,306-317` |
| Build cache defect | `cargoBuild` (line 344) and `ocrModels` (line 382) set `outputs.upToDateWhen { false }` | `apps/pdfcraft-android/android/app/build.gradle.kts:344,382` |

---

## 5. CI/CD Workflow Audit (`.github/workflows/android.yml`)

- **Triggers:** `push` to `android-port`, `android/development`, `feature/android-*`; PRs to `android-port`, `android/development`; `workflow_dispatch`.
- **Lint coverage gap:** Runs `cargo clippy -p pdfcraft-android -p pdfcraft-annot -p pdfcraft-automation --tests --locked -- -D warnings`. Core engine crates (`pdfcraft-engine`, `pdfcraft-render`, `pdfcraft-sign`, `pdfcraft-js`, `pdfcraft-ocr`, `pdfcraft-crypt`, etc.) are **not** checked by the Android workflow.
- **Unpinned Rust toolchain:** `android.yml:44` installs `stable` rather than pinning `1.95` (`Cargo.toml:11`).
- **Floating GitHub Action tags:** Uses mutable tags (`@v4`, `@v2`) instead of immutable commit SHAs.
- **Emulator API coverage gap:** `android.yml:149` executes `.github/scripts/run-emulator-tests.sh` only on **API 33** (`google_apis`, `x86_64`). `minSdk = 31` and `targetSdk = 36` (APIs 31, 32, 34, 35, 36) are untested in CI.

---

## 6. Verification & Tests Executed vs Unverifiable

### Executed in This Environment

| Check | Target | Result | Exact Command |
| :--- | :--- | :--- | :--- |
| Git branch & diff audit | `/tmp/pdfcraft-audit` | **PASS** — 53 branches enumerated; `android-port` confirmed authoritative | `git -C /tmp/pdfcraft-audit ls-remote --heads origin` |
| Web port dependency audit | `/app/applet` (web migration only) | **PASS** — `No vulnerabilities found (checked 179 packages)` | `bun audit` |
| Web port TypeScript check & build (prior import turn) | `/app/applet` | **PASS** (covers React/Vite web port, **not** Android/Rust) | `compile_applet`, `lint_applet` |

### Unverifiable in This Environment (Exact Reproduction Commands)

Run these on a Linux/macOS host with Rust `1.95`, `cargo-ndk`, Android SDK (`compileSdk 37`), NDK `29.0.14206865`, JDK 17, and an Android emulator:

```bash
# Rust checks & tests
cargo fmt --check
cargo clippy -p pdfcraft-android -p pdfcraft-annot -p pdfcraft-automation --tests --locked -- -D warnings
cargo xtask assets
cargo xtask deny
cargo test --locked -p pdfcraft-android -p pdfcraft-automation -p pdfcraft-annot

# Android unit tests, builds & emulator suite
cd apps/pdfcraft-android/android
./gradlew testDebugUnitTest
./gradlew assembleAndroidTest
./gradlew assembleDebug
./gradlew assembleRelease bundleRelease -Ppdfcraft.unsigned=true
../../../.github/scripts/run-emulator-tests.sh
```

---

## 7. Major Documentation vs Code Discrepancies

1. **Office → PDF conversion is promised in UI/comments but unimplemented:** `MainActivity.kt:197-206` defines `OFFICE_TYPES` stating *"the engine converts the current formats"*. **Actual state:** `crates/create/Cargo.toml:3` supports only blank PDFs, images, and plain text; `convert_to_pdf("report.docx", ...)` explicitly fails (`crates/engine/src/tests.rs:1466-1467`).
2. **PDF → Excel (`.xlsx`) export is offered in UI but unimplemented:** `ToolScreens.kt:329` and `AppViewModel.kt:2128` expose `"xlsx"` export, but `crates/engine/src/catalog.rs:87` marks it `Planned("M10")`, `OfficeFormat` (`crates/engine/src/compare.rs:139-167`) omits `Xlsx`, and `doc_export_office` (`crates/automation/src/a11y/documents.rs:7-8`) rejects `.xlsx` with `InvalidArgs`.
3. **OCR models are missing from the repo:** `apps/pdfcraft-android/README.md` and `apps/pdfcraft-android/fetch-models.sh:3-5` state that the `ocrs` `.rten` models are committed under `assets/models/` so builds (including F-Droid) download nothing. **Actual state:** `assets/models/` does **not** exist on `android-port`. `OcrModels` in `app/build.gradle.kts:223-236` silently returns when no `.rten` files exist, so the app builds with OCR non-functional.
4. **Existing `docs/audit/` reports are stale relative to `android-port`:** `FINAL_RELEASE_GATE_REPORT.md` and `FEATURE_COMPLETION_MATRIX.md` are dated `2026-11-03` (`v0.18.0-rc.1`), **before** 78 files (+2,379 / -309) of post-RC1 changes landed on `android-port` through `2026-12-11`.
5. **License report inaccuracies (`docs/releases/v0.18.0-rc.1/LICENCE_REPORT.md` & `SBOM.md`):**
   - Reports **323** assets in `ATTRIBUTION.toml`; actual count on `android-port` is **327** `[[asset]]` entries.
   - Lists `boa_engine 0.22.0` as `MIT OR Apache-2.0` (`SBOM.md:56`); verified crates.io license is **`Unlicense OR MIT`**.
   - Does **not** flag the conflict between `uniffi = "=0.32.2"` (**MPL-2.0**) and `deny.toml:10-22` (which omits `MPL-2.0`).
6. **UI target vs actual design system:** Product target calls for Material 3 Expressive and phone/tablet support; actual code contains **zero** references to `dynamicLightColorScheme`, `dynamicDarkColorScheme`, `WindowSizeClass`, `ExperimentalMaterial3ExpressiveApi`, or `MaterialExpressiveTheme`.
7. **Re-used desktop app icon identifier:** `app/build.gradle.kts:356` copies `assets/app-icon/hicolor/512x512/apps/ai.storyteller.pdfcraft.png` into Android launcher resources (`ic_launcher_tile.png`), while `LICENCE_REPORT.md` claims zero ArtCraft trademarks are packaged. Verify icon provenance against `AGENTS.md §1.2`.

> See companion PC-001 reports: `OFFICE_ENGINE_EVALUATION.md`, `OFFLINE_AI_EVALUATION.md`, `SYNC_EVALUATION.md`, `docs/architecture/TARGET_ARCHITECTURE.md`, and `docs/roadmap/IMPLEMENTATION_BACKLOG.md`.

---

## 8. Prioritized Engineering Task List

### P0 — Release Blockers & Security/Policy Fixes
1. **Resolve `uniffi` MPL-2.0 vs `deny.toml` policy conflict:** Either document and scope a targeted `[[licenses.exceptions]]` entry for `uniffi`/`uniffi_*` in `deny.toml` (with MPL-2.0 notice included in `pdfcraftLicences` and in-app Licences screen) or migrate FFI bindings.
2. **Fix decrypted temp file leak on print (`AppViewModel.kt:587-600`, `MainActivity.kt:172-193`):** Override `PrintDocumentAdapter.onFinish()` to delete the decrypted `unlockedCopy` temp file and sweep orphaned `cacheDir/out-*.pdf` files on app startup.
3. **Add `POST_NOTIFICATIONS` permission flow (Android 13+/API 33+):** Declare `POST_NOTIFICATIONS` in `AndroidManifest.xml`, request it before starting `ReadAloudService`, and surface/log `ForegroundServiceStartNotAllowedException` instead of swallowing it (`ReadAloudService.kt:142`).
4. **Restrict `ACTION_VIEW` link schemes (`AppViewModel.kt:470-489`):** Enforce an explicit allowlist (`http`, `https`, `mailto`, `tel`) before dispatching `Intent.ACTION_VIEW` so malicious PDFs cannot prompt/open `file://`, `content://`, `intent://`, or custom app URIs.
5. **Decide & document OCR model delivery:** Either commit SHA-256-verified `text-detection.rten` and `text-recognition.rten` (and update `ATTRIBUTION.toml` + `pdfcraftLicences` with CC-BY-SA-4.0 notice) or provide an explicit user-triggered offline download/import flow and update `README.md` / `fetch-models.sh`.

### P1 — Quality, CI & Store Readiness
6. **Pin CI toolchain & GitHub Actions:** Pin Rust `1.95` in `.github/workflows/android.yml:44`, pin action tags to immutable SHAs, add `cargo xtask deny` and workspace-wide clippy for all crates linked by `pdfcraft-android`.
7. **Expand emulator matrix & verify API 31/36:** Test at least API 31 (`minSdk`) and API 36 (`targetSdk`) in CI, plus foldables/tablets.
8. **Hardware-back Digital ID storage & validate `ids.json` filenames (`DigitalIds.kt:60`):** Validate stored filenames remain confined to `filesDir/digital-ids/`, and evaluate Android Keystore wrapping or user-supplied encryption hardening.
9. **Fix ABI strategy decision:** Confirm whether `armeabi-v7a` is intentionally dropped or should be added back to `gradle.properties:11` / Play App Bundle splits.
10. **Verify `ai.storyteller.pdfcraft.png` icon licensing & regenerate `LICENCE_REPORT.md` / `SBOM.md`:** Confirm launcher icon is clean of trademark restrictions and sync license report with current `android-port` (`327` assets, accurate crate licenses).
11. **Remove Gradle `outputs.upToDateWhen { false }` defects (`app/build.gradle.kts:344,382`)** or replace with proper input declarations so incremental builds remain fast and deterministic.
12. **Validate Gradle distribution URL:** Re-enable `validateDistributionUrl=true` or document why `gradle-wrapper.properties` disables it.

### P2 — Product Architecture & Workstation Roadmap
13. **Adopt Material 3 Expressive & adaptive tablet layouts:** Add `WindowSizeClass` / dual-pane layouts, optional dynamic color (`dynamicLightColorScheme`/`dynamicDarkColorScheme`), and baseline profile strategy compatible with reproducible F-Droid builds.
14. **Design offline AI architecture:** Define on-device runtime (e.g., `rten`/ONNX CPU/NPU, model pack storage outside APK for F-Droid/Play limits, licensing gate, zero cloud calls).
15. **Add `catch_unwind` guard at `MobileSession::execute` (`apps/pdfcraft-android/src/lib.rs:608`):** Ensure any panic escaping a Rust automation tool converts cleanly to `MobileError` instead of aborting the Android JVM process.
16. **Expand localization beyond English/Spanish** (`values/` and `values-es/` only).
17. **Replace `SHA-1` thumbnail cache key hash (`LocalFiles.kt:194`) with `SHA-256`.**
18. **Evaluate F-Droid compatibility of `aws-lc-rs` / `prebuilt-nasm` (`crates/sign/Cargo.toml:45`)** and ensure building from source without prebuilt binaries works cleanly on F-Droid build servers.

---

## 9. Unresolved Risks

| Risk | Severity | Detail |
| :--- | :--- | :--- |
| **No native build/test execution in this environment** | High | Rust `cargo test`, `cargo clippy`, `cargo xtask deny`, Gradle unit tests, APK/AAB builds, and API 31–36 runtime tests could **not** be executed here; all runtime behavior beyond static code review is unverified. |
| **`android-port` diverges 78 files ahead of `v0.18.0-rc.1`** | High | Existing release-gate reports (`2026-11-03`) do not cover post-RC1 changes to `DigitalIds.kt`, `Forms.kt`, `VoiceRecorder.kt`, `lib.rs`, or `sound.rs`. |
| **Missing OCR models break Scan & OCR silently** | High | Builds succeed silently without `.rten` files; shipped APKs will fail OCR at runtime unless models are committed or downloaded. |
| **MPL-2.0 (`uniffi`) & F-Droid `aws-lc-rs` build constraints** | Medium–High | `deny.toml` excludes `MPL-2.0`, and `aws-lc-rs` enables `prebuilt-nasm` (which may violate F-Droid source-build checks if invoked on x86/ARM build hosts). |
| **Decrypted print temp file persistence & missing `POST_NOTIFICATIONS`** | Medium–High | Sensitive decrypted PDFs can remain in app cache after printing; Read Aloud notifications fail silently on Android 13+. |
| **Single-architecture / API-33-only CI blind spots** | Medium | API 31, 32, 34, 35, 36 behavior (edge-to-edge enforcement, predictive back, foreground service limits, 16 KB page-size alignment on Android 15+) is unverified. |
| **No offline AI inference stack beyond `ocrs`** | Medium | Product vision requires fully offline AI; no LLM, embedding, summarization, or Q&A runtime/models currently exist in the repository. |
| **`main` vs `android-port` branch split** | Low–Medium | `main` still has no `apps/pdfcraft-android/`, increasing merge drift risk against upstream `storytold/pdfcraft`. |
