# PdfCraft Android — Security Audit

**Source Audited:** `https://github.com/dikshant363/pdfcraft-android` (`android-port` @ `8cd630a77f63afe150b1f53cf07d1d942758f4c6`)  
**Scope:** Static security review of `AndroidManifest.xml`, Kotlin/Compose storage & intent handling, UniFFI bridge (`apps/pdfcraft-android/src/`), security-sensitive Rust crates (`crates/js`, `crates/sign`), release signing, and CI supply-chain configuration.  
**Note:** No exploit execution or dynamic Android testing was possible in this Node.js audit container.

---

## 1. Threat Model

PdfCraft Android opens arbitrary, untrusted PDF documents from external sources (`VIEW`/`SEND` intents, SAF pickers, email/messaging apps), parses complex object/font/image/audio streams in native Rust code, executes embedded form JavaScript/FormCalc, stores user Digital IDs (`.p12`/`.pfx`), prints/shares documents via system frameworks, and ships unsigned reproducible builds for F-Droid alongside signed builds for Google Play.

Primary assets to protect:
- User document confidentiality (especially password-protected PDFs).
- User Digital ID private keys (`.p12`/`.pfx` files).
- Process stability & memory safety when parsing malformed PDFs.
- Device integrity when opening links or running embedded scripts from PDFs.
- Build & release supply chain integrity.

---

## 2. Findings Summary

| ID | Severity | Area | Finding | Location |
| :--- | :--- | :--- | :--- | :--- |
| SEC-01 | **High** | Data Exposure | Decrypted temporary PDF written for printing is never deleted after printing completes | `AppViewModel.kt:587-600`, `MainActivity.kt:172-193` |
| SEC-02 | **High** | Intent Handling | External link confirmation opens arbitrary URI schemes via `Intent.ACTION_VIEW` without allowlist | `AppViewModel.kt:470-489` |
| SEC-03 | **Medium** | Permissions / UX | Missing `POST_NOTIFICATIONS` permission on Android 13+ (`targetSdk = 36`); `startForegroundService` failures silently swallowed | `AndroidManifest.xml`, `ReadAloudService.kt:140-143` |
| SEC-04 | **Medium** | Key Storage | Digital ID `.p12`/`.pfx` files stored directly on app-private disk without Android Keystore wrapping or `ids.json` filename confinement check | `DigitalIds.kt:27-79` (line 60) |
| SEC-05 | **Medium** | FFI Panic Safety | `MobileSession::execute` does not wrap automation dispatch in a `catch_unwind` boundary | `apps/pdfcraft-android/src/lib.rs:608`, `crates/automation/src/dispatch.rs:46` |
| SEC-06 | **Medium** | Supply Chain / CI | Floating GitHub Action tags (`@v4`/`@v2`), unpinned Rust `stable`, and `validateDistributionUrl=false` in Gradle wrapper | `.github/workflows/android.yml:44`, `gradle-wrapper.properties` |
| SEC-07 | **Medium** | Crypto / Policy | `rsa = "=0.10.0-rc.18"` pre-release crate carries ignored timing-attack advisory (`RUSTSEC-2023-0071`); `uniffi` MPL-2.0 conflicts with `deny.toml` | `crates/sign/Cargo.toml:33`, `deny.toml:10-22,48-52` |
| SEC-08 | **Low** | Hashing | Thumbnail cache key uses `SHA-1` instead of `SHA-256` | `LocalFiles.kt:194` |
| SEC-09 | **Low** | Code Hygiene | Dead `SDK_INT >= Q` check in `ReadAloudService` (`minSdk = 31`), and `cacheDir` accumulates temp files (`out-*`, `voice-*`, `sign-*`, `new-id-*`, `dup-*`) without startup cleanup | `ReadAloudService.kt:77`, `AppViewModel.kt:1014,1032,1196,1341,2057,2630` |
| SEC-10 | **Low** | Path Confinement | `DocumentFiles.kt:37` checks `f.canonicalPath.startsWith(context.filesDir.canonicalPath)` without trailing `File.separator` (prefix-boundary weakness) | `DocumentFiles.kt:37` |

---

## 3. Detailed Findings & Remediation

### SEC-01 — Decrypted Print Temp File Persistence (High)
- **Evidence:** `AppViewModel.kt:581-599` creates `out = tempFile("pdf")` (`cacheDir/out-<nanoTime>.pdf`), invokes `doc_unprotect` + `doc_save`, and sends `out` to `MainActivity.print()` (`MainActivity.kt:172-193`). The `PrintDocumentAdapter` only overrides `onLayout` and `onWrite`; it **never** overrides `onFinish()` to delete `out`. No startup cache sweep exists for `out-*.pdf`.
- **Impact:** Unencrypted copies of password-protected documents linger indefinitely in app cache until OS storage eviction.
- **Fix:** Pass a `isTemp: Boolean` flag to `MainActivity.print()`; delete the file inside `PrintDocumentAdapter.onFinish()` (and on `pm.print` failure). Add a startup sweep in `PdfcraftApplication` for orphaned `out-*.pdf`, `new-id-*.p12`, `voice-*.wav`, `sign-*.png`, and `dup-*.pdf` files.

### SEC-02 — Unvalidated URI Schemes in Link Handling (High)
- **Evidence:** `AppViewModel.kt:470-489` immediately fires `Intent(Intent.ACTION_VIEW, parsed)` for `mailto:` and `tel:`, and shows `linkPrompt` for **every other scheme** (`else -> linkPrompt = uri`). On confirmation (`answerLink`), `Intent(Intent.ACTION_VIEW, Uri.parse(uri))` runs without checking scheme.
- **Impact:** A crafted PDF could induce the user to open `intent://`, `file://`, `content://`, or custom app deep-link schemes targeting other installed apps or browsers.
- **Fix:** Restrict `ACTION_VIEW` to an explicit scheme allowlist (`http`, `https`, `mailto`, `tel`). Reject or display as plain non-clickable text any other scheme. Verify `Uri.parse` cannot yield null/malformed hosts for `http`/`https`.

### SEC-03 — `POST_NOTIFICATIONS` & Swallowed Foreground Service Error (Medium)
- **Evidence:** `AndroidManifest.xml` declares `FOREGROUND_SERVICE` and `FOREGROUND_SERVICE_MEDIA_PLAYBACK` (lines 16–17) with `targetSdk = 36`, but omits `POST_NOTIFICATIONS`. `ReadAloudService.kt:142` wraps `context.startForegroundService(i)` in `runCatching` with no error reporting or fallback.
- **Impact:** On Android 13+, Read Aloud media notifications are blocked without permission; on Android 12+, background start restrictions (`ForegroundServiceStartNotAllowedException`) fail silently.
- **Fix:** Declare `POST_NOTIFICATIONS`, request it at runtime when starting Read Aloud (gracefully degrading to in-app controls if denied), and log/surface start failures instead of discarding them.

### SEC-04 — Digital ID Storage & Index Path Validation (Medium)
- **Evidence:** `DigitalIds.kt:27-79` stores `.p12`/`.pfx` files in app-private `filesDir/digital-ids/` with a JSON index (`ids.json`). Passwords are **not** stored (good practice). However, `DigitalIds.kt:60` constructs `File(root, o.optString("file"))` without verifying the resolved canonical path stays inside `root`. No Android Keystore wrapping is used.
- **Impact:** Local backup/root tampering or malformed `ids.json` could escape the `digital-ids` directory; raw `.p12` files rely solely on their own PKCS#12 password and OS file sandbox.
- **Fix:** Enforce canonical path confinement (`target.canonicalPath.startsWith(root.canonicalPath + File.separator)`). On API 31+, consider wrapping imported PKCS#12 files or optional saved passwords with Android Keystore / `BiometricPrompt` without breaking portability.

### SEC-05 — Missing `catch_unwind` at `MobileSession::execute` (Medium)
- **Evidence:** `apps/pdfcraft-android/src/sound.rs:84` and parts of `crates/engine` / `crates/render` wrap untrusted parsing in `catch_unwind`, and both `lib.rs:14` and `sound.rs:2` enforce `#![forbid(unsafe_code)]` plus `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, ...)]`. However, `MobileSession::execute` (`lib.rs:608`) delegates to `Automation::call` (`crates/automation/src/dispatch.rs:46`), where no direct `catch_unwind` guard was observed.
- **Impact:** An unexpected panic inside any of the downstream crates invoked via `execute` could abort the entire Android app process rather than returning a structured error.
- **Fix:** Wrap `MobileSession::execute` (and `file_thumbnail` / `digital_id_info`) in `catch_unwind(AssertUnwindSafe(...))` returning `MobileError::Internal`.

### SEC-06 — CI & Build Wrapper Supply-Chain Hardening (Medium)
- **Evidence:** `.github/workflows/android.yml:44` installs floating `stable` Rust instead of pinning `1.95` (`Cargo.toml:11`). Actions are referenced by mutable tags (`@v4`, `@v2`). `gradle-wrapper.properties` includes `distributionSha256Sum` but sets `validateDistributionUrl=false`.
- **Fix:** Pin Rust `1.95`, pin GitHub Actions to immutable commit SHAs, re-enable `validateDistributionUrl=true`, and run `cargo xtask deny` + clippy across all workspace crates linked by `pdfcraft-android`.

### SEC-07 — Cryptographic Dependency Review (Medium)
- **Evidence:** `crates/sign/Cargo.toml:33,45` uses `rsa = "=0.10.0-rc.18"` (pre-release, `RUSTSEC-2023-0071` ignored in `deny.toml:52`) alongside `aws-lc-rs = "1.18.2"` (`features = ["aws-lc-sys", "prebuilt-nasm"]`).
- **Assessment:** `deny.toml` documents that `rsa` is strictly verification-only while `aws-lc-rs` handles RSA private-key signing. Because no Rust build ran here, **verify via cargo tree and code audit** on a Rust host that no Android signing code path touches `rsa` private-key APIs, and plan migration off the `-rc` release once stable `rsa` ships.

---

## 4. Positive Security Controls Already Present

- **No `INTERNET` permission requested:** App is strictly offline by manifest design (`AndroidManifest.xml`), eliminating remote exfiltration and telemetry risk.
- **No storage permission requested:** Uses Android SAF pickers and MediaStore (`AndroidManifest.xml:4-5`).
- **No `CAMERA` permission requested:** Delegates scanning to system `IMAGE_CAPTURE` (`AndroidManifest.xml:11-13`).
- **Backups disabled:** `android:allowBackup="false"` (`AndroidManifest.xml:21`).
- **Non-exported internal components:** `ReadAloudService` (`line 59`) and `FileProvider` (`line 66`) are `exported="false"`; `file_paths.xml` limits sharing to `cache/share/` and `cache/camera/`.
- **Strict Rust memory & panic lints:** Workspace-level `unsafe_code = "forbid"` (`Cargo.toml:96`) and bridge-level `unwrap_used`/`expect_used`/`panic` denials (`lib.rs:14-15`).
- **Sandboxed PDF JavaScript:** `crates/js` (`boa_engine 0.22.0`) exposes no filesystem, network, or timer APIs; enforces `MAX_SCRIPT_BYTES = 256 KiB`, `MAX_BRACKET_DEPTH = 64`, `MAX_PREFIX_RUN = 64`, `MAX_CONDITIONALS = 4096`, `MAX_ARRAY_LENGTH = 1 MiB`, and recursion limits (`crates/js/src/run.rs:7-203`). FormCalc (`crates/js/src/formcalc.rs`) enforces step, loop, recursion (`8..=128`), and timeout bounds.
- **Hardened release signing guard:** Refuses silent fallback to the debug keystore unless `-Ppdfcraft.unsigned=true` or `-Ppdfcraft.allowDebugSignedRelease=true` is explicitly supplied (`app/build.gradle.kts:53-58,254-276,306-317`).
- **Atomic metadata persistence:** `RecentFiles.kt` and `UserBookmarks.kt` write via temp file + atomic rename.
- **Digital ID passwords never stored:** Prompted on each signing operation (`DigitalIds.kt`).

---

## 5. PC-011 Web & Policy Security Controls (2026-12-31)

- **Non-exportable private keys by default:** `src/security/digitalIdStore.ts` generates Web Crypto `ECDSA-P256` and `RSA-2048` keys with `extractable = false`, stored in isolated IndexedDB (`pdfcraft-security-db`). Optional backup exports require a passphrase and encrypt via PBKDF2-SHA256 (150k) + AES-256-GCM; imports default back to non-exportable.
- **No sensitive material in `localStorage` or logs:** Static grep across `src/security/` and `src/components/SecurityAndSignaturesPanel.tsx` returned zero uses of `eval(`, `new Function`, `dangerouslySetInnerHTML`, `.innerHTML`, `sessionStorage`, `console.log(`, or `localStorage` writes.
- **Original signed document preservation:** `signPdfIncremental` appends incremental `/Type /Sig` updates to a new copy, preserving original prefix bytes verbatim. Viewer, Security panel, and Edit Workspace display `role="alert"` warnings whenever modifications may invalidate signatures.
- **Authenticated encryption envelope:** `.pcvault` files bind filename, ISO `/P` permissions bitmask, and KDF parameters inside AES-256-GCM AAD (`src/security/pdfCryptoCore.ts`).
- **Hostile ASN.1 input bounds:** `src/security/asn1Der.ts` caps nesting (`ASN1_MAX_DEPTH = 32`) and payload size (`ASN1_MAX_BYTES = 8 MiB`), rejecting indefinite-length BER, non-minimal lengths, and truncated frames.
- **Android Keystore parity policy (uncompiled here):** `feature/security/PdfSecurityKeystorePolicy.kt` specifies StrongBox-backed non-exportable key generation with TEE fallback on API 28+. Native Gradle compilation and on-device Keystore verification remain required on CI.
