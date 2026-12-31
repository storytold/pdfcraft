# PdfCraft Android — Dependency, Model & License Audit

**Source Audited:** `https://github.com/dikshant363/pdfcraft-android` (`android-port` @ `8cd630a77f63afe150b1f53cf07d1d942758f4c6`)  
**Policy Reference:** `AGENTS.md §1` (asset policy), `deny.toml` (cargo-deny policy), `ATTRIBUTION.toml` (`327` `[[asset]]` entries), Google Play & F-Droid distribution requirements.

---

## 1. Project License

- **Repository dual license:** `MIT OR Apache-2.0` (`Cargo.toml:10`, `LICENSE-MIT`, `LICENSE-APACHE`).
- **Workspace crates:** Inherit `MIT OR Apache-2.0`.

---

## 2. Android / Gradle Dependencies (`apps/pdfcraft-android/android/gradle/libs.versions.toml`)

All Android runtime dependencies are Apache-2.0 (permissive, Play & F-Droid compatible; `junit` is EPL-1.0 test-only):

| Dependency | Version | Purpose | License | Risk / Note |
| :--- | :--- | :--- | :--- | :--- |
| AGP | `9.2.1` | Android Gradle Plugin | Apache-2.0 | Modern; verify Gradle 9.6.1 compatibility on CI. |
| Kotlin | `2.3.21` | Language & compiler | Apache-2.0 | Current. |
| Compose BOM | `2026.09.00` | UI toolkit | Apache-2.0 | No Material 3 Expressive APIs currently used. |
| `androidx.core:core-ktx` | `1.17.0` | AndroidX core helpers | Apache-2.0 | Current. |
| `androidx.lifecycle:*` | `2.9.4` | ViewModel / Compose lifecycle | Apache-2.0 | Current. |
| `androidx.activity:activity-compose` | `1.11.0` | Edge-to-edge / Activity integration | Apache-2.0 | Current. |
| `kotlinx-coroutines-android` | `1.10.2` | Structured concurrency | Apache-2.0 | Current. |
| `androidx.exifinterface` | `1.4.1` | Scan image orientation | Apache-2.0 | Current. |
| `net.java.dev.jna:jna` (AAR) | `5.19.1` | UniFFI native bindings runtime | Apache-2.0 (dual-licensed LGPL-2.1+ OR Apache-2.0) | Verify Apache-2.0 election is documented in in-app Licences screen. |
| `junit` / `androidx.test.*` / `espresso` | `4.13.2` / `1.2.1`–`1.6.2` / `3.6.1` | Testing only | EPL-1.0 / Apache-2.0 | Not bundled in release APK. |

**Distribution metadata flags (`app/build.gradle.kts`):**
- `vcsInfo { include = false }` (line 295) — good for reproducible builds.
- `dependenciesInfo { includeInApk = false; includeInBundle = false }` (lines 300–303) — good for F-Droid (removes encrypted Google Play dependency blob).
- `ArtProfile` tasks disabled (lines 393–395) — ensures byte-identical APKs across hosts at the cost of slower cold start.
- **Defect:** `gradle/wrapper/gradle-wrapper.properties` sets `validateDistributionUrl=false` despite including `distributionSha256Sum`. Re-enable URL validation unless strictly needed by F-Droid build tooling.

---

## 3. Rust Workspace & Android Bridge Dependencies

- **Lockfile scale:** **831** `[[package]]` entries in `Cargo.lock`.
- **Android bridge (`apps/pdfcraft-android/Cargo.toml` & `bindgen/Cargo.toml`):**
  - `uniffi = "=0.32.2"` (**MPL-2.0**) — **POLICY CONFLICT** (see §4).
  - `android_logger = "0.15"` (Android target only, MIT/Apache-2.0).
  - `lopdf` (patched via `vendor/lopdf`), `serde_json`, `thiserror`, `log` (MIT/Apache-2.0).
- **Security-critical / notable native crates:**
  - `aws-lc-rs = "1.18.2"` (`crates/sign/Cargo.toml:45`, `features = ["aws-lc-sys", "prebuilt-nasm"]`) — Apache-2.0/ISC/OpenSSL; **F-Droid risk:** `prebuilt-nasm` may trigger F-Droid source-only build scanners if pulled into Android builds; verify Android cross-compile path builds cleanly without prebuilt binaries.
  - `rsa = "=0.10.0-rc.18"` (`crates/sign/Cargo.toml:33`, `features = ["std", "hazmat"]`) — **pre-release RC**; claimed verification-only on native targets (see `deny.toml:48-52`).
  - `boa_engine = "0.22.0"` (`crates/js/Cargo.toml:14,20`) — JavaScript interpreter; **verified license is `Unlicense OR MIT`** (per crates.io). `docs/releases/v0.18.0-rc.1/SBOM.md:56` and `LICENCE_REPORT.md` incorrectly list it as `MIT OR Apache-2.0`.
  - `ocrs = "0.13.1"` & `rten = "0.26.0"` (`crates/ocr/Cargo.toml:15-16`) — MIT/Apache-2.0 runtime engines for OCR.
  - `hayro` (`0.7.1`), `hayro-syntax` (`0.7.2`), `hayro-interpret`, `hayro-cmap`, `hayro-jbig2`, `hayro-postscript`, `vello_common`, `vello_cpu` — patched locally under `vendor/`.
- **Pinned git dependencies (`Cargo.toml:16-27,131-145`, `deny.toml:37-43`):**
  - `storytold/craft-libs` (`rev = 787a7a0f972fd1d7a7618fdbeca3a5267a0407ff`)
  - `storytold/egui` (`rev = 6d518fc799681571963842f95b55a6b68431b15a`)
  - `storytold/winit` (`rev = a517b3846ee8457d84ee4975110bfda6797c44dc`)
  - `storytold/winprint.rs` (allowed in `deny.toml:39`, Windows-only)

---

## 4. `deny.toml` Policy vs Actual Dependencies

### CRITICAL Policy Conflict: `uniffi` (`MPL-2.0`)
- `deny.toml:10-22` allowlists **only**: `MIT`, `MIT-0`, `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `BSL-1.0`, `CC0-1.0`.
- `MPL-2.0` is **not** allowlisted and has **no** `[[licenses.exceptions]]` entry.
- `apps/pdfcraft-android/Cargo.toml` depends directly on `uniffi = "=0.32.2"` (**MPL-2.0**), which is excluded from `default-members` (`Cargo.toml:5`), explaining why default desktop `cargo xtask deny` can miss it unless run with `--workspace` or `-p pdfcraft-android`.
- **Also missing from in-app Licences screen (`app/build.gradle.kts:364-375`):** `pdfcraftLicences` copies `OFL-Inter.txt`, `LICENSE-lucide.txt`, `OFL-DancingScript.txt`, and `LICENSE-foxit.txt` (plus static `LICENSE-adobe-cmaps.txt`), but does **not** include `MPL-2.0` text for UniFFI or Apache-2.0/MIT attribution notices for JNA / Rust dependencies.

### Ignored Security Advisories (`deny.toml:47-64`)
| Advisory | Crate | Reason Cited | Relevance to Android |
| :--- | :--- | :--- | :--- |
| `RUSTSEC-2023-0071` | `rsa` (`0.10.0-rc.18`) | Verification only (Marvin timing attack affects private-key ops); `aws-lc-rs` handles RSA signing on native. | **Verify** no Android code path reaches `rsa` private-key ops. |
| `RUSTSEC-2024-0370` | `proc-macro-error` | Unmaintained compile-time proc macro via Windows `winprint`. | Desktop Windows only (not linked in Android). |
| `RUSTSEC-2026-0370` | `zvariant` | Unmaintained; Linux a11y stack via `accesskit_unix`. | Desktop Linux only (not linked in Android). |
| `RUSTSEC-2026-0371` | `zbus_names` | Unmaintained; Linux a11y stack via `accesskit_unix`. | Desktop Linux only (not linked in Android). |
| `RUSTSEC-2026-0372` | `zvariant_derive` | Unmaintained; Linux a11y stack via `accesskit_unix`. | Desktop Linux only (not linked in Android). |

### License Exceptions (`deny.toml:68-78`)
- `epaint_default_fonts`: `OFL-1.1`, `Ubuntu-font-1.0` (desktop egui fonts; not Android UI).
- `webpki-root-certs`: `CDLA-Permissive-2.0` (build-dep via `winprint`; verify excluded from Android graph).

---

## 5. Assets & Bundled Fonts Audit

- **`ATTRIBUTION.toml`:** Contains **327** `[[asset]]` entries (`docs/releases/v0.18.0-rc.1/LICENCE_REPORT.md` is stale and cites 323).
- **Bundled in Android APK (`app/build.gradle.kts:354-388`):**
  - `Inter` (`Regular`, `Medium`, `SemiBold`) — **OFL-1.1** (`assets/fonts/`).
  - `Lucide` icons — generated from `assets/icons/*.svg` into `LucideIcons.kt` — **ISC / MIT**.
  - `Foxit` standard-14 substitute fonts (`vendor/hayro-interpret/assets/*.pfb`) — **BSD-3-Clause** (Foxit/PDFium).
  - `Adobe CMap` technical data (`hayro-cmap`) — **BSD-3-Clause** (explicitly permitted non-visual technical data per `AGENTS.md §1.1`; notice in `app/src/main/assets/licences/LICENSE-adobe-cmaps.txt`).
  - **Launcher icon check:** `app/build.gradle.kts:356` bundles `assets/app-icon/hicolor/512x512/apps/ai.storyteller.pdfcraft.png`. Confirm with project owner that this icon does not fall under `LicenseRef-Storyteller-Trademark` restrictions (`AGENTS.md §1.2`) if forks/F-Droid distribute it.

---

## 6. AI / OCR Model Audit

| Model File | Expected Path | Present in Repo? | SHA-256 (from `fetch-models.sh`) | License | Source |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `text-detection.rten` | `assets/models/text-detection.rten` | **NO (Missing)** | `f15cfb56bd02c4bf478a20343986504a1f01e1665c2b3a0ad66340f054b1b5ca` | **CC-BY-SA-4.0** | `robertknight/ocrs-models` (trained on HierText) |
| `text-recognition.rten` | `assets/models/text-recognition.rten` | **NO (Missing)** | `e484866d4cce403175bd8d00b128feb08ab42e208de30e42cd9889d8f1735a6e` | **CC-BY-SA-4.0** | `robertknight/ocrs-models` (trained on HierText) |
| **Offline LLM / AI models** | None | **NO** | — | — | None integrated in repo |

**Compliance notes for CC-BY-SA-4.0 & F-Droid:**
- `CC-BY-SA-4.0` is an allowed license under `AGENTS.md §1.2`, provided the full license text and attribution are bundled (`fetch-models.sh` downloads `https://creativecommons.org/licenses/by-sa/4.0/legalcode.txt`, verified by SHA-256 `28a9529c7d0bb4dc51f4bf5c116a3d16ef247a052f7591466768ddf563fd1cf5`).
- F-Droid prohibits network downloads during build: models must either be committed (with `ATTRIBUTION.toml` entries), fetched by F-Droid's `srclibs`/build metadata cleanly, or offered via an explicit user-triggered in-app download (not silent).
- **Important:** Check `pdfcraft-ocr` (`crates/ocr/src/lib.rs:54,361`): supports `.rten` pairs (`text-detection.rten` + `text-recognition.rten`); `rten 0.26.0` also compiles `onnx_format`, though pair detection checks both names.

---

## 7. Web Workspace Dependencies (`/app/applet`)

*(Separate from the Android/Rust repository — covers only the temporary web runtime port in this AI Studio sandbox.)*

- Runtime packages (`package.json`, unchanged through **PC-011** — **0 new dependencies added**):
  - `react` `^18.3.1` — **MIT**
  - `react-dom` `^18.3.1` — **MIT**
  - `pdfjs-dist` `^4.10.38` — **Apache-2.0**
  - `pdf-lib` `^1.17.1` — **MIT**
  - `lucide-react` `^0.468.0` — **ISC**
- PC-011 cryptographic primitives (`src/security/*`): **zero third-party crypto packages** — ASN.1 DER, X.509 v3, CMS/PKCS#7, PAdES-B-B (`signingCertificateV2`), PDF incremental `/ByteRange` signing/verification, and AES-256-GCM `.pcvault` envelopes use contributor-original TypeScript (`MIT OR Apache-2.0`) and browser-native Web Crypto (`crypto.subtle`).
- No Adobe assets, fonts, or proprietary icons were added (`AGENTS.md §1` compliant).
- `bun audit` executed 2026-12-30: **0 vulnerabilities** (`checked 179 packages` in `207.00ms`). Note: verify `npm audit` / `bun audit` again on release CI because no lockfile packages changed in PC-011.
