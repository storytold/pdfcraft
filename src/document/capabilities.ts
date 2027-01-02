import type {
  CancellationToken,
  DocumentCapabilities,
  DocumentFormat,
} from './types.ts';

/**
 * Single source of truth for per-format capabilities (PC-003).
 *
 * Critically, this matrix reflects ACTUAL engine capabilities rather than
 * pretending every format supports editing, search, annotation, or conversion.
 * Office formats (DOCX/XLSX/PPTX) are explicitly honest Tier-0 until
 * `crates/office` ships on native targets.
 */
const CAPABILITIES_MAP: Record<DocumentFormat, DocumentCapabilities> = {
  pdf: {
    format: 'pdf',
    mimeType: 'application/pdf',
    formatIdentification: true,
    preview: 'full',
    nativeEditing: 'partial',
    pdfConversion: 'none',
    originalFormatExport: 'full',
    search: 'full',
    annotations: 'full',
    encryption: 'partial',
    supportedExportFormats: ['pdf'],
    maxRecommendedBytes: 250 * 1024 * 1024,
    limitations: [
      'Uses Rust MobileSession on Android and pdfjs-dist/pdf-lib bridge on web.',
      'Password-protected PDFs require decryption credentials before preview or save.',
      'Reflow editing of arbitrary font streams is partial; page ops and annotations are supported.',
    ],
  },
  docx: {
    format: 'docx',
    mimeType: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
    formatIdentification: true,
    preview: 'full',
    nativeEditing: 'partial',
    pdfConversion: 'partial',
    originalFormatExport: 'full',
    search: 'full',
    annotations: 'none',
    encryption: 'limited',
    supportedExportFormats: ['docx', 'pdf'],
    maxRecommendedBytes: 100 * 1024 * 1024,
    limitations: [
      'Native offline editing for paragraphs, styles, fonts, alignment, lists, tables, images, headers/footers, margins, page breaks, and find/replace (PC-013).',
      'Track Changes, SmartArt, charts, OMML math, floating text boxes, and comments XML trigger compatibility warnings; auxiliary parts are preserved untouched on save.',
      'OLE-encrypted Word files are detected and flagged; VBA macros are never executed and are stripped on safe re-save.',
    ],
  },
  xlsx: {
    format: 'xlsx',
    mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
    formatIdentification: true,
    preview: 'full',
    nativeEditing: 'partial',
    pdfConversion: 'partial',
    originalFormatExport: 'full',
    search: 'full',
    annotations: 'none',
    encryption: 'limited',
    supportedExportFormats: ['xlsx', 'pdf', 'csv'],
    maxRecommendedBytes: 100 * 1024 * 1024,
    limitations: [
      'Native offline XLSX editing with sparse virtualized grid, multi-sheet tabs, formulas (41 Excel functions), styling, merged cells, sorting, auto-filters, freeze panes, tables, SVG charts, CSV import/export, and PDF export (PC-014).',
      'Unsupported formula functions (e.g. XLOOKUP, FILTER, LAMBDA) remain verbatim in XML and report #UNSUPPORTED! without silently replacing formulas with cached values.',
      'PivotTables, slicers, sparklines, conditional formatting, data validation, comments, and array formulas trigger compatibility warnings; untouched auxiliary parts are preserved byte-for-byte on save.',
      'OLE-encrypted Excel files are detected and flagged; VBA macros are never executed and are stripped on safe re-save.',
    ],
  },
  pptx: {
    format: 'pptx',
    mimeType: 'application/vnd.openxmlformats-officedocument.presentationml.presentation',
    formatIdentification: true,
    preview: 'full',
    nativeEditing: 'partial',
    pdfConversion: 'partial',
    originalFormatExport: 'full',
    search: 'full',
    annotations: 'none',
    encryption: 'limited',
    supportedExportFormats: ['pptx', 'pdf'],
    maxRecommendedBytes: 150 * 1024 * 1024,
    limitations: [
      'Native offline PPTX editing for slides, layouts, dimensions, text formatting, preset shapes, images, tables, backgrounds, layer order, speaker notes, transitions, and PDF export (PC-015).',
      'Slide masters, layouts, relationships, theme XML, and raw animation XML (<p:timing>) are preserved on round-trip; animations are not executed inside the editor.',
      'SmartArt, embedded charts, OLE objects, audio/video, comments, custom geometry, and gradient fills emit compatibility warnings and are preserved or simplified in preview.',
      'OLE-encrypted PowerPoint files are detected and flagged; VBA macros are never executed and are stripped on safe re-save.',
    ],
  },
  txt: {
    format: 'txt',
    mimeType: 'text/plain',
    formatIdentification: true,
    preview: 'full',
    nativeEditing: 'full',
    pdfConversion: 'full',
    originalFormatExport: 'full',
    search: 'full',
    annotations: 'none',
    encryption: 'none',
    supportedExportFormats: ['txt', 'pdf'],
    maxRecommendedBytes: 25 * 1024 * 1024,
    limitations: [
      'Plain UTF-8 text; no embedded annotations or encryption.',
    ],
  },
  csv: {
    format: 'csv',
    mimeType: 'text/csv',
    formatIdentification: true,
    preview: 'full',
    nativeEditing: 'full',
    pdfConversion: 'partial',
    originalFormatExport: 'full',
    search: 'full',
    annotations: 'none',
    encryption: 'none',
    supportedExportFormats: ['csv', 'txt', 'pdf'],
    maxRecommendedBytes: 25 * 1024 * 1024,
    limitations: [
      'Text-level editing and PDF export render tabular rows without spreadsheet formula evaluation.',
    ],
  },
  markdown: {
    format: 'markdown',
    mimeType: 'text/markdown',
    formatIdentification: true,
    preview: 'full',
    nativeEditing: 'full',
    pdfConversion: 'partial',
    originalFormatExport: 'full',
    search: 'full',
    annotations: 'none',
    encryption: 'none',
    supportedExportFormats: ['markdown', 'txt', 'html', 'pdf'],
    maxRecommendedBytes: 25 * 1024 * 1024,
    limitations: [
      'PDF export renders text content; complex diagrams/math extensions are flattened.',
    ],
  },
  html: {
    format: 'html',
    mimeType: 'text/html',
    formatIdentification: true,
    preview: 'partial',
    nativeEditing: 'full',
    pdfConversion: 'partial',
    originalFormatExport: 'full',
    search: 'full',
    annotations: 'none',
    encryption: 'none',
    supportedExportFormats: ['html', 'txt', 'pdf'],
    maxRecommendedBytes: 25 * 1024 * 1024,
    limitations: [
      'Scripts are never executed during preview, search, or conversion.',
      'External CSS/images are not fetched (strict offline boundary).',
    ],
  },
  jpg: {
    format: 'jpg',
    mimeType: 'image/jpeg',
    formatIdentification: true,
    preview: 'full',
    nativeEditing: 'none',
    pdfConversion: 'full',
    originalFormatExport: 'full',
    search: 'none',
    annotations: 'none',
    encryption: 'none',
    supportedExportFormats: ['jpg', 'pdf'],
    maxRecommendedBytes: 60 * 1024 * 1024,
    limitations: [
      'Image dimensions are validated statically; text search requires converting to PDF and running OCR.',
      'Raster editing is not included in the document adapter.',
    ],
  },
  png: {
    format: 'png',
    mimeType: 'image/png',
    formatIdentification: true,
    preview: 'full',
    nativeEditing: 'none',
    pdfConversion: 'full',
    originalFormatExport: 'full',
    search: 'none',
    annotations: 'none',
    encryption: 'none',
    supportedExportFormats: ['png', 'pdf'],
    maxRecommendedBytes: 60 * 1024 * 1024,
    limitations: [
      'Image dimensions are validated statically; text search requires converting to PDF and running OCR.',
      'Raster editing is not included in the document adapter.',
    ],
  },
  webp: {
    format: 'webp',
    mimeType: 'image/webp',
    formatIdentification: true,
    preview: 'full',
    nativeEditing: 'none',
    pdfConversion: 'partial',
    originalFormatExport: 'full',
    search: 'none',
    annotations: 'none',
    encryption: 'none',
    supportedExportFormats: ['webp', 'pdf'],
    maxRecommendedBytes: 60 * 1024 * 1024,
    limitations: [
      'Image dimensions are validated statically; text search requires converting to PDF and running OCR.',
      'WebP-to-PDF conversion requires raster decoding support from the host runtime (unsupported by raw pdf-lib embedding on web).',
    ],
  },
};

export function getCapabilitiesForFormat(format: DocumentFormat): DocumentCapabilities {
  return CAPABILITIES_MAP[format];
}

export function getAllFormatCapabilities(): readonly DocumentCapabilities[] {
  return Object.values(CAPABILITIES_MAP);
}

/**
 * Helper to derive a safe cancellation-aware no-op token.
 */
export function noopCancellationToken(): CancellationToken {
  return {
    isCancelled: false,
    onCancel: () => () => {},
    throwIfCancelled: () => {},
  };
}
