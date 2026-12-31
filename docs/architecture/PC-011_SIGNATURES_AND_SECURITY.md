# PC-011: Digital Signatures & PDF Security

**Status:** Web runtime verified (`compile_applet`, `lint_applet`, `bun test` 63/63, headless Chromium 0 errors / 0 warnings). Android Kotlin/Gradle and Rust `crates/*` targets are **NOT RUNNABLE** in this container.

---

## 1. Scope & Architecture

PC-011 implements verifiable, zero-dependency cryptographic digital signatures, Digital ID key management, trust-store chain validation, document permissions, and tamper-evident password protection for the Web companion, alongside an Android Keystore parity policy module for the native Android app.

### Web Security Modules (`src/security/`)
| Module | Responsibility |
| :--- | :--- |
| `src/security/asn1Der.ts` | Bounds-checked ASN.1 DER encoder/parser (`ASN1_MAX_DEPTH = 32`, `ASN1_MAX_BYTES = 8 MiB`). Rejects indefinite-length BER, non-minimal lengths, and truncated TLV frames. Supports `SEQUENCE`, `SET`, `OID`, `GeneralizedTime`/`UTCTime`, and PEM↔DER conversion. |
| `src/security/digitalIdStore.ts` | X.509 v3 DER certificate builder/parser, Web Crypto `ECDSA-P256` & `RSA-2048` keypair generation (default `extractable = false`), ECDSA P1363↔DER conversion, `validateCertificateChain` (validity window, `BasicConstraints cA=true`, issuer DN match, cryptographic signature verification, trusted root pinning), and PBKDF2-SHA256 (150k) + AES-256-GCM encrypted Digital ID backup/import (restored non-exportable by default). |
| `src/security/pdfSignatureCore.ts` | CMS/PKCS#7 `SignedData` DER builder & parser supporting `adbe.pkcs7.detached` and `ETSI.CAdES.detached` (PAdES-B-B with RFC 5035 `id-aa-signingCertificateV2`). `signPdfIncremental` appends a genuine PDF incremental update (`/Type /Sig`, `/ByteRange`, `/Contents <hex>`) preserving all original prefix bytes verbatim. `verifyPdfSignatures` verifies byte-range digests, CMS signatures, full-document coverage, and certificate chain trust. |
| `src/security/pdfCryptoCore.ts` | ISO 32000-2 Table 22 `/P` permissions bitmask encode/decode, `/Encrypt` dictionary metadata inspector (`inspectPdfEncryptionInfo`), password strength evaluator, and `.pcvault` tamper-evident password-encrypted envelope (PBKDF2-SHA256 200k + AES-256-GCM with filename, permissions, and iteration count bound inside GCM AAD). |
| `src/security/securityStorage.ts` | Isolated IndexedDB database (`pdfcraft-security-db`) storing `digital_ids` (non-exportable Web Crypto `CryptoKey` handles) and `trusted_roots`. Never writes private keys or passwords to `localStorage`. |

### UI & Integration
- **`src/components/SecurityAndSignaturesPanel.tsx`** — 5-tab drawer (`Verify`, `Sign`, `Digital IDs`, `Protect`, `Limits`).
- **`src/components/PdfViewer.tsx`** — Header `Security` button (`ShieldCheck`), `More options → Signatures & security`, non-blocking signed-PDF modification warning banner (`role="alert"` + `Inspect`), and copy-opening integration.
- **`src/components/PdfEditWorkspace.tsx`** — Signed-PDF invalidation warning banner (`role="alert"`) when editing a signed document.
- **`src/components/ToolModals.tsx`** — `ProtectInfoModal` mounts `SecurityAndSignaturesPanel` directly on the `Protect` tab.

### Android Keystore Parity (`NOT RUNNABLE` here)
- `apps/pdfcraft-android/android/feature/security/src/main/kotlin/io/github/dikshant363/pdfcraft/feature/security/PdfSecurityKeystorePolicy.kt` — `KeyGenParameterSpec` builder enforcing non-exportable keys, StrongBox-backed generation with TEE fallback on API 28+, ISO `/P` permissions bitmask helpers, signed-PDF warning helper, password strength evaluation, and `INTEROPERABILITY_DISCLOSURE`.
- `apps/pdfcraft-android/android/feature/security/src/test/kotlin/io/github/dikshant363/pdfcraft/feature/security/PdfSecurityKeystorePolicyTest.kt` — JVM unit tests awaiting a Gradle/JDK CI host.

---

## 2. Key Security Safeguards

1. **Private keys protected by default:** Generated Web Crypto keys default to `extractable = false` inside isolated IndexedDB (`pdfcraft-security-db`). Optional encrypted backups use PBKDF2-SHA256 (150k) + AES-256-GCM and re-import as non-exportable by default.
2. **Original signed PDFs preserved:** Signing appends an incremental update to a new copy without touching original prefix bytes or overwriting the source file.
3. **Signed-PDF modification warnings:** Viewer, Security drawer, and Edit Workspace display an accessible `role="alert"` warning whenever a PDF contains digital signatures.
4. **Tamper-evident encryption:** `.pcvault` envelopes authenticate filename, ISO `/P` permissions bitmask, and KDF parameters in AES-256-GCM AAD so any metadata tampering fails decryption.
5. **Bounded untrusted-input parsing:** ASN.1 DER depth/size limits and strict length checks prevent stack overflows, truncation crashes, and length-confusion attacks.

---

## 3. Honest Disclosures & Known Limitations

- **No certified standards-compliance claim:** External cross-vendor interoperability testing (Adobe Acrobat Reader, Foxit, macOS Preview, Poppler `pdfsig`, EU DSS validator) has **not** been executed in this container. Certified PKCS#7 / PAdES compliance is explicitly **not** claimed.
- **No browser ISO `/V 5 /R 6` PDF encryption writer:** `pdf-lib` (`^1.17.1`) does not emit ISO 32000-2 per-object encrypted streams. Standard password-protected PDFs are unlocked and inspected locally via `pdfjs-dist` and `inspectPdfEncryptionInfo`. Browser-side password protection emits a tamper-evident `.pcvault` AES-256-GCM container; native ISO `/V 5 /R 6` PDF writing requires the native Rust engine (`crates/*`).
- **No remote CRL / OCSP / TSA:** Revocation checking and RFC 3161 trusted timestamps require network access and are intentionally excluded from the offline-first browser build.

---

## 4. Verification Summary

- **Full Report:** See `docs/audit/PC-011_VERIFICATION_REPORT.md`.
- **Type-check & Build:** `compile_applet` (pass) and `lint_applet` (`tsc --noEmit`, pass).
- **Unit & Crypto Integrity Tests:** `bun test` — **64 pass, 0 fail** (195 `expect()` calls across 7 test files), including `tests/pdfSecurityAndSignatures.test.ts` covering:
  - ASN.1 DER round-trip & malformed/indefinite/non-minimal/deep-nesting rejection
  - ECDSA P1363↔DER conversion
  - CA→leaf chain validation (valid trusted, untrusted, expired, tampered leaf, non-CA issuer)
  - Non-exportable key guard, plaintext PKCS#8 zeroization & PBKDF2+AES-GCM backup/restore
  - Real ECDSA PAdES-B-B & RSA-2048 PKCS#7 incremental PDF signing, verification, 1-byte tamper invalidation, trailing-append detection, and prefix byte preservation
  - CA-first `SignerInfo.sid` cert matching & `ESSCertIDv2.certHash` tamper rejection
  - Malformed signature dict/CMS handling
  - ISO `/P` permissions bitmask round-trip & `/Encrypt` dictionary inspection
  - AES-256-GCM `.pcvault` encrypt/wrong-password/AAD-tamper/KDF-iteration/IV-length/filename-sanitization/decrypt round-trip
- **Browser Verification (Headless Chromium):** Verified creating a non-exportable ECDSA-P256 Digital ID, signing to `VerifyDoc-signed.pdf`, explicit `Valid — untrusted signer` / `Valid & trusted` labels, `Escape` closing only the drawer (fixed capture-phase propagation bug), signed-PDF warning banner in Viewer & Edit Workspace (`768×1024` tablet & `390×844` phone), `Protect` & `Limits` tabs, with **0 console errors and 0 warnings**.
- **Dependency Audit:** `bun audit` — **0 vulnerabilities** (`checked 179 packages`), **0 new npm dependencies**.
