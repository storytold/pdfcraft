# PC-015: Native Offline PPTX Presentation Editor

**Status:** Implemented & verified on Web (`bun test`: 89/89 pass, `tsc --noEmit` clean, Vite build clean, headless Chromium visual checks passing). Android Gradle/Kotlin, Rust, and Microsoft PowerPoint / LibreOffice Impress interoperability checks are **`NOT RUNNABLE`** in this container.

---

## 1. Architecture Overview

Reuses the zero-dependency hardened OOXML OPC/ZIP layer (`src/docx/opcZip.ts`) and integrates through the unified document adapter (`src/document/adapters/officeAdapter.ts`), adding **zero** new npm dependencies and **zero** Adobe assets (`AGENTS.md §1`).

| Module | Responsibility |
| --- | --- |
| `src/pptx/pptxModel.ts` | Pure TypeScript PresentationML model in EMUs (`16:9`, `4:3`, `A4 Landscape`), 5 layouts, 8 preset shapes, 5 transitions, slide CRUD, object CRUD, layer ordering, find/replace, bounded undo/redo, and 4 starter templates (`pitch`, `proposal`, `minimal`, `blank`). |
| `src/pptx/pptxCodec.ts` | Hardened OOXML reader/writer and fidelity scorer (`parsePptxBytes`, `serializePptxBytes`, `measurePptxFidelity`). Preserves untouched parts byte-for-byte (`ppt/theme/*`, `ppt/slideMasters/*`, `ppt/slideLayouts/*`, `ppt/charts/*`, `ppt/comments/*`), slide `layoutRelTarget`, `extraRels`, transitions, and raw `<p:timing>` animation XML. Parses/writes real `ppt/notesSlides/notesSlideN.xml` speaker notes and `ppt/media/*` embedded images. |
| `src/pptx/pptxPdfExport.ts` | `pdf-lib` vector exporter mapping exact EMU slide dimensions to PDF points. Renders backgrounds, shapes, real embedded PNG/JPEG images, WinAnsi-sanitized wrapped text, tables, labeled placeholder boxes for unsupported frames, and optional speaker notes pages. |
| `src/pptx/pptxRecovery.ts` | Isolated `localStorage` autosave recovery (7-day TTL, 1.5M char cap, omits >600 KB media with `mediaOmitted` flag) and version checkpoints (cap 8). |
| `src/components/PptxSlideCanvas.tsx` | Pure SVG/HTML slide canvas supporting drag-to-move, 8-point resize handles, inline double-click text/table cell editing, live filmstrip thumbnails, safe image rendering (`referrerPolicy="no-referrer"` + fallback), and full-screen `PptxPresentOverlay` slideshow mode (`ArrowRight`/`Space`/`ArrowLeft`/`Escape`/`N`). |
| `src/components/PptxEditorWorkspace.tsx` | `CreatePptxModal` + full responsive editor (collapsible filmstrip/inspector on narrow screens, single-row toolbar, Speaker Notes drawer, Format & Slide inspector, compatibility warnings drawer, version history, and safe Save modal defaulting to `Save a copy`). |
| `src/document/capabilities.ts`, `src/document/adapters/officeAdapter.ts` | Upgrades `pptx` to `preview: 'full'`, `nativeEditing: 'partial'`, `pdfConversion: 'partial'`, `search: 'full'`, `supportedExportFormats: ['pptx', 'pdf']` with honest limitation notes. |
| `apps/pdfcraft-android/android/feature/pptx/` | Pure Kotlin policy mirror (`PptxEditorPolicy.kt`, `PptxEditorPolicyTest.kt`) — **`NOT RUNNABLE`** here (no JDK/Gradle/Android SDK). |

---

## 2. Supported, Preserved & Unsupported Features

- **Natively Editable:** Presentation creation (4 templates), add/duplicate/delete/reorder slides, 5 layouts, slide dimensions (`16:9`, `4:3`, `A4 Landscape`), text boxes & rich run formatting (bold, italic, underline, font size, alignment, bullets, text color), 8 preset shapes (`rect`, `roundRect`, `ellipse`, `triangle`, `diamond`, `rightArrow`, `line`, `chevron`), PNG/JPEG embedded images, editable tables (cell text, fill/border, add/remove rows & cols), solid slide backgrounds, transitions (`none`, `fade`, `push`, `wipe`, `cut`), object drag/resize/layer ordering, speaker notes, live thumbnails, slideshow viewer, find & replace, undo/redo, PDF export (optional notes pages).
- **Preserved Byte-for-Byte (with Compatibility Warnings):** Slide masters, slide layouts, themes, extra slide relationships, raw `<p:timing>` animation XML, PowerPoint charts (`CHART_PRESERVED`), SmartArt diagrams (`SMARTART_PRESERVED`), embedded audio/video frames (`EMBEDDED_MEDIA_PRESERVED`), OLE objects (`OLE_OBJECT_PRESERVED`), review comments (`COMMENT_NOTES_PRESERVED`).
- **Simplified / Not Executed Offline:** Gradient/picture backgrounds use a solid preview fallback while preserving original XML (`GRADIENT_BACKGROUND_SIMPLIFIED`); grouped shapes flatten direct child shapes (`GROUP_SHAPE_FLATTENED`); custom vector geometries preview with preset fallback (`CUSTOM_GEOMETRY_SIMPLIFIED`); external hyperlinks are never fetched (`EXTERNAL_LINK_DETECTED`); VBA macro payloads (`vbaProject.bin`, etc.) are **never executed and always stripped on save** (`MACRO_STRIPPED`).
- **Honesty Statement:** PdfCraft does **not** claim full Microsoft PowerPoint fidelity. Complex animations, SmartArt layout engines, embedded media playback, 3D effects, and OLE editing are unsupported offline and flagged in the warnings drawer.

---

## 3. Security Invariants

- Rejects OLE2 encrypted containers (`ENCRYPTED_OOXML`), ZIP bombs (600 entries / 24 MiB entry / 96 MiB total / 120× ratio), path traversal (`PATH_TRAVERSAL`), and XXE/DTD payloads (`XXE_DETECTED`) via `src/docx/opcZip.ts`.
- Strips macro payloads on save (`stripMacroParts`).
- Detects external relationships in `.rels` files regardless of `Target`/`TargetMode` attribute ordering.
- Safe Save modal defaults to `Save a copy (recommended)`; overwriting the source file requires explicit selection.
- `PptxPresentOverlay` handles `Escape` in the capture phase and `App.tsx` respects `e.defaultPrevented`, ensuring exiting slideshow mode never discards or closes the active presentation.

---

## 4. Measured Golden-File Verification & Benchmarks

Executed via `bun test` (`tests/pptxEditor.test.ts`, **89 pass, 0 fail** across 11 files, 315 assertions in 4.23s):

| Test / Benchmark | Measured Result |
| --- | --- |
| 4 starter templates (`pitch`, `proposal`, `minimal`, `blank`) round-trip fidelity | **100.0%** overall; valid `%PDF-` export for all 4 |
| Import → Edit → Export → Reopen (slides CRUD, rich text, shapes, PNG image bytes, table cells & fills, exact 16:9→4:3 scaled EMU bounds, layer order, speaker notes, PDF w/ notes) | **Pass** (table `wEmu = 4,114,800` exact 4:3 scale; header fill `#0F172A`, body fill `#ECFDF5`) |
| Preservation & Macro Stripping (chart XML byte-for-byte, slide master, `rId90`, raw `<p:timing>` `presetID="16"`, SmartArt, comments, external links, VBA stripped) | **Pass** |
| Security limits (OLE2 encrypted, XXE/DTD, path traversal) | **Pass** |
| `OfficeDocumentAdapter` integration (preview, search, export PDF & PPTX) | **Pass** |
| Recovery snapshot & version checkpoint round-trip | **Pass** |
| **40-slide deck benchmark** (`40` slides, `126` objects, shapes + tables + text + notes) | `build=46.3ms`, `serialize=11.1ms`, `parse=22.0ms`, `zipBytes=101,111` (**~80.5ms** total test) |

### Defects Caught & Fixed During Verification

1. **External relationship attribute ordering (`src/docx/opcZip.ts`):** Previously required `TargetMode="External"` before `Target="..."`. Fixed to inspect attributes independently on every `<Relationship>` tag.
2. **Table / graphicFrame transform parsing (`src/pptx/pptxCodec.ts`):** `parseXfrm` previously only matched `<a:xfrm>`, causing `<p:graphicFrame><p:xfrm>` tables to reset to `(0, 0, 2", 1")` in the top-left corner. Caught via headless Chromium screenshot inspection; fixed to accept both `a:xfrm` and `p:xfrm` with exact round-trip regression assertions.
3. **Table cell fill shadowed by border `<a:solidFill>` (`src/pptx/pptxCodec.ts`):** `parseTableElement` matched the first `<a:solidFill>` inside `<a:tcPr>`, which belonged to `<a:lnL>` border gray (`#CBD5E1`) instead of the cell background (`#0F172A`, `#ECFDF5`). Caught visually on Slide 3; fixed by stripping `<a:ln[LRTB]>` before reading cell fill, with regression assertions.
4. **Slideshow `Escape` propagation (`src/components/PptxSlideCanvas.tsx`, `src/App.tsx`):** Pressing `Escape` in Present mode previously bubbled to `App.tsx`'s global listener and closed the entire editor. Fixed with capture-phase `stopImmediatePropagation()` plus `e.defaultPrevented` guard in `App.tsx`.
5. **Mobile `390×844` layout (`src/components/PptxEditorWorkspace.tsx`):** Filmstrip and inspector now default to collapsed on `< 768px` / `< 1024px` viewports so slides fill phone screens with zero horizontal overflow (`scrollW === vw === 390`).

---

## 5. `NOT RUNNABLE` Checks in This Container

- Android Kotlin/Gradle compilation & unit tests (`PptxEditorPolicy.kt`, `PptxEditorPolicyTest.kt`) — no JDK/Gradle/Android SDK.
- Rust engine compilation / `cargo test` / `cargo-fuzz` — no `rustc`/`cargo`.
- Live interoperability tests opening exported `.pptx` files in **Microsoft PowerPoint** or **LibreOffice Impress**.
