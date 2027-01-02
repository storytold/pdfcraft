# PdfCraft — Release Readiness Verdict (PC-031)

**Assessment Date:** 2027-01-02  
**Target Version Reviewed:** `0.18.0` (`pdfcraft-web` / `io.github.dikshant363.pdfcraft` `versionCode: 1800`)  
**Publishing Status:** **NOTHING PUBLISHED, TAGGED, UPLOADED, OR PUSHED.**

> **Final Verdict: NOT PRODUCTION-READY for Google Play Store, F-Droid, or GitHub Native Android Releases.**  
> **Web Companion (`dist/`):** **Ready for Internal Beta / Preview Hosting** (with disclosed limitations: large single JS chunk, read-only extended text UI, synthetic 5×7 OCR, deterministic RAG assistant, `.pcvault` password wrapper).

---

## 1. Release Gate Scorecard by Track

| Release Gate | Web Companion (`dist/`) | Google Play (`play`/`full`) | F-Droid (`foss`) | GitHub Releases (`github`/`foss`) |
| :--- | :---: | :---: | :---: | :---: |
| TypeScript & Vite Production Build | **PASS** (`0` errors, `6.6M` checksummed) | N/A | N/A | N/A |
| Automated Unit & Integration Tests | **PASS** (`218/218`, `1,066` assertions) | **BLOCKED** (`21` `.kt` tests `NOT RUNNABLE`) | **BLOCKED** | **BLOCKED** |
| Rust Engine & FFI (`crates/*`, `cargo test`, `cargo-fuzz`) | N/A | **BLOCKED** (`crates/` absent) | **BLOCKED** | **BLOCKED** |
| Dependency Vulnerability Scan | **PASS** (`bun audit`: `0` vulns / `179` pkgs) | **BLOCKED** (`cargo-audit`/`cargo-deny` pending) | **BLOCKED** | **BLOCKED** |
| Manifest & Permissions Compliance (`SEC-03`, zero `INTERNET` in `foss`) | **PASS** (zero outbound calls on load) | **BLOCKED** (`AndroidManifest.xml` absent) | **BLOCKED** (`foss` flavor unverified) | **BLOCKED** |
| 16 KB ELF Page Alignment (`arm64-v8a` / `x86_64`) | N/A | **BLOCKED** | **BLOCKED** | **BLOCKED** |
| Signing, Keystore Hygiene & Reproducibility | **PASS** (0 secrets in repo) | **BLOCKED** (CI keystore signing unrun) | **BLOCKED** (commit SHA & repro build pending) | **BLOCKED** (signed `.apk` + `SHA256SUMS.txt` pending) |
| Physical Device Matrix (Android 12–16, Phone/Tablet) | **Partial** (Chromium responsive only) | **BLOCKED** | **BLOCKED** | **BLOCKED** |
| License & Asset Governance (`ATTRIBUTION.toml`, `MPL-2.0`, `rsa` RC) | **PARTIAL** (`ATTRIBUTION.toml` missing here; `OFL` fonts ok) | **BLOCKED** | **BLOCKED** | **BLOCKED** |
| Curated AI Model SHA-256 Pins | **OPEN** (`0/11` pinned) | **OPEN** | N/A (`foss` offline import) | **OPEN** |
| Cross-Vendor Office & PDF/A Interop | **OPEN** (not run) | **OPEN** | **OPEN** | **OPEN** |
| Store Assets, Screenshots & Privacy Declaration Review | N/A | **OPEN** (draft only) | **OPEN** (`FDROID_RECIPE.yml` draft) | **OPEN** (draft release notes) |
| Explicit Owner Approval to Publish/Push | **REQUIRED** | **REQUIRED** | **REQUIRED** | **REQUIRED** |

---

## 2. Hard Release Blockers (Must Clear Before Native Ship)

1. **Missing Native Build & Source Tree:** Merge/run verification inside the authoritative repository containing `crates/`, `app/build.gradle.kts`, `AndroidManifest.xml`, `MainActivity.kt`, and Compose feature screens.
2. **Rust & Android CI Verification:** Execute `cargo test --workspace`, `cargo-fuzz`, `cargo xtask ci`, `cargo xtask assets`, `./gradlew testDebugUnitTest`, Compose UI tests, instrumentation tests, and 16 KB ELF alignment checks.
3. **Security & Compliance Sign-Offs:**
   - Fix `SEC-03` (`POST_NOTIFICATIONS` manifest + API 33+ runtime permission) and verify `android:allowBackup="false"` / `dataExtractionRules`.
   - Confirm `INTERNET` permission is **absent** from `foss` / F-Droid builds.
   - Resolve `uniffi` `MPL-2.0` `deny.toml` policy exception and `rsa = "=0.10.0-rc.18"` pre-release review.
   - Verify `ATTRIBUTION.toml` / `ATTRIBUTION.md` pass `cargo xtask assets` on the monorepo.
4. **Hardware & Interop Verification:** Test Android 12–16 phones and tablets (ARM64 + x86_64), CameraX capture, StrongBox/TEE Digital ID wrapping, real Tesseract 5 OCR (`eng`/`hin`/`guj`), native `llama.cpp` tok/s & thermals, live WebDAV/OAuth sync, and MS Office / LibreOffice / Acrobat round-trip interop.
5. **Model Catalog Integrity & Redirect Hardening:** Populate pinned `expectedSha256` values in `src/ai/modelCatalog.ts` and harden `modelPipeline.ts` redirect checks before advertising SHA-256 verification on curated downloads.
6. **Final Release Packaging & Explicit Authorization:** Produce signed `.aab`/`.apk` artifacts with zero committed credentials, complete Play Store screenshots & final Data Safety check, pin the F-Droid release commit SHA, and obtain explicit owner approval prior to uploading or pushing.

---

## 3. Recommended Web Preview Checklist (If Hosting `dist/` as Internal Beta)

- Host `dist/` over HTTPS (ensuring `crypto.subtle` is available for `PBKDF2`, `AES-GCM`, and `SHA-256`).
- Serve proper MIME type for `*.mjs` (`application/javascript`) so `pdf.worker-BgryrOlp.mjs` loads cleanly.
- Clearly display beta/companion disclosures (`.pcvault` vs ISO PDF password encryption, 5×7 dot-matrix OCR, deterministic RAG assistant, read-only extended formats).
- Track code-splitting of `index-*.js` (`3.02 MB`) before broad mobile-web rollout.
