/**
 * PC-026: Professional PdfCraft Tools — Shared Types & Constants.
 *
 * Covers Merge, Split, Compress, Batch Rename, Batch Convert, PDF↔Images,
 * Watermarks, Page Numbering, Metadata Cleanup, Password Protection,
 * Honest PDF/A Compliance, Document Comparison, Accessibility Audit,
 * Verified Irreversible Redaction, and Local Backup & Restore.
 */

export type ProToolId =
  | 'merge'
  | 'split'
  | 'compress'
  | 'batch-rename'
  | 'batch-convert'
  | 'pdf-to-images'
  | 'images-to-pdf'
  | 'watermark'
  | 'page-numbers'
  | 'metadata-clean'
  | 'protect'
  | 'pdfa'
  | 'compare'
  | 'accessibility'
  | 'redact'
  | 'backup';

export type ProToolGroup = 'Organize' | 'Optimize' | 'Security' | 'Review';

export interface ProToolDescriptor {
  id: ProToolId;
  label: string;
  shortLabel: string;
  group: ProToolGroup;
  description: string;
  destructive?: boolean;
  handsOffToModal?: boolean;
}

export const PRO_TOOLS_CATALOG: readonly ProToolDescriptor[] = [
  { id: 'merge', label: 'Merge PDFs', shortLabel: 'Merge', group: 'Organize', description: 'Combine multiple files into one ordered PDF.', handsOffToModal: true },
  { id: 'split', label: 'Split PDF', shortLabel: 'Split', group: 'Organize', description: 'Split by page ranges into separate validated PDFs.' },
  { id: 'batch-rename', label: 'Batch rename', shortLabel: 'Rename', group: 'Organize', description: 'Preview safe bulk renames with collision checks & undo.' },
  { id: 'watermark', label: 'Watermarks', shortLabel: 'Watermark', group: 'Organize', description: 'Stamp diagonal or centered text watermarks offline.' },
  { id: 'page-numbers', label: 'Page numbering', shortLabel: 'Numbers', group: 'Organize', description: 'Add configurable page numbers with skip-first option.' },

  { id: 'compress', label: 'Compress PDF', shortLabel: 'Compress', group: 'Optimize', description: 'Reduce file size locally without cloud uploads.', handsOffToModal: true },
  { id: 'batch-convert', label: 'Batch convert', shortLabel: 'Convert', group: 'Optimize', description: 'Convert documents across 19 local formats.', handsOffToModal: true },
  { id: 'pdf-to-images', label: 'PDF to images', shortLabel: 'PDF → Img', group: 'Optimize', description: 'Render selected pages to PNG or JPEG offline.' },
  { id: 'images-to-pdf', label: 'Images to PDF', shortLabel: 'Img → PDF', group: 'Optimize', description: 'Pack local PNG/JPEG/WebP images into one PDF.' },

  { id: 'metadata-clean', label: 'Metadata cleanup', shortLabel: 'Metadata', group: 'Security', description: 'Strip author, Info dict, XMP, and optional JS/embeds.', destructive: true },
  { id: 'protect', label: 'Password protection', shortLabel: 'Protect', group: 'Security', description: 'Encrypt PDFs with AES-256-GCM passphrase envelope.', destructive: false },
  { id: 'redact', label: 'Verified redaction', shortLabel: 'Redact', group: 'Security', description: 'Irreversibly scrub underlying content & verify removal.', destructive: true },
  { id: 'pdfa', label: 'PDF/A compliance', shortLabel: 'PDF/A', group: 'Security', description: 'Honest ISO 19005-2 check & best-effort preparation.' },

  { id: 'compare', label: 'Document comparison', shortLabel: 'Compare', group: 'Review', description: 'Diff PDF, Office & text documents side by side.', handsOffToModal: true },
  { id: 'accessibility', label: 'Accessibility check', shortLabel: 'A11y', group: 'Review', description: 'Inspect tags, language, title, alt text & OCR needs.' },
  { id: 'backup', label: 'Local backup & restore', shortLabel: 'Backup', group: 'Review', description: 'Encrypted .pcbak backups & selective restore.', handsOffToModal: true },
];

/* ─────────────────────────── Batch Rename ─────────────────────────── */

export type RenameCaseMode = 'keep' | 'lower' | 'upper' | 'title';

export interface BatchRenameOptions {
  pattern: string; // Supports {name}, {n}, {nn}, {nnn}, {date}
  prefix?: string;
  suffix?: string;
  findText?: string;
  replaceText?: string;
  startNumber?: number;
  caseMode?: RenameCaseMode;
  dateLabel?: string;
}

export interface BatchRenamePlanItem {
  docId: string;
  originalName: string;
  proposedName: string;
  extension: string;
  changed: boolean;
  collisionResolved: boolean;
  blockedReason?: string;
}

export interface BatchRenamePlan {
  items: BatchRenamePlanItem[];
  changedCount: number;
  blockedCount: number;
  collisionCount: number;
  undoMap: Array<{ docId: string; previousName: string; appliedName: string }>;
}

/* ─────────────────────────── Metadata Cleanup ─────────────────────────── */

export interface MetadataInspectionReport {
  title: string;
  author: string;
  subject: string;
  keywords: string;
  creator: string;
  producer: string;
  creationDate: string;
  modificationDate: string;
  hasXmpMetadata: boolean;
  xmpBytes: number;
  hasPieceInfo: boolean;
  hasJavaScript: boolean;
  hasOpenActionJs: boolean;
  hasEmbeddedFiles: boolean;
  embeddedFileCount: number;
  annotationCount: number;
  pageCount: number;
  encrypted: boolean;
}

export interface MetadataCleanupOptions {
  stripInfoDict: boolean;
  stripXmpMetadata: boolean;
  stripPieceInfo: boolean;
  stripJavaScript: boolean;
  stripEmbeddedFiles: boolean;
  stripAnnotations: boolean;
  confirmedDestructive: boolean;
}

export interface MetadataCleanupResult {
  bytes: Uint8Array;
  before: MetadataInspectionReport;
  after: MetadataInspectionReport;
  removedFields: string[];
  verifiedClean: boolean;
  sha256: string;
}

/* ─────────────────────────── PDF/A Compliance ─────────────────────────── */

export type PdfACheckStatus = 'pass' | 'warn' | 'fail';

export interface PdfACheckItem {
  id: string;
  label: string;
  requirement: string;
  status: PdfACheckStatus;
  detail: string;
}

export type PdfAOverallStatus = 'compliant-structure' | 'partial-unverified' | 'non-compliant';

export interface PdfAComplianceReport {
  standard: 'PDF/A-2b (ISO 19005-2)';
  overallStatus: PdfAOverallStatus;
  canClaimFullCertification: boolean;
  honestDisclosure: string;
  blockers: string[];
  warnings: string[];
  checks: PdfACheckItem[];
  fontCount: number;
  embeddedFontCount: number;
  pageCount: number;
}

export interface PdfAPrepareResult {
  bytes: Uint8Array;
  reportBefore: PdfAComplianceReport;
  reportAfter: PdfAComplianceReport;
  actionsTaken: string[];
  sha256: string;
}

/* ─────────────────────────── Accessibility Audit ─────────────────────────── */

export interface AccessibilityCheckItem {
  id: string;
  category: 'Structure' | 'Language' | 'Metadata' | 'Images' | 'Forms & Annotations' | 'Navigation';
  label: string;
  status: 'pass' | 'warn' | 'fail';
  detail: string;
  recommendation?: string;
  affectedPages?: number[];
}

export interface AccessibilityAuditReport {
  score: number; // 0..100
  grade: 'Good' | 'Fair' | 'Needs work';
  pageCount: number;
  isTagged: boolean;
  hasLang: boolean;
  hasTitle: boolean;
  scannedPages: number[];
  checks: AccessibilityCheckItem[];
  summary: string;
}

/* ─────────────────────────── Watermark & Page Numbers ─────────────────────────── */

export interface ProWatermarkOptions {
  text: string;
  fontSize: number;
  opacity: number;
  rotationDeg: number;
  color: string;
  skipFirstPage: boolean;
  pageRange?: string; // Optional 1-indexed range e.g. "1-3"
}

export type ProPageNumberPosition =
  | 'bottom-center'
  | 'bottom-right'
  | 'bottom-left'
  | 'top-center'
  | 'top-right'
  | 'top-left';

export interface ProPageNumberOptions {
  template: string; // e.g. "Page {page} of {total}" or "{page}"
  position: ProPageNumberPosition;
  fontSize: number;
  color: string;
  startNumber: number;
  marginPt: number;
  skipFirstPage: boolean;
}

/* ─────────────────────────── Verified Irreversible Redaction ─────────────────────────── */

export type RedactionMode = 'content-scrub' | 'rasterize-pages';

export interface RedactionBox {
  pageIndex: number; // 0-indexed
  xNorm: number; // 0..1 from left
  yNorm: number; // 0..1 from top
  wNorm: number; // 0..1
  hNorm: number; // 0..1
}

export interface RedactionOptions {
  mode: RedactionMode;
  terms: string[];
  patterns?: Array<'email' | 'ssn' | 'phone' | 'card'>;
  caseSensitive?: boolean;
  wholeWord?: boolean;
  scrubMetadata?: boolean;
  scrubAnnotations?: boolean;
  replacementToken?: string; // e.g. "[REDACTED]" or spaces
  pageIndices?: number[]; // For rasterize-pages mode (default: all pages)
  rasterizedPages?: Array<{ pageIndex: number; imageBytes: Uint8Array; format: 'png' | 'jpeg'; widthPt: number; heightPt: number }>;
  boxes?: RedactionBox[];
  confirmedIrreversible: boolean;
}

export interface RedactionVerificationReport {
  verifiedClean: boolean;
  mode: RedactionMode;
  remainingMatches: Array<{ location: string; term: string; count: number }>;
  removedStreamMatches: number;
  removedAnnotationMatches: number;
  removedMetadataMatches: number;
  rasterizedPageCount: number;
  warnings: string[];
}

export interface RedactionResult {
  bytes: Uint8Array;
  pageCount: number;
  verification: RedactionVerificationReport;
  sha256: string;
}

/* ─────────────────────────── Recovery Record ─────────────────────────── */

export interface ProOperationRecoveryRecord {
  id: string;
  tool: ProToolId;
  sourceDocId?: string;
  sourceDocName: string;
  sourceSha256: string;
  outputDocName: string;
  timestamp: number;
  mode: 'save-copy' | 'overwrite-confirmed';
  note: string;
}
