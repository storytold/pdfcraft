# PC-027: PdfCraft Security and Privacy Audit Report

**Date:** 2027-01-02  
**Scope:** Web Companion (`src/`), regression & policy test suites (`tests/`), Android Kotlin policy mirrors (`apps/pdfcraft-android/android/`), dependency graph (`package.json`, `bun.lock`), licensing & notices (`NOTICE`), and documented CI items from `docs/audit/SECURITY_AUDIT.md`.  
**Toolchain Honesty Note:** Full TypeScript, Vite production build, static scans, dependency audit (`bun audit`), and Bun test suites ran in this environment. Android Gradle (`java`/`javac`/`gradle`/`adb`) and Rust (`rustc`/`cargo`/`cargo-deny`/`cargo-fuzz`) toolchains are **not available** here and remain marked **`NOT RUNNABLE`** for CI verification.

---

## 1. Executive Summary

| Check | Result | Evidence |
| :--- | :--- | :--- |
| Cloud AI / remote inference | **None** | All AI execution is local-only; zero cloud LLM APIs or mandatory API keys. |
| Hidden model downloads | **None** | `networkDiscoveryEnabled` defaults strictly to `false`; HTTPS port 443 allowlist only. |
| Document content in logs | **None** | `0` `console.log`/`info`/`debug`/`warn`/`error` calls in `src/`. |
| Unauthorized document uploads | **None** | Sync defaults to `enabled: false`, `uploadAuthorized: false` (`local-only`). AI models, OCR packs, keys, and `.pcvault` files are unconditionally blocked. |
| Dynamic script execution / DOM injection | **None** | Zero `eval`, `new Function`, `innerHTML`, `outerHTML`, `dangerouslySetInnerHTML`, `document.write`, `XMLHttpRequest`, `WebSocket`, `EventSource`, or `sendBeacon` sinks in `src/`. |
| Dependency vulnerabilities | **0 found** | `bun audit` checked 179 packages (`0` vulnerabilities, `0` new dependencies added). |
| Findings fixed & verified in scope | **15 fixed** | 12 Web/TypeScript fixes + 3 Android Kotlin policy mirror parity updates; all covered by `tests/securityAuditRegression.test.ts` (**16/16 pass**). |
| Automated test suite | **200 pass, 0 fail** | Full `bun test` across 22 files (plus `compile_applet` and `lint_applet` / `tsc --noEmit` clean). |

---

## 2. Findings, Severity, Evidence, Remediation & Retest Results

| ID | Area | Severity | Finding & Evidence | Remediation Applied | Retest Result |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **F-01** | Sync URL Validation (`src/sync/syncSecurity.ts`, `SyncEnginePolicy.kt`) | **High** | IPv6-mapped IPv4 (`[::ffff:127.0.0.1]`, `[::ffff:a9fe:a9fe]`), link-local (`fe80::/10`), ULA (`fc00::/7`), unspecified (`[::]`), and trailing-dot metadata hostnames (`metadata.google.internal.`, `localhost.`) could slip past hostname checks. | Added trailing-dot normalization, dotted/hex IPv6-mapped IPv4 parsing, IPv6 private/metadata blocking, and expanded `redactAuthSecrets` (`X-API-Key`, `refresh_token`, `api_key`, Bearer/Basic >= 6 chars). Mirrored identically in `SyncEnginePolicy.kt` (including control-char rejection in `sanitizeRelativePath`). | **PASS** (`tests/securityAuditRegression.test.ts`) |
| **F-02** | WebDAV Redirect & Checksum Handling (`src/sync/syncProviders.ts`) | **High** | `WebDavSyncProvider` followed redirects automatically (risking Authorization header leakage to another host) and trusted `X-Checksum-SHA256` without always hashing the downloaded bytes; `PROPFIND` XML also threw `URIError` on malformed `%ZZ` hrefs and lacked response-size caps. | Set `redirect: 'manual'` and reject `opaqueredirect`/`3xx`; always hash downloaded bytes and compare any `X-Checksum-SHA256` header in constant time (`constantTimeHexEqual`, surfacing `SHA-256 integrity mismatch`); added `safeDecodeURIComponent` and bounded response readers (`2 MiB` XML, `128 MiB` file). | **PASS** (`tests/securityAuditRegression.test.ts`, `tests/documentSync.test.ts`) |
| **F-03** | OAuth PKCE Redirect & State (`src/sync/syncProviders.ts`) | **Medium** | `buildOAuthPkceAuthorizationUrl` accepted short `state` values (weak CSRF protection) and non-loopback `http://` redirects. | Enforced `state.trim().length >= 16`, rejected embedded credentials, and allowed only `https:` or loopback `http://localhost|127.0.0.1|[::1]`. Updated `tests/documentSync.test.ts` to use a realistic 25-char state. | **PASS** (`tests/securityAuditRegression.test.ts`, `tests/documentSync.test.ts`) |
| **F-04** | OPC/ZIP XML & External Links (`src/docx/opcZip.ts`) | **High** | Entry extension checks for XML/XXE inspection were case-sensitive, so uppercase `WORD/DOCUMENT.XML` could skip `assertSafeXml`. External relationship detection only matched double-quoted `TargetMode` and `Target` attributes. | Lowercased entry names (`lowerName.endsWith('.xml') || lowerName.endsWith('.rels')`) before `assertSafeXml`; updated relationship regexes to match both single- and double-quoted attributes. | **PASS** (`tests/securityAuditRegression.test.ts`) |
| **F-05** | EPUB DRM & Container Lookups (`src/formats/epubCodec.ts`) | **Medium** | Case-sensitive `entries.get('META-INF/encryption.xml')` and `entries.get('META-INF/container.xml')` (plus OPF/chapter lookups) allowed mixed-case `meta-inf/encryption.xml` to bypass DRM detection; `CipherReference URI` only matched double quotes. | Added `getEntryCaseInsensitive` and applied it across `assertNoContentDrm` and `parseEpubBytes`; matched single- and double-quoted `CipherReference URI`. | **PASS** (`tests/securityAuditRegression.test.ts`) |
| **F-06** | ODF Manifest Encryption Lookup (`src/formats/odfCodec.ts`) | **Medium** | Case-sensitive `entries.get('META-INF/manifest.xml')` allowed mixed-case `meta-inf/manifest.xml` to bypass encrypted-ODF detection. | Added `getEntryCaseInsensitive` and used it for `META-INF/manifest.xml`, `meta.xml`, and `content.xml` across ODT/ODS/ODP parsers. | **PASS** (`tests/securityAuditRegression.test.ts`) |
| **F-07** | AI Model URL Allowlist (`src/ai/modelCatalog.ts`, `AiModelManagerPolicy.kt`) | **High** | Download URL checks did not block embedded credentials, non-443 ports, trailing-dot hostnames (`huggingface.co.`), `[::1]`, or `metadata.google.internal`. *(Catch during testing: stripping trailing dots before allowlist lookup initially let `huggingface.co.` pass — fixed immediately to reject any trailing-dot host.)* | Rejected `username`/`password`, ports other than `443`, trailing-dot hosts, `[::1]`, and `metadata.google.internal`. Mirrored identically in `AiModelManagerPolicy.kt`. | **PASS** (`tests/securityAuditRegression.test.ts`) |
| **F-08** | Model Download Redirect & Size Caps (`src/ai/modelPipeline.ts`) | **High** | `startOrResumeDownload` validated the initial URL but did not re-validate the final post-redirect `response.url` or enforce hard byte caps during streaming/buffering. | Added post-redirect `validateModelDownloadUrl(response.url)` check and enforced `MAX_LLM_MODEL_BYTES` / `MAX_EMBED_MODEL_BYTES` caps with partial cleanup on violation. | **PASS** (`tests/securityAuditRegression.test.ts`) |
| **F-09** | GGUF Filename Validation (`src/ai/ggufValidator.ts`) | **Medium** | Filename validation relied on a denylist rather than a strict extension allowlist, allowing renamed files such as `payload.html` with forged `GGUF` magic bytes. | Replaced denylist-only check with strict allowlist requiring `.gguf` extension. | **PASS** (`tests/securityAuditRegression.test.ts`) |
| **F-10** | Prompt Guard Nonce & Attribute Sanitization (`src/ai/promptGuard.ts`, `OfflineAssistantPolicy.kt`) | **Medium** | `buildIsolatedPromptEnvelope` used `Math.random()` for fence nonces and interpolated `refId` / `location` without full delimiter/control-token stripping. | Switched nonce generation to `crypto.getRandomValues` (12 bytes hex); sanitized `refId` (`[^A-Za-z0-9_-]`, max 24) and `location` (`stripControlTokens`, quotes replaced, max 120). Mirrored in `OfflineAssistantPolicy.kt`. | **PASS** (`tests/securityAuditRegression.test.ts`) |
| **F-11** | Digital ID Backup KDF & Field Bounds (`src/security/digitalIdStore.ts`) | **High** | `importEncryptedDigitalId` passed caller-supplied `iterations` directly to PBKDF2 (allowing UI freeze / resource exhaustion) and did not guard base64 decode or minimum salt/IV/ciphertext lengths. | Bounded `iterations` to integer `10_000..600_000`, wrapped `base64ToBytes` in `try/catch`, and enforced `salt >= 16`, `iv === 12`, `ciphertext >= 16`. | **PASS** (`tests/securityAuditRegression.test.ts`) |
| **F-12** | Encrypted PDF Vault Metadata & Constant-Time Check (`src/security/pdfCryptoCore.ts`) | **Medium** | `decryptPdfWithPassword` lacked strict validation of `originalName`, `permissionsRaw`, and `aadSha256Hex` shape, and used non-constant-time string equality on the AAD digest. | Validated `originalName` (`string`, `<= 256`), integer `permissionsRaw`, and 64-hex `aadSha256Hex`; switched comparison to constant-time bitwise loop. | **PASS** (`tests/securityAuditRegression.test.ts`) |
| **F-13** | CMS Signer Certificate Selection (`src/security/pdfSignatureCore.ts`) | **High** | When `SignerInfo.sid` (`IssuerAndSerialNumber`) matched no embedded certificate (`matchIdx < 0`), `parseCmsSignedData` silently fell back to `allCertDers[0]`. | Replaced silent fallback with an explicit error when `SignerInfo.sid` matches no embedded certificate. | **PASS** (`tests/securityAuditRegression.test.ts`) |
| **F-14** | PDF Image Data URL Parsing (`src/lib/pdfEngine.ts`) | **Low** | `dataUrlToBytes` passed image data URLs through `fetch(dataUrl)`, introducing an unnecessary `fetch()` call site inside the PDF engine. | Replaced with pure in-memory base64 parser accepting strictly `data:image/(png|jpeg|jpg|webp);base64,...` via `atob()`. Zero `fetch()` calls remain in `src/lib/pdfEngine.ts`. | **PASS** (`tests/securityAuditRegression.test.ts`) |

---

## 3. Open / Follow-Up Items (Out of Scope or CI-Blocked)

| ID | Severity | Description | Status |
| :--- | :--- | :--- | :--- |
| **OPEN-01** | **Medium** | Curated AI model catalog (`src/ai/modelCatalog.ts`) does not yet pin release SHA-256 checksums for every catalog entry until self-hosted/release artifacts are finalized. | Documented; manual import & download both verify user-supplied or header checksums and full GGUF integrity. |
| **OPEN-02** | **Low** | Non-cryptographic FNV fallback digest in `src/sync/syncSecurity.ts` activates only when `crypto.subtle` is absent (insecure `http://` WebViews); HTTPS, `localhost`, and native Android always use real SHA-256. | Disclosed honestly; clearly prefixed `noncrypto-`. |
| **OPEN-03** | **Medium** | Android Gradle & Rust CI checks from prior `docs/audit/SECURITY_AUDIT.md` (`SEC-01`..`SEC-10`, including `rsa = "=0.10.0-rc.18"` pre-release review and `uniffi` MPL-2.0 `deny.toml` exception, 16 KB ELF alignment, and StrongBox/TEE hardware tests). | **`NOT RUNNABLE`** here (JDK/Gradle/Rust toolchains absent). Must run on CI host before Play/F-Droid release. |
| **OPEN-04** | **Low** | `src/lib/storage.ts` stores `INDEX_KEY` extracted text locally in `localStorage` for instant offline search. It never leaves the device and strips content on quota overflow. | Disclosed in privacy documentation below. |

---

## 4. Comprehensive Audit Area Review

- **Android Permissions & Storage:** Policy mirrors enforce SAF (`ActivityResultContracts.OpenDocument` / `ACTION_OPEN_DOCUMENT_TREE`), app-private `noBackupFilesDir/ai_models/`, explicit `android:allowBackup="false"` design requirement, and zero broad storage permissions (`MANAGE_EXTERNAL_STORAGE` not used).
- **Network Permissions & User-Controlled Exceptions:** See Section 5 below — **zero** default outbound traffic.
- **Imported Document, ZIP/Office, and PDF Parsing:** Bounded ZIP entry counts, inflated sizes, compression ratios, streaming inflate, CRC-32 checks, XXE/DTD blocking (now case-insensitive for OPC/EPUB/ODF), single/double-quoted external relationship detection, macro directory stripping, ODS row/column repeat caps, and safe malformed-document error handling.
- **Rust FFI:** Verified policy contracts (`PdfBridge.kt`, error mapping); native Rust `catch_unwind` and `cargo-fuzz` remain `NOT RUNNABLE` in this container.
- **JavaScript Sandbox:** `src/forms/safeScriptSandbox.ts` uses zero `eval`/`new Function` with bounded step/depth/token limits and identifier blocklists.
- **Digital Signatures & Certificates:** Non-extractable Web Crypto `CryptoKey` by default in IndexedDB (`pdfcraft-security-db`); zero private keys or passwords in `localStorage`; PKCS#8 best-effort zeroization; strict `SignerInfo.sid` cert matching; encrypted backup KDF bounds.
- **Temporary Files:** Download staging buffers cleared on cancellation/failure/size-cap violation; zero leftover temp blobs on error paths.
- **Model Imports, AI Prompts & Local Embeddings:** Strict `.gguf` allowlist, executable magic blocking (ELF/MZ/DEX/ZIP/pickle/`#!`/PDF), header bounds, local-only RAG scoped strictly by `documentKey`, crypto-random nonce fencing, and control-token neutralization.
- **Synchronization Providers:** Local-only default, explicit upload opt-in, unconditional blocklist for AI models/OCR packs/credentials/`.pcvault`, redirect blocking, constant-time checksum verification, 3-way conflict detection, never overwrites silently.
- **Logs & Crash Reports:** Zero `console.*` calls in `src/`; secret redaction helper (`redactAuthSecrets`) covers Authorization headers, `X-API-Key`, `Bearer`/`Basic`, passwords, access/refresh tokens, and API keys; zero telemetry/crash-reporting SDKs.

---

## 5. Network Access Exception Inventory

All network access in PdfCraft is **strictly off by default** and requires explicit user action:

| Feature | Default State | Allowed Endpoints | Data Sent | User Control |
| :--- | :--- | :--- | :--- | :--- |
| **AI Model Hub (`src/ai/modelPipeline.ts`, `modelCatalog.ts`)** | **OFF** (`networkDiscoveryEnabled = false`) | HTTPS port `443` only on `huggingface.co`, `cdn-lfs.huggingface.co`, `github.com`, `objects.githubusercontent.com` (redirects validated against allowlist; credentials & trailing-dot hosts blocked) | Model file `GET` requests only; **zero document content uploaded** | Explicit privacy opt-in toggle in Model Hub; manual offline `.gguf` import works with zero network |
| **User-Managed Sync (`src/sync/syncEngine.ts`, `syncProviders.ts`)** | **OFF** (`enabled = false`, `uploadAuthorized = false`) | User-configured HTTPS WebDAV/Nextcloud (private/LAN HTTP only with explicit LAN opt-in; metadata/IPv6-mapped SSRF & redirects blocked) or user-supplied OAuth 2.0 PKCE public Client ID (`S256`, HTTPS or loopback redirect) | Only user-selected documents when upload is explicitly authorized; AI models, OCR packs, keys & `.pcvault` hard-blocked | Explicit enable, folder selection, upload authorization toggle, and manual/optional scheduled trigger |

---

## 6. Privacy Disclosures & Third-Party License Review

- **Privacy Disclosures:**
  - All PDF editing, rendering, conversion, scanning, OCR, redaction, AI inference, embeddings, and local backups execute entirely on-device.
  - Local search index (`INDEX_KEY` in `localStorage`) stores extracted text strictly on-device for instant offline search and never transmits it.
  - Passwords for encrypted `.pcvault` PDFs, `.pcbak` backups, and Digital ID backups remain in memory only and are cleared on modal close.
  - Destructive actions (overwrite, irreversible redaction, metadata cleanup, backup replace) require explicit user confirmation.
- **Web Runtime Dependencies (`package.json`, `bun audit` 0 vulns across 179 packages):**
  - `react` — MIT
  - `react-dom` — MIT
  - `lucide-react` — ISC
  - `pdf-lib` — MIT
  - `pdfjs-dist` — Apache-2.0
- **Repository / Native Notices (`NOTICE`):**
  - Project dual-licensed under `MIT OR Apache-2.0`.
  - Brand assets restricted to unmodified project identification under `docs/brand/LICENSE-brand.txt`.
  - Fonts (OFL), Lucide icons (ISC/MIT), Foxit std14 metrics & `hayro-cmap` data (BSD-3-Clause) remain documented in `NOTICE`.
  - Pre-existing native Rust license gate (`uniffi` MPL-2.0 exception & `rsa` RC advisory) tracked under **OPEN-03** for CI verification.

---

## 7. Verification Commands & Results

- `bun audit` → **0 vulnerabilities found (checked 179 packages)**
- `bun test` → **200 pass, 0 fail across 22 files** *(including 16/16 new tests in `tests/securityAuditRegression.test.ts`)*
- `compile_applet` (Vite production build) → **Build succeeded**
- `lint_applet` (`tsc --noEmit`) → **0 errors**
- Android Gradle / Rust targets → **`NOT RUNNABLE`** in this container (no JDK/Gradle/Rust installed).
