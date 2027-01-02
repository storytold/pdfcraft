/**
 * PC-018 Document Format Evaluation & Quality Gate Matrix.
 *
 * Documents every evaluated format (both integrated and deliberately deferred)
 * so UI surfaces, capability checks, and documentation stay aligned and honest.
 */

export type EvaluationGateStatus = 'integrated' | 'deferred';

export interface FormatEvaluationEntry {
  readonly id: string;
  readonly label: string;
  readonly extensions: readonly string[];
  readonly mimeTypes: readonly string[];
  readonly gateStatus: EvaluationGateStatus;
  readonly engineWeb: string;
  readonly engineAndroidRust: string;
  readonly license: string;
  readonly fdroidCompatible: boolean;
  readonly playStoreFeasible: boolean;
  readonly estimatedBinaryDelta: string;
  readonly previewCapability: 'full' | 'partial' | 'none';
  readonly editCapability: 'full' | 'partial' | 'limited' | 'none';
  readonly exportCapability: readonly string[];
  readonly securityNotes: readonly string[];
  readonly limitations: readonly string[];
  readonly rationale: string;
}

export const PC018_FORMAT_EVALUATIONS: readonly FormatEvaluationEntry[] = [
  {
    id: 'rtf',
    label: 'Rich Text Format (.rtf)',
    extensions: ['rtf'],
    mimeTypes: ['application/rtf', 'text/rtf'],
    gateStatus: 'integrated',
    engineWeb: 'Clean-room TS RTF 1.5–1.9 parser/writer (src/formats/rtfCodec.ts, 0 deps)',
    engineAndroidRust: 'Clean-room Rust/Kotlin state-machine parser (zero C/C++ blobs)',
    license: 'MIT OR Apache-2.0 (contributor-original)',
    fdroidCompatible: true,
    playStoreFeasible: true,
    estimatedBinaryDelta: '< 120 KB',
    previewCapability: 'full',
    editCapability: 'partial',
    exportCapability: ['rtf', 'txt', 'pdf'],
    securityNotes: [
      'Ignores embedded OLE objects (\\object, \\objdata, \\link) and field execution.',
      'Caps group nesting depth at 64 and decoded output at 25 MiB.',
    ],
    limitations: [
      'Preserves paragraphs, bold/italic/underline runs, tabs, Windows-1252 and \\uN Unicode escapes.',
      'Complex RTF tables, embedded \\pict images, stylesheets, headers/footers, and custom fonts emit warnings and are simplified.',
    ],
    rationale: 'Passed all gates: zero new dependencies, public spec, safe parser, deterministic round-trip.',
  },
  {
    id: 'odt',
    label: 'OpenDocument Text (.odt)',
    extensions: ['odt'],
    mimeTypes: ['application/vnd.oasis.opendocument.text'],
    gateStatus: 'integrated',
    engineWeb: 'Clean-room TS ODF 1.2/1.3 codec on hardened opcZip.ts (0 deps)',
    engineAndroidRust: 'Rust zip + quick-xml (MIT/Apache-2.0)',
    license: 'MIT OR Apache-2.0 (ISO/IEC 26300 open spec)',
    fdroidCompatible: true,
    playStoreFeasible: true,
    estimatedBinaryDelta: '< 200 KB',
    previewCapability: 'full',
    editCapability: 'none',
    exportCapability: ['odt', 'txt', 'pdf'],
    securityNotes: [
      'Hardened ZIP limits (entry count, ratio, streaming inflate cap, CRC-32, path traversal check).',
      'Blocks DTD/ENTITY XXE payloads, rejects encrypted manifest:encryption-data, flags/strips Basic/Dialogs/Scripts macros.',
    ],
    limitations: [
      'Preview & PDF export cover headings, paragraphs, lists, basic tables, and metadata.',
      'Draw frames, charts, formulas, comments, tracked changes, and embedded vector styles emit compatibility warnings; interactive layout editing is deferred.',
    ],
    rationale: 'Passed all gates: open ISO standard, reuses hardened ZIP core, honest preview/export scope without LibreOffice LGPL bloat.',
  },
  {
    id: 'ods',
    label: 'OpenDocument Spreadsheet (.ods)',
    extensions: ['ods'],
    mimeTypes: ['application/vnd.oasis.opendocument.spreadsheet'],
    gateStatus: 'integrated',
    engineWeb: 'Clean-room TS ODF spreadsheet codec on hardened opcZip.ts (0 deps)',
    engineAndroidRust: 'Rust calamine (MIT) + zip/quick-xml (MIT/Apache-2.0)',
    license: 'MIT OR Apache-2.0 (ISO/IEC 26300 open spec)',
    fdroidCompatible: true,
    playStoreFeasible: true,
    estimatedBinaryDelta: '< 250 KB',
    previewCapability: 'full',
    editCapability: 'none',
    exportCapability: ['ods', 'csv', 'txt', 'pdf'],
    securityNotes: [
      'Caps table:number-columns-repeated (256) and table:number-rows-repeated (5,000) expansion to prevent memory bombs.',
      'Rejects encrypted ODF containers, blocks XXE, and flags/strips embedded macro directories.',
    ],
    limitations: [
      'Preserves OpenFormula strings verbatim (table:formula) without silently replacing formulas with cached values.',
      'No live OpenFormula recalculation, pivot tables, charts, or cell-grid editing yet; PDF shows landscape tables (first 12 columns).',
    ],
    rationale: 'Passed all gates: deterministic multi-sheet import, CSV/PDF/TXT export, and safe repeat-count bounds.',
  },
  {
    id: 'odp',
    label: 'OpenDocument Presentation (.odp)',
    extensions: ['odp'],
    mimeTypes: ['application/vnd.oasis.opendocument.presentation'],
    gateStatus: 'integrated',
    engineWeb: 'Clean-room TS ODF presentation codec on hardened opcZip.ts (0 deps)',
    engineAndroidRust: 'Rust zip + quick-xml (MIT/Apache-2.0)',
    license: 'MIT OR Apache-2.0 (ISO/IEC 26300 open spec)',
    fdroidCompatible: true,
    playStoreFeasible: true,
    estimatedBinaryDelta: '< 180 KB',
    previewCapability: 'full',
    editCapability: 'none',
    exportCapability: ['odp', 'txt', 'pdf'],
    securityNotes: [
      'Hardened ZIP limits, XXE rejection, encryption detection, and macro stripping.',
      'External media links are never fetched offline.',
    ],
    limitations: [
      'Extracts slides, text frames, titles, and speaker notes for preview, search, and PDF slide-card export.',
      'Slide master styling, shapes, animations, transitions, embedded media, and interactive slide editing are not implemented.',
    ],
    rationale: 'Passed all gates: clean read/search/export fidelity with honest non-editing capability declaration.',
  },
  {
    id: 'epub',
    label: 'EPUB E-Book (.epub)',
    extensions: ['epub'],
    mimeTypes: ['application/epub+zip'],
    gateStatus: 'integrated',
    engineWeb: 'Clean-room TS EPUB 2/3 OPF+XHTML reader/writer on opcZip.ts (0 deps)',
    engineAndroidRust: 'Rust zip + quick-xml (MIT/Apache-2.0)',
    license: 'MIT OR Apache-2.0 (W3C EPUB open spec)',
    fdroidCompatible: true,
    playStoreFeasible: true,
    estimatedBinaryDelta: '< 200 KB',
    previewCapability: 'full',
    editCapability: 'none',
    exportCapability: ['epub', 'txt', 'pdf'],
    securityNotes: [
      'Allows only bare <!DOCTYPE html> in XHTML content; still blocks <!ENTITY, internal DTD subsets, and SYSTEM/PUBLIC references.',
      'Rejects DRM-encrypted chapter payloads via META-INF/encryption.xml while distinguishing benign font obfuscation.',
      'Strips <script>, <style>, <iframe>, and active embeds; never fetches remote resources.',
    ],
    limitations: [
      'Follows OPF spine reading order and preserves Dublin Core metadata (title, author, language, identifier).',
      'Complex CSS pagination, SVG/Canvas overlays, MathML, audio/video overlays, and DRM-protected e-books are unsupported.',
    ],
    rationale: 'Passed all gates: strict XXE + DRM safety, chapter ordering, clean text & PDF conversion.',
  },
  {
    id: 'xml',
    label: 'XML Document (.xml)',
    extensions: ['xml'],
    mimeTypes: ['application/xml', 'text/xml'],
    gateStatus: 'integrated',
    engineWeb: 'Clean-room TS non-validating XML well-formedness parser (0 deps)',
    engineAndroidRust: 'Rust quick-xml (MIT)',
    license: 'MIT OR Apache-2.0',
    fdroidCompatible: true,
    playStoreFeasible: true,
    estimatedBinaryDelta: '< 80 KB',
    previewCapability: 'full',
    editCapability: 'full',
    exportCapability: ['xml', 'txt', 'pdf'],
    securityNotes: [
      'Strictly blocks <!ENTITY, <!DOCTYPE ... [, SYSTEM/PUBLIC external DTD declarations, and XInclude execution.',
      'Caps nesting depth (64), attributes per element (256), total elements (50,000), and file size (25 MiB).',
    ],
    limitations: [
      'Non-validating well-formedness check only; XSD schema validation and XSLT transforms are not executed.',
    ],
    rationale: 'Passed all gates: safe structured text editing, validation, search, and clean PDF/TXT export.',
  },
  {
    id: 'json',
    label: 'JSON Structured Data (.json)',
    extensions: ['json'],
    mimeTypes: ['application/json', 'text/json'],
    gateStatus: 'integrated',
    engineWeb: 'Stdlib JSON.parse/stringify with depth & size guard (0 deps)',
    engineAndroidRust: 'Rust serde_json (MIT/Apache-2.0)',
    license: 'MIT OR Apache-2.0',
    fdroidCompatible: true,
    playStoreFeasible: true,
    estimatedBinaryDelta: '< 50 KB',
    previewCapability: 'full',
    editCapability: 'full',
    exportCapability: ['json', 'txt', 'csv', 'pdf'],
    securityNotes: [
      'Caps nesting depth at 64 and file size at 25 MiB; ignores __proto__ keys when flattening to CSV.',
    ],
    limitations: [
      'JSON → CSV export supports top-level arrays of objects only; nested values serialize as compact JSON strings.',
    ],
    rationale: 'Passed all gates: ubiquitous structured data format with zero extra deps and full validation.',
  },
  {
    id: 'tsv',
    label: 'Tab-Separated Values (.tsv)',
    extensions: ['tsv', 'tab'],
    mimeTypes: ['text/tab-separated-values'],
    gateStatus: 'integrated',
    engineWeb: 'Clean-room TS RFC 4180-style TSV parser/serializer (0 deps)',
    engineAndroidRust: 'Rust csv crate (MIT/Unlicense)',
    license: 'MIT OR Apache-2.0',
    fdroidCompatible: true,
    playStoreFeasible: true,
    estimatedBinaryDelta: '< 30 KB',
    previewCapability: 'full',
    editCapability: 'full',
    exportCapability: ['tsv', 'csv', 'txt', 'pdf'],
    securityNotes: [
      'Treats all cells as inert plain data (no formula evaluation or macro execution).',
    ],
    limitations: [
      'PDF export caps visual table output at 12 columns and 2,000 rows for legibility.',
    ],
    rationale: 'Passed all gates: clean bidirectional CSV ↔ TSV conversion and table PDF rendering.',
  },
  {
    id: 'yaml',
    label: 'YAML (.yaml / .yml)',
    extensions: ['yaml', 'yml'],
    mimeTypes: ['application/yaml', 'text/yaml'],
    gateStatus: 'deferred',
    engineWeb: 'Would require audited YAML 1.2 parser library (none currently bundled)',
    engineAndroidRust: 'serde_yaml_ng / yaml-rust2 (MIT/Apache-2.0)',
    license: 'MIT / Apache-2.0 (if library added)',
    fdroidCompatible: true,
    playStoreFeasible: true,
    estimatedBinaryDelta: '+120–300 KB',
    previewCapability: 'none',
    editCapability: 'none',
    exportCapability: [],
    securityNotes: [
      'YAML aliases/anchors enable billion-laughs expansion DoS if not strictly bounded.',
    ],
    limitations: [
      'Full YAML 1.2 spec cannot be implemented reliably via ad-hoc regex without breaking quoted scalars, multiline blocks, and merge keys.',
    ],
    rationale: 'Deferred by quality gate: avoid introducing an untested hand-rolled YAML parser or unapproved npm dependency.',
  },
  {
    id: 'rst',
    label: 'reStructuredText (.rst)',
    extensions: ['rst'],
    mimeTypes: ['text/x-rst'],
    gateStatus: 'deferred',
    engineWeb: 'No small zero-dep compliant RST engine bundled',
    engineAndroidRust: 'Limited Rust crate maturity',
    license: 'Varies (docutils Python BSD / Pandoc GPL-2.0)',
    fdroidCompatible: false,
    playStoreFeasible: false,
    estimatedBinaryDelta: 'N/A (Pandoc > 40 MB, GPL)',
    previewCapability: 'none',
    editCapability: 'none',
    exportCapability: [],
    securityNotes: ['Directives such as .. include:: and .. raw:: can trigger path traversal or HTML injection if enabled.'],
    limitations: ['Complex directives, Sphinx roles, and cross-references cannot be rendered reliably without docutils/Sphinx.'],
    rationale: 'Deferred by quality gate: low reliability without heavy Python/GPL toolchains.',
  },
  {
    id: 'latex',
    label: 'LaTeX (.tex)',
    extensions: ['tex', 'latex'],
    mimeTypes: ['application/x-tex'],
    gateStatus: 'deferred',
    engineWeb: 'Requires TeXLive/Tectonic WASM (multi-tens to hundreds of MB)',
    engineAndroidRust: 'Tectonic (MIT, requires external TeX bundles)',
    license: 'LPPL / GPL components in TeXLive distributions',
    fdroidCompatible: false,
    playStoreFeasible: false,
    estimatedBinaryDelta: '+50–300 MB offline font/macro bundles',
    previewCapability: 'none',
    editCapability: 'none',
    exportCapability: [],
    securityNotes: ['TeX \\write18 shell-escape and \\input path traversal require full sandboxed engines.'],
    limitations: ['Macro expansion and math typesetting cannot be faithfully approximated with text stripping.'],
    rationale: 'Deferred by quality gate: excessive offline bundle size and poor fidelity without a real TeX engine.',
  },
  {
    id: 'asciidoc',
    label: 'AsciiDoc (.adoc)',
    extensions: ['adoc', 'asciidoc'],
    mimeTypes: ['text/asciidoc'],
    gateStatus: 'deferred',
    engineWeb: 'No zero-dep compliant parser bundled',
    engineAndroidRust: 'Emerging crate ecosystem (not production-verified)',
    license: 'MIT (Asciidoctor ecosystem)',
    fdroidCompatible: true,
    playStoreFeasible: true,
    estimatedBinaryDelta: '+400 KB–2 MB',
    previewCapability: 'none',
    editCapability: 'none',
    exportCapability: [],
    securityNotes: ['include:: macros must remain disabled offline.'],
    limitations: ['Tables, admonitions, attributes, and nested blocks require a full spec parser.'],
    rationale: 'Deferred by quality gate: wait until a small audited offline library is approved.',
  },
];

export const INTEGRATED_PC018_FORMAT_IDS: readonly string[] = PC018_FORMAT_EVALUATIONS
  .filter((e) => e.gateStatus === 'integrated')
  .map((e) => e.id);

export const DEFERRED_PC018_FORMAT_IDS: readonly string[] = PC018_FORMAT_EVALUATIONS
  .filter((e) => e.gateStatus === 'deferred')
  .map((e) => e.id);
