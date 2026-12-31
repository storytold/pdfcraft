# PC-011 Milestone Verification Report — Digital Signatures & PDF Security

**Date:** 2026-12-31  
**Milestone Verified:** PC-011 (Digital Signatures and PDF Security) — no subsequent milestone started.  
**Environment Toolchains Checked:** `node`, `bun`, `npm` available; `rustc`, `cargo`, `java`, `gradle`, `adb` **NOT FOUND** in this Linux sandbox container. Upstream Rust `crates/*` is not checked out here.

---

## 1. Files Inspected & Verified

- `src/security/asn1Der.ts` (323 lines)
- `src/security/digitalIdStore.ts` (730 lines)
- `src/security/pdfSignatureCore.ts` (694 lines)
- `src/security/pdfCryptoCore.ts` (345 lines)
- `src/security/securityStorage.ts` (98 lines)
- `src/components/SecurityAndSignaturesPanel.tsx` (975 lines)
- `src/components/PdfViewer.tsx` (signed-PDF banner & Security drawer wiring)
- `src/components/PdfEditWorkspace.tsx` (signed-PDF invalidation banner wiring)
- `src/components/ToolModals.tsx` (`ProtectInfoModal` wrapper)
- `tests/pdfSecurityAndSignatures.test.ts` (432 lines)
- `apps/pdfcraft-android/android/feature/security/src/main/kotlin/io/github/dikshant363/pdfcraft/feature/security/PdfSecurityKeystorePolicy.kt` (122 lines)
- `apps/pdfcraft-android/android/feature/security/src/test/kotlin/io/github/dikshant363/pdfcraft/feature/security/PdfSecurityKeystorePolicyTest.kt` (49 lines)

---

## 2. Confirmed Issues Found & Fixed During Verification

| ID | Severity | File | Issue Found | Fix Applied & Verified |
| :--- | :--- | :--- | :--- | :--- |
| V-01 | **High** | `SecurityAndSignaturesPanel.tsx` | Pressing `Escape` inside the Security drawer bubbled to `App.tsx`'s global `Escape` handler, closing **both** the drawer and the entire PDF viewer back to Home. | Attached `keydown` listener in capture phase with `e.preventDefault()` + `e.stopImmediatePropagation()`. Re-verified live in Chromium: viewer stays open. |
| V-02 | **High** | `pdfSignatureCore.ts` | `parseCmsSignedData` blindly used `allCertDers[0]` instead of matching `SignerInfo.sid` (`IssuerAndSerialNumber`), breaking verification on CA-first certificate chains. | Matched `IssuerAndSerialNumber` against all embedded certs and reordered leaf first. Verified by new regression test. |
| V-03 | **High** | `pdfSignatureCore.ts` | PAdES-B-B `signingCertificateV2` check only verified attribute presence without comparing `ESSCertIDv2.certHash` to SHA-256 of the signer cert; `digestAlgorithmOid` was not checked for SHA-256. | Extracted & verified `ESSCertIDv2` hash and enforced `digestAlgorithmOid === OIDS.sha256`. Verified by tamper regression test. |
| V-04 | **Medium** | `pdfCryptoCore.ts` | `decryptPdfWithPassword` did not guard `NaN`/non-integer/out-of-range KDF `iterations`, did not validate `salt`/`iv`/`ct` lengths, and returned unsanitized `originalName` (potential path traversal). | Added strict integer range check (`10_000..600_000`), base64 + length validation (`salt >= 16`, `iv === 12`, `ct >= 16`), and filename basename sanitization. Verified by regression tests. |
| V-05 | **Medium** | `digitalIdStore.ts` | `exportEncryptedDigitalId` did not zeroize the plaintext `pkcs8` buffer after encryption; `parseX509Certificate` lacked explicit bounds checks on `children[0]` and `sigBitNode.content`; `derTlvIa5` hardcoded 1-byte length. | Added `try { ... } finally { pkcs8.fill(0); }`, explicit field guards, and `derTlv(ASN1_TAG.IA5_STRING, bytes)`. |
| V-06 | **Medium** | `SecurityAndSignaturesPanel.tsx` | Shared `backupPass` state across all exportable Digital ID rows; unchecking "Allow printing" left `printLowRes = true`; decoded `/P` permissions were hidden in Verify tab. | Switched to `backupPassById` map, synced `printHighRes` + `printLowRes`, and rendered decoded `/P` permissions summary. |
| V-07 | **Medium** | `PdfViewer.tsx`, `PdfEditWorkspace.tsx` | `getModificationWarningForSignedPdf` ran twice on every render without memoization. | Memoized via `useMemo([rawBytes])` and `useMemo([sourceBytes])`. |
| V-08 | **Low** | `ToolModals.tsx` | `ProtectInfoModal` toast notice never auto-dismissed. | Added 4-second auto-dismiss timer with cleanup. |
| V-09 | **Low** | `PdfSecurityKeystorePolicy.kt` | Used deprecated default `setUserAuthenticationRequired(true)` without `setUserAuthenticationParameters` (API 30+ / Android 12 `minSdk = 31`); alias regex allowed arbitrary whitespace/punctuation. | Added `setUserAuthenticationParameters(0, AUTH_BIOMETRIC_STRONG or AUTH_DEVICE_CREDENTIAL)` under `SDK_INT >= R`, restricted alias to `^[A-Za-z0-9._-]{1,64}$`, and documented `StrongBoxUnavailableException` fallback. |
| V-10 | **Low** | `pdfSignatureCore.ts` | `findTrailerRootRef` and `findTrailerSize` matched `/Root` and `/Size` across the whole PDF instead of scoping to the last `trailer` block. | Added `findLastTrailerSection` scoping with fallback. |

---

## 3. Checks & Tests Actually Executed

| Check | Command / Tool | Result | Notes |
| :--- | :--- | :--- | :--- |
| TypeScript lint | `lint_applet` (`tsc --noEmit`) | **PASS** | 0 errors |
| Production build | `compile_applet` (`vite build`) | **PASS** | Build succeeded |
| Unit, crypto & regression tests | `bun test` | **PASS (64/64, 0 fail, 195 `expect()` calls)** | Across 7 test files in `929ms` (includes 11 PC-011 tests) |
| Dependency security audit | `bun audit` | **PASS** | 0 vulnerabilities (`checked 179 packages` in `206ms`) |
| Offline & static security grep | `grep -rnIE ...` | **PASS** | 0 matches for `https?://`, `fetch(`, `XMLHttpRequest`, `WebSocket`, `sendBeacon`, `eval(`, `new Function`, `dangerouslySetInnerHTML`, `.innerHTML` across `src/security/`, `SecurityAndSignaturesPanel.tsx`, and `feature/security/` |
| Browser verification (desktop, tablet, phone) | `playwright-cli` (headless Chromium) | **PASS** | Verified Digital ID generation, PAdES-B-B signing, `Valid — untrusted signer` & `Valid & trusted` labels, `Escape` closing drawer without exiting viewer, signed-PDF warning banner in Viewer & Edit Workspace (`768×1024` tablet & `390×844` phone), `Protect` & `Limits` tabs; **0 console errors, 0 warnings** |
| Android build & JVM unit tests | `gradle` / `java` / `adb` | **NOT RUNNABLE** | Toolchains not installed in this container |
| Rust targets & `cargo test` | `rustc` / `cargo` | **NOT RUNNABLE** | Toolchains and upstream `crates/*` not present in this container |
| Cross-vendor signature interoperability | Acrobat / Foxit / Poppler `pdfsig` / EU DSS | **NOT RUNNABLE** | External validators unavailable in this container |

---

## 4. Dependency, License, Android 12 & Offline Verification

- **Dependencies & licenses:** **0 new npm packages** added in PC-011. Existing 5 runtime dependencies remain permissive (`react` MIT, `react-dom` MIT, `pdfjs-dist` Apache-2.0, `pdf-lib` MIT, `lucide-react` ISC). Zero Adobe assets added.
- **Android 12 (`minSdk = 31`) compatibility:** `PdfSecurityKeystorePolicy.kt` updated to use non-deprecated `setUserAuthenticationParameters` (API 30+) and documents StrongBox-to-TEE fallback. Note that `feature/security` does not yet have its own `build.gradle.kts` wired into `settings.gradle.kts`.
- **Offline operation:** Confirmed zero network calls, zero remote CRL/OCSP/TSA dependencies, and zero external URLs in all PC-011 code.

---

## 5. Unresolved Issues & Risks

1. **Cross-vendor interoperability unverified:** Signed PDFs have not yet been validated against Adobe Acrobat Reader, Foxit, macOS Preview, Poppler `pdfsig`, or EU DSS. Certified PKCS#7 / PAdES compliance is **not** claimed.
2. **Android & Rust toolchains unavailable:** `PdfSecurityKeystorePolicy.kt`, `PdfSecurityKeystorePolicyTest.kt`, and native Rust `crates/sign` targets could not be compiled or executed here.
3. **Browser ISO `/V 5 /R 6` PDF encryption writer absent:** Browser-side password protection outputs `.pcvault` AES-256-GCM envelopes; native ISO `/V 5 /R 6` writing requires the Rust engine (`crates/*`).
4. **No `build.gradle.kts` for `feature/security` yet:** Drop-in module awaits Gradle wiring in the full Android repo checkout (alongside existing `uniffi` MPL-2.0 `deny.toml` exception and `rsa` RC advisory tracked in `DEPENDENCY_AUDIT.md`).

---

## 6. Acceptance Criteria Verdict

- **Web companion (code, unit/crypto tests, security fixes, offline, responsive desktop/tablet/phone):** **MEETS acceptance criteria.**
- **Full PC-011 milestone (including native Android Keystore, Rust engine ISO `/V 5 /R 6` encryption writer, and certified external PKCS#7/PAdES interoperability):** **PARTIALLY VERIFIED — pending CI host & external interoperability testing.** Do not declare standards compliance or close native Android/Rust tasks until those CI checks pass.
