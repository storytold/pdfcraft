# PC-013: Native Offline DOCX Editing

**Date:** 2026-12-31  
**Status:** Implemented & verified on Web companion (`src/docx/`, `src/components/DocxEditorWorkspace.tsx`). Android Kotlin policy mirror authored (`apps/pdfcraft-android/android/feature/docx/`) — **NOT RUNNABLE** in this container (no JDK/Gradle/Android SDK/Rust toolchain).

---

## 1. Design Principle & Honesty Guarantee

PdfCraft **never converts a `.docx` file to PDF merely to pretend that it is editable**. Opening any `.docx` document routes directly to `DocxEditorWorkspace`, which parses the OOXML ZIP/XML container into a structured editable AST, preserves untouched auxiliary package parts byte-for-byte on save, emits explicit compatibility warnings for unsupported Word features, and refuses encrypted/malformed files with actionable errors.

Zero third-party Office or compression npm packages were added (`package.json` unchanged). All archive compression/decompression uses standard Web Streams (`CompressionStream('deflate-raw')` / `DecompressionStream('deflate-raw')`).

---

## 2. Architecture

| Layer | Path | Responsibility |
| :--- | :--- | :--- |
| OPC / ZIP & Safe XML | `src/docx/opcZip.ts` | Pure browser/Bun ZIP reader/writer (`CompressionStream` / `DecompressionStream`), CRC-32 validation, streaming byte-budget ZIP-bomb guard, entry/ratio caps, path-traversal blocking, OLE encrypted container rejection, DTD/ENTITY/XXE rejection, macro detection/stripping (`vbaProject.bin`, `vbaData.xml`), external relationship detection, and balanced nested XML element extraction (`extractBalancedElements`). |
| Document AST & Safety | `src/docx/docxModel.ts` | Typed AST (`DocxDocument`, `DocxParagraph`, `DocxRun`, `DocxTable`, `DocxImageBlock`, `DocxPageBreakBlock`, `DocxMargins`, `DocxPageSize`, `DocxHeaderFooter`, `DocxCompatibilityWarning`, `preservedParts`), starter templates (`blank`, `letter`, `report`, `notes`), formatting/table/block ops, `findAndReplaceDocx`, `countDocxMatches`, `extractDocxPlainText`, `computeDocxStats`, bounded immutable undo/redo (`createDocxHistory`), safe autosave recovery journal (`localStorage`), and version checkpoints. |
| Codec, PDF Export & Fidelity | `src/docx/docxCodec.ts` | `parseDocxBytes`, `serializeDocxBytes` (round-trips untouched OOXML parts while stripping macros), paginated `exportDocxToPdf` via `pdf-lib`, and `measureDocxFidelity` weighted 0–100% round-trip metric scorer. |
| Workspace UI | `src/components/DocxEditorWorkspace.tsx` | `CreateDocxModal` and `DocxEditorWorkspace`: top bar (undo/redo, find/replace, version history, print preview, PDF export, save), expandable compatibility warning banner, autosave recovery banner, formatting ribbon, responsive paginated sheet editor, find & replace bar, print preview (`window.print()`), page setup drawer, version history drawer, save modal (defaults to **Save a copy**; explicit checkbox required for **Overwrite original**), and capture-phase shortcuts (`Escape`, `Ctrl/Cmd+Z/Y/S/F`). |
| Capability & Adapter Wiring | `src/document/capabilities.ts`, `src/document/adapters/officeAdapter.ts` | Upgraded `docx` to `preview: 'full'`, `nativeEditing: 'partial'`, `pdfConversion: 'partial'`, `search: 'full'`, `supportedExportFormats: ['docx', 'pdf']`. `xlsx` and `pptx` remain honestly Tier-0 (`none`). |
| Library & Create Wiring | `src/components/CreateConvertView.tsx`, `src/App.tsx` | `Word document (.docx)` creation card, `New DOCX` capability row action, `.docx` file-picker & drag-drop import, `.docx` MIME sharing, `.docx` content search indexing, and direct routing to `DocxEditorWorkspace`. |
| Android Policy Mirror | `apps/pdfcraft-android/android/feature/docx/DocxEditorPolicy.kt`, `DocxEditorPolicyTest.kt` | Mirror of compatibility warning detection, save target policy (copy-first + explicit overwrite confirmation), ZIP/macro security caps, and recovery journal TTL rules. |

---

## 3. Implemented Features

- **Document lifecycle:** Create from 4 starter templates (`blank`, `letter`, `report`, `notes`), open `.docx` natively from library/picker/drag-drop, save `.docx` copy or explicitly confirmed overwrite, download `.docx`, export paginated `.pdf` (download or save to library).
- **Rich editing:** Paragraphs, character formatting (bold, italic, underline, strikethrough, text color, highlight), font family & size, paragraph styles (`Normal`, `Title`, `Subtitle`, `Heading 1–3`, `Quote`, `Code`), alignment (left/center/right/justify), bullet & numbered lists with nesting levels, indent/outdent, line spacing, page breaks, and block reordering/deletion.
- **Tables & media:** Insert/delete tables, row/column CRUD, header shading preservation, auto-wrapping editable cells, PNG/JPEG image insertion, resize slider, and alt text.
- **Page setup:** Paper size (`Letter`, `A4`, `Legal`), portrait/landscape orientation, margin presets (`normal`, `narrow`, `wide`) + custom pt inputs, editable headers & footers with optional page numbers.
- **Productivity & safety:** Find & replace (match case, whole word, single/all replace), bounded undo/redo stack, safe debounced autosave recovery journal (isolated from source bytes), version checkpoints with restore, compatibility warning banner, and print preview.

---

## 4. Security Invariants

1. **No arbitrary archive bombs:** Streaming decompressed byte cap, max entry count, and max compression ratio enforced in `opcZip.ts`.
2. **No path traversal or CRC corruption:** Entry names containing `..`, leading `/`, or `\`, and mismatched CRC-32 checksums are rejected.
3. **No XXE/DTD injection:** XML containing `<!DOCTYPE`, `<!ENTITY`, or entity expansion patterns is rejected before parsing.
4. **No macro execution:** `vbaProject.bin` and `vbaData.xml` are flagged with warnings and stripped on re-save.
5. **No encrypted container faking:** OLE/CFB encrypted `.docx` payloads are rejected cleanly instead of failing silently or converting to PDF.
6. **External relationships flagged:** External hyperlinks/targets are recorded as compatibility warnings.
7. **Non-destructive save:** Save dialog defaults to `Save a copy` and disables `Overwrite original` until an explicit confirmation checkbox is checked; rebuilt archives are round-trip parsed before committing any write.

---

## 5. Measured Import/Export Fidelity (`tests/docxEditor.test.ts`)

Measured via `measureDocxFidelity(original, reparsed)` after full `serializeDocxBytes → parseDocxBytes` round-trip in `bun test`:

| Corpus Document | Overall | Text | Structure | Formatting | Media | Deltas |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| Starter: `blank` | **100%** | 100% | 100% | 100% | 100% | `[]` |
| Starter: `letter` | **100%** | 100% | 100% | 100% | 100% | `[]` |
| Starter: `report` | **100%** | 100% | 100% | 100% | 100% | `[]` |
| Starter: `notes` | **100%** | 100% | 100% | 100% | 100% | `[]` |
| **Rich Corpus** (typography, XML special chars `<alpha> & "beta"`, nested bullet/numbered lists, quote, shaded table, PNG image, headers/footers/page numbers, A4 margins, page break) | **100%** | 100% | 100% | 100% | 100% | `[]` |

Two real fidelity bugs were caught and fixed during corpus testing:
- Stripped `<w:fldSimple>` / `<w:fldChar>` page-number field text inside `parseHeaderFooterXml` so footers no longer absorbed literal `"Page 1"`.
- Suppressed phantom empty paragraphs emitted before standalone `<w:br w:type="page"/>` blocks in `parseDocxBytes`.

---

## 6. Known Limitations & Unsupported Word Features

Compatibility warnings are surfaced in the editor banner when these structures are detected (untouched auxiliary OOXML parts remain preserved byte-for-byte on save):
- Track Changes (`w:ins` / `w:del`) revision editing UI.
- Comments panel & threaded review replies.
- Footnotes and endnotes editing UI.
- OMML equations/math layout.
- Embedded charts & SmartArt editing/rendering.
- Floating text boxes, complex drawing canvases, and embedded OLE objects.
- Dynamic Word fields (TOC rebuild, cross-references, mail merge).
- Password-protected / IRM-encrypted OLE `.docx` containers (rejected cleanly).
- Real-world Microsoft Word / LibreOffice interoperability corpus and Rust `crates/office` + Android Compose/JUnit runtime execution remain **`NOT RUNNABLE`** in this container.
