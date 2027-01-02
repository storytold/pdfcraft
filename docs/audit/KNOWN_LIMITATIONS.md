# PdfCraft — Known Limitations (PC-031)

**Date:** 2027-01-02  
**Applies To:** `pdfcraft-web` v`0.18.0` (Web Companion) & Staged Android Companion Policies

This document lists confirmed, honest product and platform limitations so users and reviewers never encounter overstated claims.

---

## 1. Platform & Runtime Boundaries

- **Web Companion vs. Native Android:** This workspace builds and tests the TypeScript/React Web Companion (`dist/`). Native Android Gradle app code (`app/build.gradle.kts`, `AndroidManifest.xml`, Compose screens) and the Rust engine (`crates/*`) live outside this workspace and could not be compiled or executed here.
- **No Cloud AI Service:** PdfCraft does not connect to remote LLM APIs. All assistant tasks run locally.
- **Offline Cold-Start PDF Worker (Web):** Production builds bundle `pdf.worker-BgryrOlp.mjs` locally (`dist/assets/`), but no Service Worker is registered yet for cold-offline PWA caching after first load.

---

## 2. Unsupported or Partial Document Features

- **PDF Editing:** Page-level text editing in the Web Companion uses overlay replacement patches rather than arbitrary embedded-font reflow editing.
- **Password Protection (Web):** Exports an authenticated `.pcvault` envelope (`PBKDF2-SHA256` + `AES-256-GCM`) for PdfCraft round-tripping. Native ISO 32000-2 per-object AESV3 (`/V 5 /R 6`) PDF writing for universal third-party reader unlock requires the native Rust engine.
- **Digital Signatures:** Web PAdES-B-B incremental signing and CMS verification are tested internally; **cross-vendor verification** in Adobe Acrobat, Foxit, and EU DSS has **not** yet been executed.
- **AcroForms & PDF JS:** Uses a strict zero-`eval` expression sandbox. **XFA forms, RichMedia, arbitrary Acrobat JavaScript, and embedded Flash/3D** are unsupported.
- **PDF/A Compliance:** Pure-TypeScript preparation strips JavaScript/Launch actions and writes `PDF/A-2b` XMP metadata, but does **not** run veraPDF certification or automatic font subset embedding (`canClaimFullCertification = false`).
- **Redaction:** Text-stream scrubbing (`content-scrub`) removes literal/hex text strings, annotations, and metadata and re-scans the output; **image-embedded text on scanned pages** requires `rasterize-pages` (full fresh-PDF rebuild).
- **DOCX Editing:** Track Changes, SmartArt, embedded charts, OMML math, floating text boxes, and comments trigger compatibility warnings and are preserved untouched rather than fully editable. Macro-enabled payloads (`vbaProject.bin`) are never executed and are stripped on re-save.
- **XLSX Editing:** Supports 41 Excel formula functions. Unsupported functions (`XLOOKUP`, `FILTER`, `LAMBDA`, etc.) remain verbatim in XML and evaluate as `#UNSUPPORTED!`. PivotTables, slicers, sparklines, conditional formatting, data validation, and array formulas emit warnings and stay preserved untouched.
- **PPTX Editing:** Slide masters, layouts, theme XML, and animation XML (`<p:timing>`) are preserved on round-trip, but animations do **not** play inside the editor. SmartArt, embedded charts, OLE objects, audio/video, custom geometry, and gradient fills are simplified or shown as placeholders.
- **Extended Formats (`RTF`, `ODT`, `ODS`, `ODP`, `EPUB`, `XML`, `JSON`, `TSV`, `TXT`, `CSV`, `Markdown`, `HTML`):** `ExtendedDocumentWorkspace.tsx` provides **read-only preview, search, and export** (no inline text editor UI yet, even though `capabilities.ts` lists `nativeEditing: 'full'` on the underlying adapter contract for text formats). DRM-encrypted EPUBs and encrypted ODF files are rejected.
- **Deferred Formats:** `YAML`, `RST`, `LaTeX`, and `AsciiDoc` are intentionally deferred behind quality gates.
- **Image Conversion:** `WebP → PDF` is marked `partial` because raw `pdf-lib` cannot natively embed WebP without host raster decoding.

---

## 3. OCR, Scanner, AI & Sync Limitations

- **OCR (Web):** Built-in `eng` engine is a clean-room **5×7 dot-matrix bitmap matcher** tuned for crisp ASCII block text (100% on synthetic corpus only). It is **not** a substitute for Tesseract 5 on real-world multi-font photography, handwriting, or multilingual scripts (**Hindi `hin` and Gujarati `guj` are not yet supported**).
- **Document Scanner (Web):** Pure CV pipeline (edge detection, perspective unwarp, adaptive B&W) runs locally, but native Android **CameraX** autofocus, flash/torch, and gallery EXIF behavior require physical-device validation.
- **Offline AI Assistant (Web):** All 14 assistant tasks run deterministic local hybrid RAG (BM25 + hashed vectors) and extractive/template synthesis. **Neural LLM token generation** requires native `llama.cpp` GGUF inference on Android (`:ai` process).
- **AI Model Catalog Checksums:** **0 of 11** curated entries in `src/ai/modelCatalog.ts` currently carry pinned `expectedSha256` digests; integrity verification against a hash relies on optional user-supplied SHA-256 until release artifacts are pinned.
- **User-Managed Sync (Web):** Browser-based WebDAV/Nextcloud requests require CORS headers on the user's server (native Android OkHttp has no CORS restriction). OAuth 2.0 providers (Google Drive, Dropbox, OneDrive) implement PKCE `S256` URL builders and require user/build-supplied public Client IDs; live remote OAuth flows were not executed in this offline container.

---

## 4. Performance, Compatibility & Accessibility Limitations

- **Large Web Bundle:** `dist/assets/index-*.js` is **`3,021.64 kB` (`800.37 kB` gzip)** plus `pdf.worker` **`2,209.73 kB`** (`6.6 MB` total `dist/`), with zero lazy code-splitting across workspaces. Low-end mobile browsers may experience higher initial parse/compile time.
- **Large In-Memory Processing:** Very large PDFs/archives or 100+ page OCR batches stay in browser memory / IndexedDB rather than streaming directly to native disk/SAF trees.
- **Untested Cross-Browser / Assistive Tech:** Browser verification ran on headless Chromium only; Safari/iOS WebKit, Firefox, TalkBack, VoiceOver, and NVDA manual passes remain open.
- **Hardware / Battery / Thermals:** Startup latency, RAM, `llama.cpp` tok/s, and battery draw on Android 12–16 low/mid/high-end devices and ARM64/x86_64 tablets are unmeasured here.
- **Asset Governance Files:** `ATTRIBUTION.toml` and `ATTRIBUTION.md` are absent from this companion repo root (expected in the upstream desktop/Rust monorepo).
