# PdfCraft Android — Offline Office Engine Evaluation

**Task:** PC-001  
**Baseline Audited:** `android-port` @ `8cd630a77f63afe150b1f53cf07d1d942758f4c6`

---

## 1. Current Office Format State (Verified Against Code)

Several critical mismatches exist between UI labels, code comments, and actual Rust engine capabilities:

| Direction / Format | Android UI Exposure | Engine Reality | Status | Evidence |
| :--- | :--- | :--- | :--- | :--- |
| **PDF → Word (`.docx`)** | `ToolScreens.kt:328`, `AppViewModel.kt:2126` | Implemented (`pdfcraft_export::docx`) | Implemented (Unverified Runtime) | `crates/export/src/as_docx.rs`, `crates/engine/src/compare.rs:140,301` |
| **PDF → PowerPoint (`.pptx`)** | `ToolScreens.kt:329`, `AppViewModel.kt:2129` | Implemented (`pdfcraft_export::pptx`) | Implemented (Unverified Runtime) | `crates/export/src/pptx.rs`, `crates/engine/src/compare.rs:141,302` |
| **PDF → RTF (`.rtf`)** | `ToolScreens.kt:328`, `AppViewModel.kt:2127` | Implemented (`pdfcraft_export::rtf`) | Implemented (Unverified Runtime) | `crates/export/src/as_rtf.rs`, `crates/engine/src/compare.rs:143` |
| **PDF → HTML (`.html`)** | `ToolScreens.kt:330`, `AppViewModel.kt:2130` | Implemented (`pdfcraft_export::html`) | Implemented (Unverified Runtime) | `crates/export/src/as_html.rs`, `crates/engine/src/compare.rs:142` |
| **PDF → Markdown (`.md`)** | Not checked in `ToolScreens` dropdown (verify) | Implemented (`pdfcraft_export::markdown`) | Engine Ready | `crates/export/src/as_markdown.rs`, `crates/engine/src/compare.rs:144` |
| **PDF → Excel (`.xlsx`)** | **Offered in UI!** (`ToolScreens.kt:329`, `AppViewModel.kt:2128`) | **MISSING!** `OfficeFormat` has no `Xlsx`; `doc_export_office` rejects `.xlsx` with `InvalidArgs` | **Broken / Missing** | `crates/engine/src/catalog.rs:87` (`Planned("M10")`), `crates/engine/src/compare.rs:139-167`, `crates/automation/src/a11y/documents.rs:7-8` |
| **Office (`.docx`/`.xlsx`/`.pptx`/`.doc`/`.xls`/`.ppt`/`.rtf`) → PDF** | **Offered in picker!** (`MainActivity.kt:197-206`, `OFFICE_TYPES`) | **MISSING!** `convert_to_pdf("report.docx", ...)` returns `"this file type can't be converted; use a PDF, an image or a .txt file"` | **Broken / Missing** | `crates/create/Cargo.toml:3`, `crates/engine/src/tests.rs:1466-1467,1488-1489` |
| **Native DOCX / XLSX / PPTX Editing & Viewing** | None | None | **Missing** | No OOXML parser/editor/renderer crates in workspace |

> **Immediate P0 bug:** Users can select `.xlsx` in Export and `.docx`/`.xlsx`/`.pptx`/`.rtf` in Create PDF / Combine, yet the Rust engine rejects both at runtime.

---

## 2. Candidate Evaluation Matrix (Offline DOCX, XLSX, PPTX)

| Candidate | Scope (View / Edit / PDF Convert) | Android Compatibility | License | Visual Fidelity | Maintenance | APK Size Impact (per ABI / total) | F-Droid Feasibility |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **1. Pure-Rust OOXML Core** (`calamine` + `rust_xlsxwriter` + `docx-rs` + `quick-xml` + `zip`) + PdfCraft renderer/Compose UI | Read/write data, basic editing, structured PDF export (no full desktop pagination parity) | **Excellent** (cross-compiles via existing `cargo-ndk` pipeline) | **MIT / Apache-2.0** (`calamine` MIT, `rust_xlsxwriter` MIT OR Apache-2.0, `docx-rs` MIT) | **Low–Medium** (misses complex Word SmartArt, nested floats, advanced Excel charts/formulas, PowerPoint animations) | **High** (active Rust crates; you own layout engine) | **Very Small** (+1–4 MB in `libpdfcraft_android.so`) | **Excellent** (pure source, zero proprietary blobs, matches `AGENTS.md §1` & `deny.toml`) |
| **2. Extend existing `pdfcraft-export`** (add `as_xlsx.rs` using inferred tables + `zip.rs`) | PDF → XLSX export only | **Excellent** (zero new deps beyond `flate2`) | **MIT OR Apache-2.0** | **Good** for table extraction into spreadsheets | **High** (owned in-repo) | **Negligible** (<100 KB) | **Excellent** |
| **3. LibreOfficeKit (`liblo-native-code.so`)** | Full view, edit & high-fidelity Office → PDF conversion (Writer/Calc/Impress) | **Hard** (heavy C++ NDK build, large RAM/CPU, complex JNI tiled rendering) | **MPL-2.0** (weak copyleft; unmodified files stay open) | **Very High** (best OSS fidelity to MS Office) | **High** (Document Foundation / Collabora active) | **Very Large** (~200–250 MB total APK typical for LibreOffice Android) | **Possible but heavy** (`org.documentfoundation.libreoffice` is on F-Droid; huge build time & CI complexity) |
| **4. ONLYOFFICE Core** | Full view, edit & conversion | **Moderate–Hard** (large native + webview editor stack) | **AGPLv3** (official mobile store apps carry proprietary terms) | **Very High** | **High** | **Very Large** (~250–350 MB APK) | **Poor / Disqualified** (AGPLv3 incompatible with PdfCraft `MIT OR Apache-2.0` policy and `AGENTS.md §2`; official app not on F-Droid) |
| **5. Apache POI (Java/JVM)** | Programmatic read/write of DOCX/XLSX/PPTX only (**NO rendering, NO PDF conversion**) | **Poor** (heavy DOM heap → OOM on large files, dex bloat, Java desktop API gaps) | **Apache-2.0** | **N/A** (no layout/render) | **High** | **Large** (+15–30 MB DEX/deps) | **OK** (Apache-2.0, but poor UX & memory fit) |
| **6. Modular Plugin APK / Separate Engine App** (Optional Companion) | High-fidelity conversion/editing delegated to optional LibreOfficeKit plugin APK | **Good** (isolates RAM/size from core PDF reader) | **MPL-2.0** isolated in separate package | **Very High** when installed | **Medium** (two release tracks, IPC contract) | **Core APK stays small (~15–25 MB)**; plugin ~180–230 MB optional | **Good** (both F-Droid compatible, clean license boundary) |

---

## 3. Recommended Strategy (Phased, Risk-Managed)

1. **Phase 0 (Immediate Truthfulness — Sprint 1):**
   - Hide or clearly mark **Excel (`.xlsx`) export** and **Office → PDF import** in Android UI until actually implemented, OR ship minimal `as_xlsx.rs` (Phase 1) so UI never promises a broken action.
   - Fix `MainActivity.kt:197-206` comment and picker filter to reflect actually supported input formats (`PDF`, images, `.txt`).
2. **Phase 1 (Lightweight Pure-Rust Core — F-Droid & Play Safe):**
   - Implement `crates/export/src/as_xlsx.rs` reusing existing `layout::tables()` and `zip.rs` to deliver **PDF → XLSX** with zero external binary bloat.
   - Add a new `pdfcraft-office` workspace crate built on `calamine` (MIT), `rust_xlsxwriter` (MIT/Apache-2.0), `docx-rs` (MIT), and existing `flate2`/`quick-xml`:
     - Support offline **Office metadata/text extraction**, **basic DOCX/XLSX/PPTX viewing** in native Compose (fast, low RAM, tablet-friendly), and **basic Office → PDF conversion** (clearly warning on unsupported advanced layouts/charts).
     - Keeps core APK lean, fully `MIT OR Apache-2.0` compliant, and 100% reproducible on F-Droid.
3. **Phase 2 (Optional High-Fidelity Companion / Plugin Evaluation):**
   - **Do NOT** embed LibreOfficeKit (`+200 MB`, MPL-2.0, heavy C++ build) inside the core `pdfcraft-android` APK on day one.
   - Only if user demand requires desktop-grade complex DOCX/XLSX/PPTX WYSIWYG editing and pixel-accurate Office → PDF conversion, offer an **optional MPL-2.0 LibreOfficeKit companion plugin APK** via clean IPC/SAF boundary (keeping PdfCraft core fast, small, and permissively licensed).
   - **Disqualify ONLYOFFICE (AGPLv3)** and **Apache POI (no rendering, OOM risk)**.

---

## 4. Key Trade-Offs & Risks

- **Fidelity vs Binary Size:** Pure Rust (`+2–4 MB`) cannot match LibreOfficeKit (`+200 MB`) on complex Word pagination, Excel pivot/macro evaluation, or PowerPoint animations. Setting explicit user expectations ("Standard Offline Mode" vs optional high-fidelity plugin) avoids churn.
- **Formulas & Macros:** Neither pure-Rust readers nor safe mobile PDF converters should execute untrusted VBA/Office macros. Document read/convert pipelines must treat OOXML ZIP bombs (decompression ratio caps) and XXE/entity expansion as hostile inputs.
- **License Policy:** If LibreOfficeKit is ever considered even as a plugin, it shares MPL-2.0 governance with `uniffi` — requires explicit `AGENTS.md` / owner sign-off.
