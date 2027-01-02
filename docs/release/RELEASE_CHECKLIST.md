# PC-029: PdfCraft Release Checklist & `v0.18.0` Release Notes Draft

**Publishing Rule:** Do **not** upload, tag, or publish any release without explicit owner approval.

---

## 1. Pre-Release Checklist

### A. Verified in This Environment (Web Companion & Security/QA)
- [x] Application ID confirmed: `io.github.dikshant363.pdfcraft` (debug `.debug`).
- [x] Version synced in `package.json` (`0.18.0`).
- [x] Zero signing secrets or private keys committed (`.jks`, `.keystore`, `.p12`, `.pfx`, `.pem`, `.key`, `keystore.properties`, `local.properties` verified absent and added to `.gitignore`).
- [x] Offline-first default verified (AI discovery `false`, sync `enabled: false`, `uploadAuthorized: false`, zero cloud AI, zero hidden model downloads, zero console document logging).
- [x] Security & privacy audit complete (`docs/audit/PC-027_SECURITY_PRIVACY_AUDIT.md`, 14 findings fixed, 16/16 regression tests passing).
- [x] Dependency vulnerability check clean (`bun audit`: **0 vulnerabilities**, 179 packages).
- [x] Full Web automated test suite passing (**211 pass, 0 fail, 929 assertions** across 23 files).
- [x] Web production build verified (`npm run build`: `tsc --noEmit` 0 errors, `dist/` built in `6.96s` with SHA-256 manifest in `docs/release/PC-029_PRODUCTION_DISTRIBUTION.md`).
- [x] Live Chromium UI, responsive (`1440×900`, `1024×768`, `768×1024`, `390×844`), and DOM accessibility audit passed (`0` errors, `0` warnings, `0` unlabeled controls).
- [x] `512×512` PNG app icon present (`public/pdfcraft-icon-512.png`).
- [x] Play Store Data Safety & permissions draft prepared (`docs/release/PLAY_STORE_AND_PRIVACY.md`).
- [x] F-Droid reproducible metadata recipe draft prepared (`docs/release/FDROID_RECIPE.yml`).

### B. Required on Android / Rust CI Host Before Native Release (`NOT RUNNABLE` Here)
- [ ] Run `cargo test --workspace`, `cargo clippy`, `cargo deny check licenses advisories bans`, and `cargo xtask assets`.
- [ ] Resolve `uniffi` `MPL-2.0` `deny.toml` exception and `rsa = "=0.10.0-rc.18"` pre-release review.
- [ ] Verify Rust `catch_unwind` FFI guards and remove `outputs.upToDateWhen { false }` in `app/build.gradle.kts`.
- [ ] Build `foss` and `play` native Rust `.so` libs (`arm64-v8a`, `x86_64`) with NDK `29.0.14206865` and confirm `16 KB` ELF LOAD alignment (`readelf -lW`).
- [ ] Execute all 21 staged Kotlin unit tests (`./gradlew testDebugUnitTest`), Compose UI tests, and Android 12 (`API 31`) – Android 16 (`API 36`) phone & tablet instrumentation tests.
- [ ] Verify merged `foss` `AndroidManifest.xml` contains **zero** `android.permission.INTERNET` entries.
- [ ] Add `POST_NOTIFICATIONS` runtime handling for Android 13+ (`SEC-03`) and startup temp-file cleanup (`SEC-09`).
- [ ] Measure native cold startup, frame latency, `llama.cpp` tokens/sec, and battery consumption on physical Android hardware.
- [ ] Test upgrade path from previous signed build (confirm matching `applicationId`, signing cert, and DB migrations).
- [ ] Sign Play `.aab` and GitHub `.apk` artifacts strictly via CI secrets; publish `SHA256SUMS.txt` alongside GitHub release assets.
- [ ] Test F-Droid reproducible build comparison (`diffoscope` / `apksigner verify`).
- [ ] Capture final store screenshots (phone + tablet) and `1024×500` Play feature graphic; host public Privacy Policy URL.
- [ ] Confirm curated AI model catalog SHA-256 checksums (`src/ai/modelCatalog.ts`) are pinned to published release artifacts.
- [ ] Obtain **explicit owner approval** before uploading or publishing any release.

---

## 2. Draft Release Notes — `v0.18.0`

**Highlights**
- **Complete Offline Document Suite:** Read, edit, organize, annotate, fill forms, sign (PAdES-B-B / PKCS#7), scan, run offline OCR, and convert across PDF, DOCX, XLSX (41 formulas), PPTX, CSV, TSV, Markdown, HTML, RTF, ODT/ODS/ODP, EPUB, XML, and JSON.
- **Professional PDF Toolkit (PC-026):** Verified irreversible redaction (`content-scrub` and `rasterize-pages`), metadata cleanup with post-write verification, honest `PDF/A-2b` audit/prepare, structural accessibility checks, watermarks, page numbering, and safe batch rename with undo map.
- **Encrypted Local Backups (PC-025) & User-Managed Sync (PC-024):** Default-on `PBKDF2-SHA256` + `AES-256-GCM` `.pcbak` backups with selective restore; local-only sync default with optional WebDAV/Nextcloud/OAuth PKCE providers and hard exclusions for AI models and credentials.
- **Private On-Device AI (PC-021–PC-023):** Manual `.gguf` import, opt-in allowlisted Model Hub, local RAG with strict document isolation, crypto-random prompt fencing, and 14 offline assistant tasks.
- **Security & QA Hardening (PC-027–PC-028):** 14 security findings remediated (SSRF/IPv6 blocking, WebDAV redirect & checksum verification, case-insensitive archive XXE/DRM/encryption guards, strict `.gguf` allowlist, KDF/vault bounds, CMS signer validation) and verified by 211 passing Web tests with 0 known vulnerabilities.

**Known Limitations**
- Native Android APK/AAB, Rust `.so`, hardware Keystore, native `llama.cpp` inference benchmarks, and battery measurements must be verified on CI/physical Android hardware prior to store publication.
- PDF/A preparation is best-effort (`canClaimFullCertification = false` without external veraPDF and full font subset embedding).
- External cross-vendor signature interoperability testing (Acrobat, Foxit, Poppler `pdfsig`, EU DSS) is pending.
