# PdfCraft — Final Product & Engineering Audit (PC-031)

**Audit Date:** 2027-01-02  
**Auditor Role:** Independent Principal Engineer (no prior milestone report treated as truth without source/runtime re-verification)  
**Repository Snapshot Audited:** `pdfcraft-web` v`0.18.0` (`115` TypeScript/TSX source files / `75,532` LOC, `26` test & benchmark files, `52` staged Kotlin files incl. `21` `*Test.kt` under `apps/pdfcraft-android/android/`)  
**Overall Verdict:** **Web Companion: Strong Alpha/Beta Engineering Baseline (NOT Native Production Release). Native Android (Play Store / F-Droid / GitHub Releases): NOT PRODUCTION-READY (BLOCKED pending external Rust/Android repository, CI builds, compliance sign-offs, and physical-device verification).**

---

## 1. Executive Summary & Scope Boundary

Independent inspection of the workspace confirms a critical structural boundary that must anchor every engineering and release decision:

- **Present & Independently Verified Here:**
  - Full Web/TypeScript workstation (`src/`, `tests/`, `public/`, `dist/`) built with React 18, TypeScript 5.7, Vite 6, Tailwind CSS 4, `pdf-lib`, `pdfjs-dist`, and `lucide-react`.
  - Clean-room zero-dependency engines for OOXML (`DOCX`, `XLSX`, `PPTX`), extended formats (`RTF`, `ODT`, `ODS`, `ODP`, `EPUB`, `XML`, `JSON`, `TSV`), universal conversion, CV scanner, offline 5×7 dot-matrix OCR, local RAG + prompt guard + AI Model Hub, user-managed sync (`Local Folder`, `WebDAV`/`Nextcloud`, OAuth 2.0 PKCE URL contract), encrypted `.pcbak` backup/recovery, professional toolkit (incl. irreversible redaction), and digital signatures/vault crypto.
- **Absent from This Workspace (Cannot Be Verified Here):**
  - `crates/` (entire native Rust PDF/OCR/Office/Crypto/Sign workspace).
  - `apps/pdfcraft-android/android/app/build.gradle.kts`, `AndroidManifest.xml`, `MainActivity.kt`, Compose UI app screens, Gradle wrapper, and `.github/workflows/`.
  - `ATTRIBUTION.toml` and `ATTRIBUTION.md` (referenced by `AGENTS.md §1.3` and `NOTICE`).
  - Native toolchains (`cargo`, `rustc`, `java`, `javac`, `gradle`, `adb`, `kotlinc`).

Any claim of production readiness for Android Play Store, F-Droid, or GitHub native releases would be unsupported by evidence in this environment.

---

## 2. Independent Audit Across All 17 Required Dimensions

| # | Dimension | Verdict | Independent Source Evidence & Notes |
| :---: | :--- | :--- | :--- |
| 1 | **Product Completeness** | **Partial (Web Complete / Native Missing)** | All 19 workstation areas wired on Web (`src/App.tsx`, `src/document/workspaceRouter.ts`). Extended text formats (`txt`/`csv`/`markdown`/`html`/`xml`/`json`/`tsv`) lack inline editing UI despite adapter edit support. Native CameraX, Android SAF trees, `WorkManager`, `llama.cpp`, and Tesseract 5 are absent here. |
| 2 | **UI/UX Consistency** | **Pass (Minor Polish Debt)** | Shared 36 px `SharedWorkspaceBar` with unified `Assistant` toggle, consistent design tokens, layered `Escape` dismissal, `AppErrorBoundary`, responsive desktop/tablet/phone layout. Live Chromium home screen: `h1=1`, `0` unlabeled buttons, `0` horizontal overflow at `1440×900`. |
| 3 | **Architecture** | **Fair (Monolithic Debt)** | Clean domain modules under `src/{ai,backup,conversion,document,docx,editor,formats,forms,ocr,pptx,pro,reader,scanner,security,sync,xlsx}/`. **Debt:** 5 oversized React files total ~10,416 LOC (`App.tsx` `2,341`, `PdfViewer.tsx` `2,253`, `DocxEditorWorkspace.tsx` `2,121`, `XlsxEditorWorkspace.tsx` `1,909`, `PptxEditorWorkspace.tsx` `1,792`). No route/workspace code-splitting (`React.lazy`). |
| 4 | **Rust Engine** | **BLOCKED (`NOT RUNNABLE`)** | `crates/` directory is absent in this workspace. Neither `cargo test`, `cargo-fuzz`, `cargo-ndk`, `cargo xtask ci`, nor 16 KB ELF alignment checks can run here. |
| 5 | **Office Editing** | **Good (Web) / Unverified Interop** | Native zero-dep round-trip editing for `DOCX`, `XLSX` (41 formulas), and `PPTX` with OOXML auxiliary preservation, OLE detection, macro stripping, and compatibility warnings. **Unverified:** Real Microsoft Office & LibreOffice round-trip fidelity on complex corporate files; Track Changes/SmartArt/PivotTables/charts are preserved or warned rather than fully editable. |
| 6 | **Conversion** | **Good (Honest Limits)** | Offline 19-format pipeline with cancellation, fidelity disclosures, and `HTML` script stripping. WebP→PDF remains `partial` (no native WebP decoder in raw `pdf-lib`). Extended `ODF`/`EPUB` are read-only preview + export. |
| 7 | **OCR** | **Prototype / Limited on Web** | `src/ocr/ocrEngine.ts` uses a clean-room **5×7 dot-matrix bitmap glyph bank (`eng` ASCII)** — not Tesseract 5. Verified on synthetic bitmap inputs only; real-world multi-font typography, handwriting, Hindi (`hin`), and Gujarati (`guj`) are **unsupported** without native Tesseract `traineddata` + OFL Indic fonts on Android. |
| 8 | **Offline AI** | **Safe / Deterministic on Web** | `src/ai/assistantEngine.ts` runs 14 tasks using local hybrid BM25/hashed-vector RAG + extractive/template synthesis with nonce-fenced prompt isolation (`src/ai/promptGuard.ts`). **No neural LLM token generation runs on Web** — genuine GGUF inference requires native `llama.cpp` inside Android `:ai` process. |
| 9 | **Model Import** | **Strong Guardrails / Missing Hashes** | `ggufValidator.ts` enforces strict `.gguf` extension allowlist, header checks, and size caps; `modelPipeline.ts` disables network discovery by default. **Real Gap:** **0 of 11** curated entries in `src/ai/modelCatalog.ts` define a pinned `expectedSha256` digest. Also `fetchImpl` lacks `redirect: 'manual'` (see `SECURITY_AND_PRIVACY_REPORT.md`). |
| 10 | **Sync** | **Strong Design (Web CORS Limit)** | Strict opt-in (`enabled: false`, `uploadAuthorized: false`), hard blocklist for AI/OCR models, keys & `.pcvault`, IPv4/IPv6 SSRF blocking, `redirect: 'manual'`, XXE rejection, `If-Match` conflicts, constant-time `SHA-256`, PKCE `S256`. Live WebDAV against remote servers depends on server CORS headers on Web; native Android OkHttp/SAF/WorkManager sync is staged-only (`SyncEnginePolicy.kt`). |
| 11 | **Security** | **Strong (Web) / Pending Native** | `0` DOM injection/eval sinks, `0` hardcoded secrets, `0` `console.*` calls, `0` `bun audit` vulns (179 pkgs), sandboxed zero-`eval` form evaluator, bounded `DecompressionStream` (`opcZip.ts`). See `SECURITY_AND_PRIVACY_REPORT.md` for full threat model & 3 open hardening/governance items. |
| 12 | **Privacy** | **Pass (Verified Local-Only)** | Live Chromium load made **0 external host requests** (`externalHosts: []`). Content search indexing, AI discovery, and sync are all off by default. `localStorage` stores metadata/preferences/recovery drafts only — never private keys (`DigitalIdStore` uses IndexedDB `CryptoKey`). |
| 13 | **Performance** | **Acceptable Runtime / Large Bundle** | Chromium load: `599 ms` DCL / `605 ms` load, `29.75 MiB` heap. 50-page PDF open: `71.9 ms`; DOCX→PDF `43.43 ms`; XLSX→PDF `14.82 ms`; PPTX→PDF `11.46 ms`; RAG+guard `7.19 ms`. **Bottleneck:** Single JS chunk `3,021.64 kB` (`800.37 kB` gzip) + `pdf.worker` `2,209.73 kB` (`6.6 MB` total `dist/`). Native startup/tok/s/battery `NOT RUNNABLE`. |
| 14 | **Accessibility** | **Good Baseline (Untested Screen Reader)** | Live Home audit: `lang="en"`, `h1Count: 1`, `unlabeledButtons: 0`, `399` ARIA/role/focus occurrences across `src/components/`, all single-line `<img>` tags include `alt`, structural PDF accessibility scorer present. **Incomplete:** Full TalkBack / VoiceOver / NVDA / WCAG 2.2 AA contrast & focus-trap sweep not executed. |
| 15 | **Licensing** | **Pass (Web Deps) / Governance Gap** | `package.json` uses permissive deps (`MIT`/`ISC`/`Apache-2.0`); `public/fonts/` bundles OFL-1.1 `Inter` & `DancingScript` with license texts (`OFL-Inter.txt`, `OFL-DancingScript.txt`). **Gap:** `ATTRIBUTION.toml` & `ATTRIBUTION.md` are missing from this repo snapshot (`AGENTS.md §1.3`). External Rust crates still require `uniffi` `MPL-2.0` `deny.toml` exception and `rsa = "=0.10.0-rc.18"` review. |
| 16 | **Play Store Readiness** | **NOT READY (BLOCKED)** | Policy/privacy drafts exist (`docs/release/PLAY_STORE_AND_PRIVACY.md`), but signed `.aab`, `AndroidManifest.xml` (`POST_NOTIFICATIONS` fix `SEC-03`), 16 KB ELF alignment, Play Integrity/crash review, and final device screenshots are absent/unverified. |
| 17 | **F-Droid Readiness** | **NOT READY (BLOCKED)** | Draft recipe exists (`docs/release/FDROID_RECIPE.yml`), but lacks pinned release commit SHA, external `app/build.gradle.kts` `foss` flavor verification (zero `INTERNET`), and reproducible byte-for-byte build attestation from CI. |

---

## 3. Feature-by-Feature Final Verification Matrix

| Feature Area | Web Source | Android Staged Policy | Status | Truthful Caveat / Gap |
| :--- | :--- | :--- | :--- | :--- |
| Document Library & SAF Rules | `src/library/localLibrary.ts`, `DocumentsView.tsx` | `core/library/LocalDocumentLibrary.kt` | **Verified (Web)** | Content indexing off by default; Room/SAF live binding unverified on Android. |
| PDF Reader & Tiled View | `src/reader/readerModel.ts`, `PdfViewer.tsx` | `feature/reader/PdfReaderState.kt` | **Verified (Web)** | `validateExternalLink` blocks unsafe schemes; password kept in memory only. |
| PDF Edit Workspace | `src/editor/editModel.ts`, `PdfEditWorkspace.tsx` | `feature/editor/PdfEditTransaction.kt` | **Verified (Web)** | Overlay replace patch rather than arbitrary embedded-font reflow editing. |
| Annotations & AcroForms | `src/forms/acroFormModel.ts`, `FormsPanel.tsx` | `feature/forms/FormSandboxPolicy.kt` | **Verified (Web)** | Zero-`eval` sandbox; XFA, RichMedia, arbitrary Acrobat JS unsupported. |
| Digital Signatures & Vault | `src/security/pdfSignatureCore.ts`, `pdfCryptoCore.ts` | `feature/security/PdfSecurityKeystorePolicy.kt` | **Verified (Web, Internal)** | `.pcvault` (AES-256-GCM) ≠ ISO 32000-2 AESV3 PDF writer; cross-vendor PAdES interop untested. |
| Native DOCX Editor | `src/docx/docxCodec.ts`, `DocxEditorWorkspace.tsx` | `feature/docx/DocxEditorPolicy.kt` | **Verified (Web)** | Auxiliary XML preserved; Word/LibreOffice real-world interop untested. |
| Native XLSX Editor | `src/xlsx/xlsxCodec.ts`, `formulaEngine.ts` | `feature/xlsx/XlsxEditorPolicy.kt` | **Verified (Web)** | 41 Excel functions; `XLOOKUP`/`FILTER`/`LAMBDA` return `#UNSUPPORTED!` verbatim. |
| Native PPTX Editor | `src/pptx/pptxCodec.ts`, `PptxEditorWorkspace.tsx` | `feature/pptx/PptxEditorPolicy.kt` | **Verified (Web)** | Animations preserved in XML, not played in editor; charts previewed as placeholders. |
| Extended Formats (`RTF`/`ODF`/`EPUB`/`XML`/`JSON`/`TSV`) | `src/formats/*`, `ExtendedDocumentWorkspace.tsx` | `feature/convert/ConversionPipelinePolicy.kt` | **Partial (Read-Only UI)** | Preview/search/export work; **`capabilities.ts` overstates `nativeEditing: 'full'` vs read-only UI for text formats.** |
| Universal Converter (19 Formats) | `src/conversion/*`, `UniversalConverterModal.tsx` | `feature/convert/ConversionPipelinePolicy.kt` | **Verified (Web)** | `WebP→PDF` partial; `YAML`/`RST`/`LaTeX`/`AsciiDoc` intentionally deferred. |
| Document Scanner | `src/scanner/*`, `DocumentScannerWorkspace.tsx` | `feature/scanner/DocumentScannerPolicy.kt` | **Verified (Web CV)** | Pure CV pipeline verified; native CameraX/autofocus/flash untested. |
| Offline OCR | `src/ocr/*`, `OcrWorkspace.tsx` | `feature/ocr/OfflineOcrPolicy.kt` | **Limited (Web 5×7)** | Built-in `eng` dot-matrix matcher only; real Tesseract 5 + Indic packs absent. |
| Offline AI Assistant (14 Tasks) | `src/ai/assistantEngine.ts`, `OfflineAiPanel.tsx` | `feature/assistant/OfflineAssistantPolicy.kt` | **Verified (Deterministic)** | Local RAG + extractive templates on Web; no native `llama.cpp` inference yet. |
| AI Model Hub & GGUF Import | `src/ai/modelCatalog.ts`, `modelPipeline.ts`, `AiModelHubModal.tsx` | `core/ai-models/AiModelManagerPolicy.kt` | **Verified (Missing Pins)** | 0/11 curated entries have `expectedSha256` pins; `redirect: 'manual'` missing on `fetchImpl`. |
| User-Managed Sync | `src/sync/*`, `SyncManagerModal.tsx` | `feature/sync/SyncEnginePolicy.kt` | **Verified (Web Contracts)** | Default local-only; live WebDAV requires server CORS on browsers; native OkHttp pending. |
| Backup & Recovery (`.pcbak`) | `src/backup/*`, `BackupRecoveryModal.tsx` | `feature/backup/BackupRecoveryPolicy.kt` | **Verified (Web)** | Default encrypted (`PBKDF2-200k` + `AES-256-GCM`), manifest-bound SHA-256, non-destructive restore. |
| Professional Toolkit (16 Tools) | `src/pro/*`, `ProfessionalToolkitModal.tsx` | `feature/pro/ProToolkitPolicy.kt` | **Verified (Web)** | Verified irreversible redaction (content-scrub & rasterize); PDF/A stays best-effort (`canClaimFullCertification = false`). |
| Settings & App Shell | `SettingsView.tsx`, `AppErrorBoundary.tsx`, `App.tsx` | `core/designsystem/*` | **Verified (Web)** | Clean error boundary, layered `Escape`, model hub / sync / backup linked. |

---

## 4. Confirmed Gaps, Discrepancies & Engineering Findings

1. **Capability-Matrix Mismatch (Low–Medium — Honesty Defect):** `src/document/capabilities.ts` sets `nativeEditing: 'full'` for `txt`, `csv`, `markdown`, `html`, `xml`, `json`, and `tsv` (reflecting programmatic `textAdapter.ts` support), while `src/components/ExtendedDocumentWorkspace.tsx` renders **read-only preview and export only** (no text-editing surface).
2. **Missing Pinned Model Checksums (Medium — Supply-Chain Integrity):** `src/ai/modelCatalog.ts` has **0/11** `expectedSha256` values populated, despite `AI_MODEL_SOURCES[1]` advertising SHA-256 verification.
3. **Model Download Redirect Timing (Low–Medium — Defense in Depth):** `src/ai/modelPipeline.ts:682-713` relies on post-response `response.url` validation instead of `redirect: 'manual'`, and returns early on non-2xx responses before inspecting `response.url`.
4. **Asset Governance Files Missing in Snapshot (Medium — Compliance):** `ATTRIBUTION.toml` and `ATTRIBUTION.md` are absent at repo root despite references in `AGENTS.md §1.3` and `NOTICE`.
5. **Single Large Client Bundle (Medium — Performance):** `dist/assets/index-DV6QOWLl.js` is `3,021.64 kB` (`800.37 kB` gzip) with zero `React.lazy()` code-splitting across heavy workspaces (`DOCX`, `XLSX`, `PPTX`, `Scanner`, `OCR`, `Pro Toolkit`).
6. **Monolithic React Containers (Low–Medium — Maintainability):** Five UI files exceed 1,750 lines each (`App.tsx` `2,341` lines), raising future regression risk when adding features.
7. **Unverified Native Platform Stack (Critical Release Blocker):** `crates/`, `app/build.gradle.kts`, `AndroidManifest.xml`, and native CI/device tests do not exist or cannot execute here.

No code was modified during PC-031 because no Critical/High exploitable vulnerability or test regression was found, and the audit brief specifies fixing only approved issues within current scope.
