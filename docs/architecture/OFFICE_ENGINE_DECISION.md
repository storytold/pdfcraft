# PdfCraft — Offline Office Engine Architecture Decision (PC-012)

**Date:** 2026-12-31  
**Status:** **PROPOSED (Awaiting License & Native CI Prototype Review Gate)**  
**Production Integration:** **Deferred to PC-013 / PC-014.** Do **not** link these crates into `apps/pdfcraft-android/` or `src/` until the pre-integration gate in §5 passes.  
**Supporting Evidence:** `docs/audit/OFFICE_ENGINE_EVALUATION.md`, `prototypes/office-engines/`

---

## 1. Executive Decision

PdfCraft will **not** bundle LibreOfficeKit (`MPL-2.0`, ~250–265+ MB APK), ONLYOFFICE (`AGPL-3.0`), Apache POI (JVM/no layout), or docx4j (JAXB/Android incompatibility) inside the core APK.

Instead, PdfCraft adopts a **format-specific pure-Rust modular architecture** inside a future `crates/office` workspace crate (100% `MIT` / `Apache-2.0`, F-Droid reproducible, zero `INTERNET` permission, reusing the existing UniFFI bridge and `deny.toml`-compatible licensing), paired with an **optional external OS-intent handoff** (SAF `ACTION_EDIT` / `ACTION_VIEW`) for users who install Collabora Office / LibreOffice when full desktop fidelity is required.

---

## 2. Recommended Engine Stack by Format

### 2.1 DOCX (Word Processing)
- **Read / Inspect / Safe Round-Trip:** `zip` (`9.10.x`, MIT) + `quick-xml` (`0.43.x`, MIT) bounded streaming AST preserving unknown OOXML parts, relationships, styles, and media bytes.
- **Create / Structured Export:** `docx-rs` (`0.4.x`, MIT) for structured DOCX authoring (complementing existing `crates/export/src/as_docx.rs`).
- **Offline Preview & DOCX → PDF Rendering:**
  - **Tier 1 (Core, Lightweight):** Direct flow layout AST rendered via PdfCraft's PDF/page engine (paragraphs, headings, bold/italic/underline, lists, simple tables, inline PNG/JPEG, basic margins).
  - **Tier 2 (Optional Upgrade, behind Cargo feature flag):** `typst` (`0.15.x`, **Apache-2.0**) implementing a custom in-memory `World` supplied exclusively with approved OFL fonts (`craft-fonts` / `Inter` / `Noto`) for high-quality pagination, headers/footers, and table splitting. Only enable if binary size delta (+10–20 MB) is approved for the target build flavor.
- **Why not LibreOfficeKit?** +250 MB APK and `MPL-2.0` conflict for a feature set where most mobile users need fast read/annotate/convert/basic edit.

### 2.2 XLSX (Spreadsheets)
- **Read / Inspect (Read-only & Large Files):** `calamine` (`0.36.x`, MIT) for fast, low-memory reading of XLSX/XLSB/XLS/ODS.
- **Formula Evaluation & Interactive Editing:** `ironcalc` (`0.9.x`, **MIT OR Apache-2.0**) — headless spreadsheet model + calculation engine (replaces ad-hoc TS formula evaluators; zero `eval()`).
- **Save / Round-Trip & PDF → XLSX Export:**
  - `umya-spreadsheet` (`3.1.x`, MIT) where preserving existing workbook XML/styles during in-place edits is required.
  - `rust_xlsxwriter` (`0.107.x`, **MIT OR Apache-2.0**) for clean write-only generation (`crates/export/src/as_xlsx.rs` in PC-013, fixing the currently broken UI promise in `ToolScreens.kt:329`).
- **Offline Preview & XLSX → PDF Rendering:** Paginated landscape grid renderer honoring column widths, number formatting, borders, and print-area hints where present (emitted directly to PDF bytes).
- **Alternative Rejected:** Apache POI `XSSFWorkbook` causes frequent mobile OOMs unless rewritten to SAX eventusermodel; cannot run cleanly with Rust FFI.

### 2.3 PPTX (Presentations)
- **Read / Inspect / Safe Round-Trip / Slide Ops:** `zip` + `quick-xml` streaming parser preserving slide masters, layouts, themes, media, and speaker notes XML, paired with `ppt-rs` (`0.2.x`, **Apache-2.0**) evaluated on CI for structured slide creation/update (already complements `crates/export/src/pptx.rs`).
- **Offline Preview & PPTX → PDF Rendering:** Fixed-aspect vector slide canvas (16:9 / 4:3 from `p:sldSz`) rendering shapes, text boxes, bullet paragraphs, simple tables, and embedded PNG/JPEG images directly via PdfCraft's PDF/vector pipeline.
- **Alternative Rejected:** Full Impress rendering requires LibreOfficeKit; unnecessary inside core APK when static vector preview + slide reorder/text-edit + external handoff covers primary mobile workflows.

### 2.4 Optional High-Fidelity Companion Fallback (All 3 Formats)
- When a user opens a document containing unsupported features (SmartArt, complex macros, Track Changes, PivotTables, OLE embeds, password-encrypted OOXML), offer an honest banner with **"Open in external editor"** (Android `Intent.ACTION_EDIT` / `ACTION_VIEW` with explicit SAF URI permission grant to Collabora Office, LibreOffice Viewer, or another user-chosen app).
- **Zero bundling, zero licensing entanglement, 0 KB added to core APK.**

---

## 3. Security Invariants (Mandatory for `crates/office`)

Validated in `prototypes/office-engines/ooxmlZip.ts` and `tests/officeEnginePrototypes.test.ts`:
1. **Bounded ZIP extraction:** enforce hard caps on entry count (`500`), per-entry uncompressed size (`16 MiB`), total uncompressed size (`64 MiB`), and compression ratio (`100×`), plus `inflate` output length limits inside zlib/flate2.
2. **Path & integrity checks:** reject `..`, leading `/`, `\`, drive prefixes, and NUL bytes; verify CRC-32 for every inflated entry.
3. **No XXE / DTD expansion:** reject any XML part containing `<!DOCTYPE` or `<!ENTITY`.
4. **Macro safety:** flag `vbaProject.bin`, `vbaData.xml`, and `.xlsm`/`.docm`/`.pptm` payloads; **never execute macros**; strip active macro binaries when producing sanitized copies unless the user explicitly exports an unmodified original copy.
5. **External relationship isolation:** detect `TargetMode="External"` in `.rels` files; **never auto-fetch** remote templates, images, or linked workbooks (zero `INTERNET` permission).
6. **Non-destructive saving:** never silently overwrite the source SAF document; default to `Save a copy` and validate the reopened output archive.
7. **Rust panic boundary:** enforce `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]` and wrap every UniFFI entry point in `catch_unwind` (`AGENTS.md §4`).

---

## 4. Explicit Unsupported Features & Fidelity Trade-Offs (Honest Disclosure)

| Format | Supported in Core `crates/office` Target | Unsupported / Degraded (Disclosed in UI) |
| :--- | :--- | :--- |
| **DOCX** | Paragraphs, headings, bold/italic/underline runs, basic lists, simple tables, inline PNG/JPEG, headers/footers (basic), plain-text extraction, text/table edits, round-trip copy save, basic PDF export | Track Changes/Redline UI, complex floating frames/anchored text boxes, SmartArt, WordArt, OMML math equations, VBA macros, embedded OLE objects, pixel-identical MS Word pagination |
| **XLSX** | Multi-sheet read/write, shared strings, numeric/text/bool/date cells, `ironcalc` core formula evaluation & recalc, cycle/`#DIV/0!` handling, safe save, basic landscape PDF grid export | VBA macros, PowerQuery / external data connections, PivotTable refresh, slicers, conditional-formatting icon sets, complex 3D charts, Excel-exclusive XLL add-ins |
| **PPTX** | Slide titles, bullet/body text, basic shapes, simple tables, speaker notes, slide reorder/add/delete, embedded PNG/JPEG extraction, safe save, 16:9/4:3 PDF export | Slide transitions & animations, embedded audio/video playback, SmartArt, complex master-slide gradient/effect fidelity, live chart editing, VBA macros |
| **All** | Standard unencrypted OOXML (`.docx`, `.xlsx`, `.pptx`) | Password-encrypted OOXML (ECMA-376 Agile/Standard Encryption) — rejected cleanly until crypto support is audited; legacy binary `.doc`/`.xls`/`.ppt` (`.xls` read-only via `calamine` optional later) |

---

## 5. Pre-Integration Gate (Required Before PC-014 Begins)

Do **not** merge any Office crate into production `Cargo.toml` until all five gates pass on a Rust/Android CI host:
1. **License & `cargo-deny` audit:** run `cargo deny check licenses advisories bans` across the transitive dependency graphs of `calamine`, `ironcalc`, `umya-spreadsheet`, `rust_xlsxwriter`, `docx-rs`, `ppt-rs`, `quick-xml`, `zip` (and optional `typst`). Confirm zero `GPL`/`LGPL`/`AGPL`/`MPL-2.0` transitive crates enter `crates/office`.
2. **Per-ABI binary size & 16 KB alignment check:** measure release `.so` delta for `arm64-v8a`, `armeabi-v7a`, `x86_64` and verify `readelf -lW` 16 KB ELF LOAD alignment.
3. **Native Android benchmarks:** run `cargo bench` and physical Android 12+ PSS RAM / startup timing measurements on representative 10 MB DOCX, 50k-cell XLSX, and 50-slide PPTX fixtures.
4. **Corpus & fuzz testing:** test round-trip integrity against real Microsoft Word/Excel/PowerPoint & LibreOffice outputs; run `cargo-fuzz` on the OPC/ZIP + XML entry points.
5. **UI truthfulness review:** update `ToolScreens.kt:329` (PDF → XLSX) and `MainActivity.kt:197-206` (Office picker) only after the corresponding native tool passes end-to-end tests (`AGENTS.md §3`).
