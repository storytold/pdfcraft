# PC-018: Expand PdfCraft Document Format Support

## Summary
Evaluated 12 candidate document formats beyond the initial 11 supported formats (`PDF`, `DOCX`, `XLSX`, `PPTX`, `TXT`, `CSV`, `Markdown`, `HTML`, `JPG`, `PNG`, `WebP`) against offline engine availability, licensing, F-Droid / Play Store compatibility, binary size, Android integration, security posture, and testability.

- **Passed Quality Gates & Integrated (8 new formats → 19 total):** `RTF`, `ODT`, `ODS`, `ODP`, `EPUB`, `XML`, `JSON`, `TSV`.
- **Deferred by Quality Gate (4 formats, NOT integrated):** `YAML`, `reStructuredText (.rst)`, `LaTeX (.tex)`, `AsciiDoc (.adoc)`.

Zero new npm dependencies were introduced. Zero cloud services or network calls are required.

## Format Evaluation Matrix

| Format | Gate | Offline Web Engine | Android / Rust Engine | License | Binary Delta | Preview | Edit | Exports |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **RTF (`.rtf`)** | **Integrated** | `src/formats/rtfCodec.ts` | Clean-room Rust/Kotlin parser | MIT OR Apache-2.0 | `< 120 KB` | Full | Partial | `rtf`, `txt`, `pdf` |
| **ODT (`.odt`)** | **Integrated** | `src/formats/odfCodec.ts` on `opcZip.ts` | `zip` + `quick-xml` | MIT OR Apache-2.0 | `< 200 KB` | Full | None (read-only) | `odt`, `txt`, `pdf` |
| **ODS (`.ods`)** | **Integrated** | `src/formats/odfCodec.ts` on `opcZip.ts` | `calamine` + `zip`/`quick-xml` | MIT OR Apache-2.0 | `< 250 KB` | Full | None (read-only) | `ods`, `csv`, `txt`, `pdf` |
| **ODP (`.odp`)** | **Integrated** | `src/formats/odfCodec.ts` on `opcZip.ts` | `zip` + `quick-xml` | MIT OR Apache-2.0 | `< 180 KB` | Full | None (read-only) | `odp`, `txt`, `pdf` |
| **EPUB (`.epub`)** | **Integrated** | `src/formats/epubCodec.ts` on `opcZip.ts` | `zip` + `quick-xml` | MIT OR Apache-2.0 | `< 200 KB` | Full | None (read-only) | `epub`, `txt`, `pdf` |
| **XML (`.xml`)** | **Integrated** | `src/formats/structuredTextCodec.ts` | `quick-xml` | MIT OR Apache-2.0 | `< 80 KB` | Full | Full | `xml`, `txt`, `pdf` |
| **JSON (`.json`)** | **Integrated** | `src/formats/structuredTextCodec.ts` | `serde_json` | MIT OR Apache-2.0 | `< 50 KB` | Full | Full | `json`, `txt`, `csv`, `pdf` |
| **TSV (`.tsv`)** | **Integrated** | `src/formats/structuredTextCodec.ts` | `csv` crate | MIT OR Apache-2.0 | `< 30 KB` | Full | Full | `tsv`, `csv`, `txt`, `pdf` |
| YAML (`.yaml`/`.yml`) | **Deferred** | Would require audited YAML 1.2 lib | `serde_yaml_ng` / `yaml-rust2` | MIT/Apache-2.0 | `+120–300 KB` | None | None | — |
| RST (`.rst`) | **Deferred** | No small compliant engine | Limited Rust maturity | BSD / GPL (Pandoc) | `> 40 MB` (Pandoc) | None | None | — |
| LaTeX (`.tex`) | **Deferred** | Requires TeXLive/Tectonic WASM | Tectonic + external bundles | LPPL / GPL mix | `+50–300 MB` | None | None | — |
| AsciiDoc (`.adoc`) | **Deferred** | No zero-dep compliant engine | Emerging crates | MIT | `+400 KB–2 MB` | None | None | — |

## Security Boundaries
- **ZIP/ODF/EPUB:** Reuses `src/docx/opcZip.ts` (entry-count limit, per-entry and total size caps, compression ratio limit, streaming inflate budget, CRC-32 validation, path traversal rejection).
- **XXE / DTD:** Blocks `<!ENTITY>`, internal DTD subsets (`[`), and external `SYSTEM`/`PUBLIC` DTDs across XML, ODT, ODS, ODP, and EPUB. Bare `<!DOCTYPE html>` without internal subset is allowed strictly inside EPUB XHTML chapters so valid EPUB 3 books open safely.
- **Encryption & DRM:** Rejects ODF `manifest:encryption-data` packages and DRM-encrypted EPUB content chapters (`META-INF/encryption.xml`), while allowing benign font obfuscation (`idpf.org/2008/embedding` / `adobe-font`) with a warning.
- **Macros & Active Content:** Flags and strips ODF `Basic/`, `Dialogs/`, `Scripts/` directories on safe re-save. Ignores RTF `\object`/`\objdata` OLE payloads. Strips `<script>`, `<style>`, `<iframe>`, and active embeds in EPUB XHTML.
- **Resource & Expansion Limits:** Caps RTF group nesting (`64`) and decoded size (`25 MiB`), ODS `number-columns-repeated` (`256`) and `number-rows-repeated` (`5,000`), XML nesting (`64`), attributes (`256`), and elements (`50,000`), and JSON nesting (`64`).
- **Prototype Safety:** `jsonArrayToCsv()` filters `__proto__`, `constructor`, and `prototype` keys.

## Known Limitations
- **ODT / ODS / ODP:** No LibreOffice-grade layout parity; interactive editing, live OpenFormula recalculation, charts, pivot tables, animations, and slide masters are not supported.
- **RTF:** Complex tables, `\pict` images, headers/footers, and field execution are simplified or omitted with warnings.
- **EPUB:** DRM books are rejected; complex CSS pagination, MathML, SVG overlays, and embedded audio/video are flattened or omitted.
- **External Interoperability:** Android Kotlin/Gradle compilation, Rust crate integration, and interoperability testing with LibreOffice, Microsoft Word/Excel/PowerPoint, Calibre, and Adobe Digital Editions could **not** be executed in this container (`rustc`, `cargo`, `java`, `gradle`, and `adb` are absent).

## Key Files
- `src/formats/formatEvaluation.ts`
- `src/formats/rtfCodec.ts`
- `src/formats/odfCodec.ts`
- `src/formats/epubCodec.ts`
- `src/formats/structuredTextCodec.ts`
- `src/document/adapters/extendedAdapter.ts`
- `src/components/ExtendedDocumentWorkspace.tsx`
- `tests/extendedFormats.test.ts`
