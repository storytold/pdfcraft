# Security Summary

**Reviewed Files**: 115 TypeScript/TSX source files (plus staged Android policy files, `package.json`, `index.html`, and `public/`)  
**Issues Resolved**: 0 (independent verification audit; no critical or high-severity vulnerabilities found)

We performed an independent security, privacy, dependency, and architecture review of PdfCraft (PC-031) without assuming earlier reports were accurate. All core safeguards held up under source inspection, dependency scanning, and live browser testing. No code was modified and nothing was published or pushed.

### Safeguards Verified
| Area | File | How It's Protected |
|---|---|---|
| Dynamic Code & HTML Safety | `src/` (full scan) | Zero unsafe HTML insertion sinks, zero `eval` / `new Function` calls, and zero popup apis (`window.open`, `alert`, `confirm`, `prompt`). |
| Secrets & Logging | `src/`, `apps/`, `public/`, `index.html` | Zero hardcoded API keys, private keys, or signing keystores; zero `console.*` calls in `src/` so document text cannot leak into logs. |
| PDF Links & Form Scripts | `src/reader/readerModel.ts`, `src/forms/safeScriptSandbox.ts` | External links allow only `http`, `https`, `mailto`, and `tel`. Form formulas run inside a restricted evaluator blocking host globals, prototype access, loops, and dynamic indexing. |
| Archive Extraction Limits | `src/docx/opcZip.ts` | `inflateRawBounded` enforces a hard uncompressed byte ceiling while streaming `deflate-raw` entries, preventing zip-bomb memory exhaustion. |
| Sync & Network Privacy | `src/sync/syncSecurity.ts`, `src/sync/syncProviders.ts` | Sync defaults to local-only, blocks AI/OCR models and keys, rejects unsafe server addresses and redirects, redacts auth headers/tokens, and verifies downloaded bytes with constant-time SHA-256 checks. |
| Prompt Isolation & Model URLs | `src/ai/promptGuard.ts`, `src/ai/modelCatalog.ts` | Document snippets are fenced with random per-request delimiters and sanitized attributes. Model downloads are disabled by default and restricted to HTTPS port 443 on an explicit host allowlist. |
| Browser & Dependency Audit | `package.json`, live Chromium check | Zero known vulnerabilities across 179 packages (`bun audit`); app load contacted zero external hosts (`externalHosts: []`) with zero console errors or warnings. |

### Follow-Ups Recommended Before Release
- **Curated AI model checksums (`Needs Follow-Up`)**: None of the 11 catalog entries in `src/ai/modelCatalog.ts` currently ship with pinned SHA-256 hashes. Pin verified digests once release artifacts are audited.
- **Model download redirect handling (`Needs Follow-Up`)**: `src/ai/modelPipeline.ts` sends only `Range` headers (no auth tokens), but checks `response.url` after a redirect completes rather than disabling automatic redirects before reading responses.
- **Browser hash fallback (`Needs Follow-Up`)**: `src/sync/syncSecurity.ts` falls back to a non-cryptographic hash when `crypto.subtle` is unavailable (for example, over insecure `http://` WebViews). Host over HTTPS and fail closed for integrity-critical checks.
- **Attribution manifest & native checks (`Needs Follow-Up`)**: `ATTRIBUTION.toml` and `ATTRIBUTION.md` are missing from this companion repo root, and native Android/Rust builds (`crates/`, Gradle, Keystore, `POST_NOTIFICATIONS`, and `foss` `INTERNET` omission) must be verified on the external release CI host.

## PoC Verification

No source patches were applied during this independent audit turn, so no exploit patch trace was required. All verification commands were executed freshly against the unmodified `0.18.0` codebase:

1. **Automated Test Suite:** `bun test` → **218 pass, 0 fail, 1,066 assertions across 24 files** (`3.75s`).
2. **Production Build & Type Check:** `bun run build` (`tsc --noEmit && vite build`) → **0 errors**, `dist/` (`6.6M`, 12 files freshly SHA-256 checksummed).
3. **Dependency Audit:** `bun audit` → **0 vulnerabilities (179 packages checked)**.
4. **Live Browser Check:** Headless Chromium on `http://localhost:3000` → **`externalHosts: []`**, `0` console errors, `0` warnings, `h1=1`, `0` unlabeled buttons, `0` horizontal overflow at `1440×900`.
