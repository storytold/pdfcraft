# PdfCraft — Next Version Roadmap (PC-031)

**Date:** 2027-01-02  
**Baseline:** `v0.18.0` (Web Companion verified at `218/218` tests, `0` CVEs; Native Android/Rust release gates blocked pending external CI & device execution)

---

## Phase 1 — `v0.19.0`: Release Gate Closure & Hardening (Immediate Priority)

1. **Unify Monorepo Verification & Native CI**
   - Execute `cargo test --workspace`, `cargo-fuzz`, `cargo xtask ci`, `cargo xtask assets`, and `./gradlew testDebugUnitTest` + Compose UI/instrumentation tests on the authoritative Android + Rust repository.
   - Verify **16 KB ELF page alignment** on `arm64-v8a` / `x86_64`, resolve `uniffi` `MPL-2.0` `deny.toml` exception, complete `rsa = "=0.10.0-rc.18"` audit, and fix `SEC-03` (`POST_NOTIFICATIONS` + API 33+ runtime prompt).
   - Confirm zero `INTERNET` permission in `foss` builds and pin the release commit SHA in `FDROID_RECIPE.yml`.
2. **Pin Curated AI Model Checksums & Harden Download Redirects**
   - Populate verified `expectedSha256` digests for all `11` entries in `src/ai/modelCatalog.ts` (or clearly remove unpinned SHA-256 marketing text until audited).
   - Update `src/ai/modelPipeline.ts` `fetchImpl` to use explicit redirect validation (`redirect: 'manual'` or hop-by-hop allowlist check) before reading response bodies or handling non-2xx replies.
3. **Align Capability Claims & Extended Text Editing**
   - Either add a lightweight inline text editor inside `ExtendedDocumentWorkspace.tsx` for `txt`/`csv`/`markdown`/`xml`/`json`/`tsv` (keeping `html` inert unless user explicitly opts into raw source edit) **or** downgrade UI-facing `nativeEditing` metadata in `capabilities.ts` so UI and contract match 100%.
4. **Restore Asset Governance Visibility**
   - Sync `ATTRIBUTION.toml` and generated `ATTRIBUTION.md` into the companion repo (or document explicit link to the monorepo root manifest).
5. **Cross-Vendor Interop & Physical Device Matrix**
   - Execute real round-trip tests against Microsoft Word/Excel/PowerPoint, LibreOffice, and Adobe Acrobat (including PAdES-B-B signature verification and veraPDF PDF/A checks).
   - Capture Android 12–16 low/mid/high-end + tablet benchmarks, battery draw, CameraX autofocus/EXIF tests, and Play Store screenshots.

---

## Phase 2 — `v0.20.0`: Performance, Modularity & Offline Web PWA

1. **Bundle Code-Splitting (`React.lazy`)**
   - Split heavy workspaces (`DocxEditorWorkspace`, `XlsxEditorWorkspace`, `PptxEditorWorkspace`, `DocumentScannerWorkspace`, `OcrWorkspace`, `ProfessionalToolkitModal`, `AiModelHubModal`, `SyncManagerModal`, `BackupRecoveryModal`) to bring the initial JS chunk well below `500 kB`.
2. **Decompose Monolithic Containers**
   - Break up `src/App.tsx` (`2,341` lines), `PdfViewer.tsx` (`2,253`), and Office workspaces into focused hooks/sub-views/controllers to reduce regression risk and improve readability.
3. **Web Offline PWA Support**
   - Add a Service Worker precaching `pdf.worker-*.mjs`, OFL fonts, and app shell assets for true cold-offline Web viewing.
4. **Fail-Closed Hashing in Web Crypto Checks**
   - Replace `noncrypto-*` fallback in `src/sync/syncSecurity.ts` for integrity-critical verification paths (explicit error when `crypto.subtle` is unavailable).
5. **Full Assistive-Technology & Keyboard Audit**
   - Run manual TalkBack, VoiceOver, NVDA, high-contrast, dynamic font scaling, and modal focus-trap sweeps across all 19 workspaces.

---

## Phase 3 — `v0.21.0`: Native Intelligence, Indic OCR & Advanced Interop

1. **Native On-Device `llama.cpp` Runtime (`:ai` Process)**
   - Replace deterministic Web synthesis on Android with optional user-imported GGUF inference (`arm64-v8a` CPU baseline + opt-in Vulkan/OpenCL), live token streaming, thermal/RAM throttling, and `sqlite-vec` + FTS5 persistent hybrid RAG.
   - Wire `PC-006` `searchPrivacy` per-document exclusions into `OfflineAiPanel` semantic search.
2. **Native Tesseract 5 OCR + Indic Script Support**
   - Integrate SHA-256-verified `eng`, `hin`, and `guj` `traineddata` packs with OFL Unicode fonts (`Noto Sans Devanagari` / `Noto Sans Gujarati` via `craft-fonts`) and benchmark real-world CER/WER on camera-captured documents.
3. **Native ISO 32000-2 PDF Encryption (`/V 5 /R 6`) & veraPDF Gate**
   - Ship native AESV3 password protection in `crates/crypt` for universal third-party PDF reader compatibility (retaining `.pcvault` import support for legacy Web backups).
   - Add CI veraPDF validation to unlock true PDF/A certification where checks pass.
4. **Expanded Sync & Conflict UX**
   - Complete Android OkHttp WebDAV, SAF `DocumentFile` folder sync, Keystore token encryption, Custom Tabs OAuth PKCE, and `WorkManager` unmetered scheduling.
   - Add inline text/Office conflict diff previews before resolution.

---

## Phase 4 — `v1.0+`: Deeper Office Fidelity & Long-Tail Formats

- Expand XLSX formula library (`XLOOKUP`, `FILTER`, `INDEX/MATCH` refinements, chart rendering fidelity) and DOCX Track Changes / comments / OMML rendering.
- Re-evaluate deferred formats (`YAML`, `RST`, `LaTeX`, `AsciiDoc`) only with lightweight, permissively licensed, zero-telemetry offline parsers.
- Add streaming disk-backed pipelines for 100+ page OCR batches and multi-GB model/backup exports via Android SAF.
