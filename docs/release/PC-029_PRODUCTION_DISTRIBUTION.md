# PC-029: PdfCraft Production Distribution Guide

**Date:** 2027-01-02  
**Project / Application ID:** `io.github.dikshant363.pdfcraft` (debug suffix: `.debug`)  
**Platform Baseline:** Android 12+ (`minSdk = 31`, `targetSdk = 36`, `compileSdk = 37`); Web Companion (`pdfcraft-web@0.18.0`)  
**Publishing Gate:** **Nothing has been published or uploaded.** Explicit owner approval is required before uploading any release artifact to Google Play, F-Droid, or GitHub Releases.  
**Toolchain Honesty Note:** Web production artifacts (`dist/`) were actually built and checksummed in this container. Native Android `.aab`/`.apk` archives and Rust `.so` libraries are **`NOT RUNNABLE`** here (JDK/Gradle/Android NDK/Rust toolchains are absent).

---

## 1. Three Separate, Compliant Distribution Tracks

| Property | 1. Google Play Store (`play` / `full`) | 2. F-Droid (`foss`) | 3. Open-Source GitHub Releases (`github` / `foss`) |
| :--- | :--- | :--- | :--- |
| **Artifact Format** | Signed Android App Bundle (`.aab`) | Reproducible source build → F-Droid signed `.apk` (per-ABI or universal) | Signed `.apk`s (`arm64-v8a`, `x86_64`, optional universal) + Web `dist/` archive + `SHA256SUMS.txt` |
| **Application ID** | `io.github.dikshant363.pdfcraft` | `io.github.dikshant363.pdfcraft` *(note: use unique suffix if signing keys differ)* | `io.github.dikshant363.pdfcraft` |
| **Default Network Mode** | **Offline-first** (works with zero network) | **Strict Offline** (`INTERNET` omitted from merged `foss` manifest) | **Offline-first** (`foss` offline variant recommended; optional `full` variant disclosed) |
| **Proprietary SDKs / Billing / Ads / Trackers** | **None** | **None** (zero proprietary blobs; `AntiFeatures` avoided) | **None** |
| **AI Model Weights Bundled** | **None** (manual local `.gguf` import; opt-in download only in `full`) | **None** (manual local `.gguf` import only; zero auto-download) | **None** (manual local `.gguf` import; optional user-triggered Hub in `full`) |
| **Signing Mechanism** | Google Play App Signing (upload key stored strictly in CI secrets / hardware token, never committed) | Built from tagged source & signed by F-Droid build server (or reproducible comparison against upstream APK) | Release keystore injected strictly via CI secrets (`ANDROID_KEYSTORE_BASE64`, passwords via env vars — never committed) |
| **Recipe / Metadata** | `docs/release/PLAY_STORE_AND_PRIVACY.md` | `docs/release/FDROID_RECIPE.yml` | Tagged release + `SHA256SUMS.txt` + `NOTICE` + `LICENSE-MIT` + `LICENSE-APACHE` |

---

## 2. Production Configuration Review

- **Application ID & Namespace:** Standardized on `io.github.dikshant363.pdfcraft` (debug `.debug` suffix). Ensure pre-PC-021 policy mirror package names are unified under `io.github.dikshant363.pdfcraft.*` during Gradle wiring.
- **Versioning Policy:**
  - Web Companion (`package.json`): **`0.18.0`**.
  - Android `versionName`: Semantic Versioning (`MAJOR.MINOR.PATCH`, e.g., `0.18.0` matching Web companion at milestone release).
  - Android `versionCode`: Monotonically increasing integer (e.g., `MAJOR * 10000 + MINOR * 100 + PATCH`, giving `1800` for `0.18.0`; or ABI-prefixed scheme if shipping split APKs directly on GitHub). Never reuse or decrement `versionCode`.
- **Signing & Secrets Safety:**
  - Secret scan found **0** committed `.jks`, `.keystore`, `.p12`, `.pfx`, `.pem`, `.key`, `keystore.properties`, or `local.properties` files in the repository.
  - `.gitignore` updated in PC-029 to explicitly ignore `*.jks`, `*.keystore`, `*.p12`, `*.pfx`, `keystore.properties`, `local.properties`, `*.apk`, and `*.aab`.
  - Release signing must read credentials solely from environment variables / encrypted CI secrets.
- **Build Variants:**
  - `debug`: `.debug` suffix, debuggable, strict logging guard (no document content).
  - `release` (`foss` flavor): `minifyEnabled = true`, `shrinkResources = true`, zero `INTERNET` permission, reproducible build flags.
  - `release` (`play` / `full` flavor): `minifyEnabled = true`, `shrinkResources = true`, user-controlled opt-in network permissions strictly off by default (AI Hub `false`, Sync `false`).
- **ABI Packaging & Native Rust Libraries:**
  - Target ABIs: **`arm64-v8a`** (primary production Android 12+ devices) and **`x86_64`** (emulators / Chromebooks / CI). Decision on `armeabi-v7a` (legacy 32-bit) remains documented as optional prior to Play launch.
  - **16 KB ELF page-size alignment:** Required for Android 15/16+ (`targetSdk = 36`). Compile all native Rust `.so` artifacts with **NDK `29.0.14206865`** and verify every `.so` with `readelf -lW <lib>.so | grep LOAD` before upload.
  - Remove `outputs.upToDateWhen { false }` in `app/build.gradle.kts` (tracked from PC-007) for clean incremental/reproducible builds.
- **Dependency Licenses & Attribution:**
  - Web runtime deps (`package.json`, `bun audit` **0 vulnerabilities / 179 packages**): `react` (MIT), `react-dom` (MIT), `lucide-react` (ISC), `pdf-lib` (MIT), `pdfjs-dist` (Apache-2.0).
  - Repository license: Dual **`MIT OR Apache-2.0`** (`LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`).
  - Brand exception: ArtCraft name/wordmark/logos in `docs/brand/` are trademarks (`docs/brand/LICENSE-brand.txt`); forks must remove them.
  - **Native blocker:** Resolve `uniffi` `MPL-2.0` `deny.toml` exception and `rsa = "=0.10.0-rc.18"` pre-release review before final native release.
- **F-Droid Reproducibility Requirements:**
  - Pin exact Rust toolchain (`1.95`), NDK (`29.0.14206865`), Gradle wrapper SHA-256, and `Cargo.lock` (`--locked --offline` after vendor/fetch step).
  - Set `SOURCE_DATE_EPOCH` from the release commit timestamp.
  - Strip timestamps/host paths via `--remap-path-prefix` in `RUSTFLAGS` and Gradle `isPreserveFileTimestamps = false` / `isReproducibleFileOrder = true`.
  - Keep `foss` flavor free of proprietary Google Play Services, Firebase, crash-reporting SDKs, or remote font/model downloads.
- **Crash Handling:**
  - Zero third-party telemetry or crash-upload SDKs (privacy-first).
  - Rust engine entry points use `catch_unwind` guards (CI verification pending); Web companion uses structured error boundaries/try-catch with explicit user-recoverable messages and zero document content in errors.
- **Upgrade Compatibility:**
  - Preserve `applicationId` and signing certificate across upgrades (note: switching between F-Droid-signed and GitHub-signed APKs is incompatible unless reproducible signing matches).
  - All local schemas (`localStorage` versioned keys, IndexedDB stores `pdfcraft-security-db` / sync / backup, Room migrations on Android) preserve backward compatibility and never overwrite user documents silently.
  - Users can export an encrypted `.pcbak` backup (PC-025) before major upgrades.
- **App Icons & Visual Assets:**
  - Verified present: `public/pdfcraft-icon.png` (`17,292 B`) and `public/pdfcraft-icon-512.png` (`144,523 B`, Play Store `512×512` candidate).
  - Android adaptive icon (`mipmap-anydpi-v26` + monochrome Android 13+ themed icon) and store screenshots remain on the CI asset checklist below.

---

## 3. Actual Verified Build Artifacts (Web Companion `dist/`)

Built cleanly via `npm run build` (`tsc --noEmit && vite build`, `6.96s`, **0 errors**):

| Artifact Path | Size | SHA-256 |
| :--- | :--- | :--- |
| `dist/index.html` | `887 B` (`0.41 kB` gzip) | `7b0c930ac6f31a8a7f86a4c195e200d9d81ecef0b461d9b2687ad78d2548c6a9` |
| `dist/assets/index-CwIVsjJY.css` | `92.74 kB` (`15.33 kB` gzip) | `057484804dc2fdfee1ab6ac60ed16d8a51f7ccb87c76c7c132925eab48824339` |
| `dist/assets/index-DARSbXHK.js` | `3,021.32 kB` (`800.07 kB` gzip) | `e144a6275d133b6b9f326de6512716162b5efe08577287d30957caa96eaf6afb` |
| `dist/assets/pdf.worker-BgryrOlp.mjs` | `2,209.73 kB` | `7c237f83fa56bce645d8af51d183c9c56ba7b2d2928ff42754dc7020bea36323` |
| `dist/pdfcraft-icon.png` | `17,292 B` | `1933bbeaea290497facd328e917dafcc433d0c0caa9f1e207aa45ac1e430898c` |
| `dist/pdfcraft-icon-512.png` | `144,523 B` | `dea8010a8b41011aba054d3bfb8b790da57bc958c60869f508e1bbd288d3f280` |
| `dist/fonts/Inter-Regular.ttf` | `411,640 B` | `40d692fce188e4471e2b3cba937be967878f631ad3ebbbdcd587687c7ebe0c82` |
| `dist/fonts/Inter-Medium.ttf` | `417,300 B` | `97ad806f526e41546d46365bb3a393145f75b7b1568913db74549ad8b8dba872` |
| `dist/fonts/Inter-SemiBold.ttf` | `419,744 B` | `78a843fade9d4612a5567302fb595b56976eb5fcebf4fea5a5912d638bafcde3` |
| `dist/fonts/DancingScript.ttf` | `133,636 B` | `21808625578fe8d8cd10cb684be546dca077b27cd03a53a2f1ec11dc743c924c` |
| `dist/fonts/OFL-Inter.txt` | `4,380 B` | `262481e844521b326f5ecd053e59b98c8b2da78c8ee1bdbb6e8174305e54935a` |
| `dist/fonts/OFL-DancingScript.txt` | `4,443 B` | `6f090277c00af96651ce6dbcc38ff1591047a3bffef486e80b6a32e8276a8201` |

*Optimization note (non-blocking):* Vite flags `dist/assets/index-DARSbXHK.js` (`> 500 kB`) — consider code-splitting lazy workspaces (`manualChunks`) in a future release.

---

## 4. Remaining Blockers Before Store / Public Android Release

| Blocker | Severity | Owner / Environment |
| :--- | :--- | :--- |
| Native Android `.aab`/`.apk` build, signing & R8/ProGuard verification | **Release Blocker** | Android CI host (JDK 17, Gradle, Android SDK `compileSdk 37`, NDK `29.0.14206865`) |
| Rust `.so` compilation, `16 KB` ELF alignment check (`readelf -lW`), `catch_unwind` verification, and `cargo test` | **Release Blocker** | Rust CI host (`rustc 1.95`, `cargo-ndk`) |
| Execute all 21 Kotlin unit test suites, Compose UI tests, and Android 12–16 device/tablet matrix | **Release Blocker** | Android CI / physical device lab |
| Resolve `uniffi` MPL-2.0 `deny.toml` exception & `rsa = "=0.10.0-rc.18"` pre-release review | **Release Blocker** | Legal/license review + Rust CI |
| Add `POST_NOTIFICATIONS` handling on Android 13+ (`ReadAloudService`, prior `SEC-03`) & startup temp cleanup (`SEC-09`) | **High / Medium** | Android native codebase |
| Capture final Play Store & F-Droid phone/tablet screenshots + `1024×500` feature graphic | **Store Blocker** | Release marketing / Android emulator |
| Pin release SHA-256 checksums for every curated model in `src/ai/modelCatalog.ts` | **Medium** | Release engineering |
| Verify public privacy policy URL & Play Console Data Safety form | **Store Blocker** | Repository owner (before submitting to Play Console) |
| Confirm `release` signing key generation & backup (never commit) + owner approval before publishing | **Release Blocker** | Repository owner |
