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
    preview: 'limited',
    nativeEditing: 'none',
    pdfConversion: 'none',
    originalFormatExport: 'full',
    search: 'none',
    annotations: 'none',
    encryption: 'limited',
    supportedExportFormats: ['docx'],
    maxRecommendedBytes: 100 * 1024 * 1024,
    limitations: [
      'Container inspection and original-format export only in baseline.',
      'Native DOCX editing and DOCX->PDF conversion await crates/office (PC-014).',
      'OLE-encrypted Word files are detected and flagged; unlocking is not yet supported.',
    ],
  },
  xlsx: {
    format: 'xlsx',
    mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
    formatIdentification: true,
    preview: 'limited',
    nativeEditing: 'none',
    pdfConversion: 'none',
    originalFormatExport: 'full',
    search: 'none',
    annotations: 'none',
    encryption: 'limited',
    supportedExportFormats: ['xlsx'],
    maxRecommendedBytes: 100 * 1024 * 1024,
    limitations: [
      'Container inspection and original-format export only in baseline.',
      'Native XLSX grid editing, formula evaluation, and XLSX->PDF conversion await crates/office.',
      'Macros (VBA) are never executed.',
    ],
  },
  pptx: {
    format: 'pptx',
    mimeType: 'application/vnd.openxmlformats-officedocument.presentationml.presentation',
    formatIdentification: true,
    preview: 'limited',
    nativeEditing: 'none',
    pdfConversion: 'none',
    originalFormatExport: 'full',
    search: 'none',
    annotations: 'none',
    encryption: 'limited',
    supportedExportFormats: ['pptx'],
    maxRecommendedBytes: 150 * 1024 * 1024,
    limitations: [
      'Container inspection and original-format export only in baseline.',
      'Native PPTX slide editing and PPTX->PDF conversion await crates/office.',
      'Animations and macros are not executed.',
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
