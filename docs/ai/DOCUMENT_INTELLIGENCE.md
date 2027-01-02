# PC-021: Format-Honest Document Intelligence Capabilities

**Principle:** Every AI feature operates strictly on **actual extracted text and structure** provided by PdfCraft's existing adapters (`src/document/types.ts`, `crates/engine`, `PC-020` OCR). If a format has limited extraction (e.g., complex PDF charts, embedded scanned images without OCR, encrypted files), the AI subsystem discloses that honestly rather than guessing.

---

## 1. Per-Format Intelligence Matrix

| Format | Extraction Source | Grounding Anchor | Planned AI Capabilities (`PC-023`) | Honest Limitations |
| :--- | :--- | :--- | :--- | :--- |
| **PDF (text layer)** | Rust PDF engine / `PdfEngineFacade` | `page` (1-indexed), optional heading | Summarize, grounded Q&A, explain selection, extract dates/names/entities/action items, outline, study notes, flashcards, quiz, version compare (paired with existing `compare`). | Image-only pages yield empty text until routed through `PC-020` OCR; tables/multi-column reading order may be imperfect. |
| **Scanned PDF & Images (`jpg`/`png`/`webp`)** | `PC-020` `OcrEngine` (reused — never duplicated) | `page`, `ocrConfidence`, line boxes | Summarize scan, extract totals/dates/fields, grounded Q&A, semantic search over recognized text. | Inherits OCR accuracy limits: `eng` basic built-in works on crisp printed Latin; **`hin`/`guj` require verified `.traineddata` packs + native Tesseract**. Surfaces warning when `avgConfidence < 75%`. |
| **DOCX** | Native DOCX codec (`src/docx/`) | `section` / `paragraphIndex` | Summarize, explain paragraph, content extraction, writing/grammar suggestions, rewriting, compare DOCX versions (user-confirmed diff only). | Never modifies `.docx` automatically; complex SmartArt/embedded OLE objects skipped with disclosure. |
| **XLSX** | Native XLSX codec (`src/xlsx/`) | `sheetName`, `cellRange` / `rowRange` | Explain spreadsheet contents, summarize tables, explain Excel formulas verbatim, answer questions about selected sheet, basic numeric trends computed deterministically in code (*LLM explains code-computed stats — never invents arithmetic!*). | Charts/pivot caches not deeply parsed; large sheets summarized via deterministic aggregates + sampled rows to respect context window. |
| **PPTX** | Native PPTX codec (`src/pptx/`) | `slideIndex`, `speakerNotes` | Summarize deck, explain individual slides, extract key points, draft speaker notes (user-confirmed insertion), generate presentation outline. | Visual diagrams/animations/SmartArt graphics are text-only where XML text exists. |
| **Extended Formats (`PC-018`)** (`rtf`, `odt`, `ods`, `odp`, `epub`, `txt`, `csv`, `tsv`, `markdown`, `html`, `xml`, `json`) | `extendedAdapter` / `textAdapter` | `unitIndex` (chapter/sheet/slide/line window) | Summarize, Q&A, extraction, outline, rewrite, translate (respecting per-format text extraction). | DRM-protected EPUBs and encrypted ODF/PDF files cannot be indexed or read until unlocked by the user. |

---

## 2. Deterministic Math & Comparison Guardrail

Small quantized SLMs (0.6B–4B) frequently miscalculate sums, averages, percentages, or exact string diffs. Therefore:

- **XLSX & CSV analytics:** Deterministic Kotlin/Rust code computes sums, counts, min/max, deltas, and trend slopes first; those exact verified numbers are passed to the LLM purely for natural-language explanation.
- **Document comparison:** Existing structural diff engine (`documentCompare.ts` / Rust `compare`) computes added/removed/modified passages first; the LLM only summarizes those verified diff hunks.
- **Edit suggestions:** Writing, grammar, rewrite, and speaker-note drafts always appear in a **preview-and-diff card** requiring an explicit **Apply** tap before calling any editor mutation.

---

## 3. General AI Document Tools (Model-Dependent)

| Tool | Input | Default Prompt Strategy | Minimum Tier |
| :--- | :--- | :--- | :--- |
| **Summarize** | Active doc / selected pages / selection | Map-reduce hierarchical summary for long docs exceeding context limit | Low-resource (`0.6B+`) |
| **Ask Document (RAG)** | Question + active (or selected) doc scope | Hybrid retrieval + strict `[S#]` grounding + abstention rule | Balanced (`1.7B+`) |
| **Explain Selection** | Highlighted passage + surrounding 1-paragraph window | Plain-language explanation; preserve quoted terms | Low-resource (`0.6B+`) |
| **Study Notes / Flashcards / Quiz** | Selected chapter/pages | Structured JSON/Markdown schema validated locally before rendering cards | Balanced (`1.7B+`) |
| **Entity / Action-Item Extraction** | Active doc or OCR text | Structured JSON (`dates`, `names`, `amounts`, `tasks`) with source `[S#]` anchor | Balanced (`1.7B+`) |
| **Writing / Grammar / Rewrite** | Selected text only | Side-by-side diff proposal; explicit **Apply** confirmation | Low-resource (`0.6B+`) |
| **Translation** | Selected text or excerpt | Honest language-capability tag; **verify target language quality before claiming support** | Balanced–Performance (`1.7B–4B`) |

---

## 4. OCR Integration Boundary (Reusing `PC-020`)

1. If a PDF page has `< 20` extractable text chars and contains raster images, `AIDocumentProcessor` prompts the user: *"Page N appears scanned — run Offline OCR (`PC-020`) to analyze it?"*
2. Never triggers OCR silently in the background without user opt-in (battery/RAM safety).
3. Stores OCR-derived chunks tagged `source = "ocr"`, `engineId`, and `avgOcrConfidence` so answers clearly distinguish embedded PDF text from recognized scan text.
