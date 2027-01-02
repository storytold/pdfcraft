# PdfCraft — Security & Privacy Report (PC-031)

**Audit Date:** 2027-01-02  
**Scope:** Independent security & privacy verification of `pdfcraft-web` v`0.18.0` (`src/`, `tests/`, `public/`, `index.html`, `package.json`, `apps/pdfcraft-android/android/` static policy review).  
**Dependency Scan:** `bun audit` → **`0 vulnerabilities`** (`179` packages checked in `355 ms`).  
**Prior Claims Policy:** Verified directly from source code and live browser checks.

---

## 1. Threat Model Summary

### Untrusted Entry Points
- User-imported documents (`PDF`, `DOCX`, `XLSX`, `PPTX`, `RTF`, `ODT`, `ODS`, `ODP`, `EPUB`, `XML`, `JSON`, `TSV`, `CSV`, `Markdown`, `HTML`, `TXT`, `JPG`, `PNG`, `WebP`).
- Archive payloads inside ZIP/OOXML/ODF/EPUB containers (decompression bombs, path traversal, XXE/DTD, macros, DRM).
- AcroForm calculation scripts, PDF hyperlinks, and embedded document text entering offline AI prompts.
- User-supplied `.gguf` AI models, `.pcbak` backups, Digital ID backups, and optional remote sync server URLs / `PROPFIND` XML responses.

### Trust Boundaries & Sensitive Data Paths
- **Local-Only Boundary:** App launches with **zero outbound network requests** (verified in Chromium: `externalHosts: []`). AI discovery, document sync, and content indexing all default to **off**.
- **Secrets & Keys:** Zero hardcoded API keys, private keys, or signing keystores exist in the repository. Web Digital IDs store non-exportable `CryptoKey` objects in IndexedDB (`src/security/securityStorage.ts`), never `localStorage`.
- **Logs:** Zero `console.log`/`debug`/`info`/`warn`/`error` calls exist anywhere in `src/`, preventing accidental document text or token leakage.

---

## 2. Verified Security Controls (Independently Confirmed in Source)

| Control Area | Source Location | Verification Result |
| :--- | :--- | :--- |
| **DOM & Script Injection** | `src/` full grep | `0` `dangerouslySetInnerHTML`, `innerHTML`, `outerHTML`, `document.write`, `insertAdjacentHTML`, `eval(`, `new Function`, `srcdoc=` sinks. |
| **Popup / Dialog APIs** | `src/` full grep | `0` `window.open`, `window.alert`, `window.confirm`, `window.prompt` calls. External links in `AiModelHubModal.tsx:614,936` use `rel="noopener noreferrer"`. |
| **PDF Link Scheme Guard** | `src/reader/readerModel.ts:130-154` | Allowlists `http:`, `https:`, `mailto:`, `tel:` only; blocks `javascript:`, `file:`, `intent:`, `data:`, `content:`. |
| **Zero-`eval` Form Sandbox** | `src/forms/safeScriptSandbox.ts` | Blocks `constructor`, `__proto__`, `prototype`, `window`, `document`, `fetch`, loops, brackets/dynamic indexing, and template literals; checks `Object.prototype.hasOwnProperty`. |
| **ZIP / OOXML Bomb Guard** | `src/docx/opcZip.ts:146-195` | `inflateRawBounded` enforces hard streaming uncompressed byte ceiling via `DecompressionStream('deflate-raw')` and cancels reader on overflow. |
| **Sync SSRF, Redirects & Integrity** | `src/sync/syncSecurity.ts`, `syncProviders.ts` | Blocks IPv4/IPv6 loopback, private (unless LAN opted in), link-local/metadata, `::ffff:` mapped IPv4, trailing dots, embedded creds, XXE, and HTTP redirects (`redirect: 'manual'`). Enforces constant-time `SHA-256` comparison, response size caps (`2 MB` XML / `128 MB` files), `If-Match` conflict checks, and forbidden sync extensions (`.gguf`, `.traineddata`, `.p12`, `.pem`, `.pcvault`, etc.). |
| **Log Redaction** | `src/sync/syncSecurity.ts:219-225` | Redacts `Authorization`, `X-API-Key`, `Bearer`/`Basic` tokens, and `password`/`token`/`secret`/`access_token`/`refresh_token`/`api_key`. |
| **Prompt-Injection Isolation** | `src/ai/promptGuard.ts:128-160` | Frames document text with `crypto.getRandomValues` nonce delimiters (fallback `Math.random` only when `crypto` is absent), strips control/bidi chars, and sanitizes `ref`/`location` attributes. |
| **AI Model URL & Host Allowlist** | `src/ai/modelCatalog.ts:28-98` | Strictly HTTPS port `443`, no embedded creds, no trailing dots, allowlist restricted to `huggingface.co`, `cdn-lfs.huggingface.co`, `github.com`, `objects.githubusercontent.com`. |
| **Password Vault & Signatures** | `src/security/pdfCryptoCore.ts`, `pdfSignatureCore.ts` | Authenticated `PBKDF2-SHA256` + `AES-256-GCM` `.pcvault` envelope with constant-time AAD checks; PAdES-B-B incremental signing & CMS `sid` cert matching. |
| **Verified Redaction** | `src/pro/proToolsEngine.ts` | `content-scrub` rewrites literal/hex streams + annotations + metadata and re-scans output; `rasterize-pages` rebuilds in fresh `PDFDocument.create()` eliminating orphaned objects. |
| **HTML Inert Handling** | `ExtendedDocumentWorkspace.tsx:202-211` | `HTML` files render as safe plain source text — scripts never execute. |

---

## 3. Open Security & Privacy Findings (Not Yet Fixed / External)

| Severity | Finding | Location / Scope | Impact & Recommended Remediation |
| :---: | :--- | :--- | :--- |
| **Medium** | **Missing Pinned SHA-256 Checksums on Curated Model Catalog** | `src/ai/modelCatalog.ts` (`0/11` entries) | Downloads rely on TLS + host allowlist (or optional user-pasted SHA-256). Pin verified SHA-256 digests per model artifact once release hashes are audited; update source copy accurately until then. |
| **Low–Medium** | **Missing `redirect: 'manual'` on AI Model Download `fetch`** | `src/ai/modelPipeline.ts:682-713` | No auth tokens are sent (`headers` contains only `Range`), preventing credential leakage. However, redirects are followed before `response.url` is checked on line 703, and 4xx/5xx responses return before line 703. Switch to explicit redirect handling or allowlisted hop checks before body read. |
| **Low–Medium** | **Non-Cryptographic Hash Fallback in Insecure WebViews** | `src/sync/syncSecurity.ts:240-261` | If `crypto.subtle` is unavailable (e.g., insecure `http://` WebView), `computeSha256Hex` returns a `noncrypto-*` digest. Safe in HTTPS/localhost contexts; on Android native use `MessageDigest.getInstance("SHA-256")`, and on Web fail closed for integrity-critical verify steps if `crypto.subtle` is absent. |
| **Low** | **`Math.random()` Used for Non-Security IDs & Fallback Nonce** | `src/ai/promptGuard.ts:136` + ID helpers | Primary prompt-guard nonce uses `crypto.getRandomValues`; `Math.random()` is only a fallback when Web Crypto is missing, plus jitter/UI IDs. Acceptable; migrate fallback/IDs to `crypto.randomUUID()` when convenient. |
| **Medium (Governance)** | **Missing `ATTRIBUTION.toml` / `ATTRIBUTION.md` in Companion Repo** | Repo root (`AGENTS.md §1.3`) | Present upstream, absent in this snapshot. Verify asset provenance and hashes on the authoritative monorepo before release. |
| **Blocker (Native Android)** | **External Manifest, Keystore & Rust Security Gates Unverified** | External `apps/pdfcraft-android/` + `crates/` | `POST_NOTIFICATIONS` (`SEC-03`), `android:allowBackup="false"`, StrongBox/TEE Digital ID wrapping, `INTERNET` omission in `foss`, `uniffi` `MPL-2.0` `deny.toml`, `rsa` RC review, and `cargo-fuzz` remain unverified here. |

---

## 4. Network Access Exceptions (All User-Controlled & Off by Default)

| Feature | Default State | Hosts / Protocol | User Control |
| :--- | :--- | :--- | :--- |
| Core PDF / Office / Extended Viewing, Editing, OCR, Conversion, Scanner, Toolkit, Backup | **100% Offline** | None | Always local |
| Local AI Assistant (14 Tasks) | **100% Offline** | None | Always local (no cloud AI) |
| AI Model Hub Discovery & Download | **Disabled (`false`)** | HTTPS `443` (`huggingface.co`, `cdn-lfs.huggingface.co`, `github.com`, `objects.githubusercontent.com`) | Explicit toggle + manual download click |
| User-Managed Document Sync | **Disabled (`local-folder`)** | User-configured HTTPS WebDAV/Nextcloud or OAuth 2.0 PKCE provider | Explicit provider setup + upload authorization |

---

## 5. Privacy & Third-Party License Snapshot

- **Telemetry / Analytics / Ads:** **None** found in `src/` or `package.json`.
- **Cloud AI / Hidden Downloads:** **None**.
- **Web Runtime Dependencies (`package.json`):** `lucide-react`, `pdf-lib`, `pdfjs-dist`, `react`, `react-dom` — permissive licenses, `0` known CVEs (`bun audit`).
- **Bundled Fonts (`public/fonts/`):** `Inter` (`OFL-Inter.txt`) and `DancingScript` (`OFL-DancingScript.txt`) — compliant with `AGENTS.md §1`.
- **Play Store Data Safety:** Drafted in `docs/release/PLAY_STORE_AND_PRIVACY.md`; must be re-validated against the final compiled `play`/`full` APK/AAB manifest before submission.
