/**
 * Universal Offline Document Conversion Pipeline (PC-017).
 *
 * Pure TypeScript, zero DOM / Vite `?url` dependencies so golden-file tests
 * execute identically under Node/Bun and the browser workspace. Browser-only
 * canvas rendering/transcoding and pdf.js text extraction are injected via
 * `ConversionPipelineBridges`.
 */

import { PDFDocument, StandardFonts, rgb } from 'pdf-lib';
import { readImageDimensions } from '../document/adapters/imageAdapter.ts';
import { extractComparableText } from '../document/documentCompare.ts';
import {
  FORMAT_MIME_TYPES,
  isOleCompoundFile,
  replaceExtension,
  reportProgress,
} from '../document/runtime.ts';
import {
  DocumentError,
  type CancellationToken,
  type DocumentFormat,
  type ProgressCallback,
} from '../document/types.ts';
import { resolveWorkspaceRoute } from '../document/workspaceRouter.ts';
import { exportDocxToPdf, parseDocxBytes } from '../docx/docxCodec.ts';
import { extractDocxPlainText } from '../docx/docxModel.ts';
import { parsePptxBytes } from '../pptx/pptxCodec.ts';
import { extractPresentationPlainText } from '../pptx/pptxModel.ts';
import { exportPptxToPdf } from '../pptx/pptxPdfExport.ts';
import { parseXlsxBytes } from '../xlsx/xlsxCodec.ts';
import { exportSheetToCsv, extractWorkbookPlainText, parseCsvRows } from '../xlsx/xlsxModel.ts';
import { exportXlsxToPdf } from '../xlsx/xlsxPdfExport.ts';
import { exportEpubToPdf, extractEpubPlainText, parseEpubBytes } from '../formats/epubCodec.ts';
import {
  exportOdpToPdf,
  exportOdsSheetToCsv,
  exportOdsToPdf,
  exportOdtToPdf,
  extractOdpPlainText,
  extractOdsPlainText,
  extractOdtPlainText,
  parseOdpBytes,
  parseOdsBytes,
  parseOdtBytes,
} from '../formats/odfCodec.ts';
import { exportRtfToPdf, extractRtfPlainText, parseRtfBytes } from '../formats/rtfCodec.ts';
import {
  extractXmlPlainText,
  jsonArrayToCsv,
  parseTsvRows,
  renderMonospaceTextToPdf,
  tsvToCsv,
  validateJsonText,
  validateSafeXml,
} from '../formats/structuredTextCodec.ts';
import {
  COMPRESSION_PRESETS,
  buildFidelityReport,
  clampConversionOptions,
  getOutputTargetsForInput,
  getPageDimensionsPt,
  parseConversionPageRange,
  resolveOutputFormat,
  type ConversionArtifact,
  type ConversionOptions,
  type ConversionOutputTarget,
  type OutputValidationCheck,
  type OutputValidationResult,
  type UniversalConversionResult,
} from './conversionModel.ts';

export interface ConversionPipelineBridges {
  /** Browser-grade PDF text extractor (e.g. pdf.js). Optional fallback scans streams. */
  readonly pdfTextExtractor?: (bytes: Uint8Array) => Promise<string[]>;
  /** Renders selected 0-based PDF pages into raster images. */
  readonly pdfPageRenderer?: (params: {
    pdfBytes: Uint8Array;
    pageIndices: readonly number[];
    targetFormat: 'png' | 'jpg' | 'webp';
    quality: number;
    scale: number;
    cancellationToken?: CancellationToken;
    onProgress?: ProgressCallback;
  }) => Promise<Array<{ pageIndex: number; bytes: Uint8Array }>>;
  /** Transcodes JPG/PNG/WebP images locally (e.g. via HTML5 canvas). */
  readonly imageTranscoder?: (params: {
    bytes: Uint8Array;
    sourceFormat: 'jpg' | 'png' | 'webp';
    targetFormat: 'jpg' | 'png' | 'webp';
    quality: number;
    maxDimensionPx: number;
  }) => Promise<Uint8Array>;
}

export interface UniversalConversionInput {
  readonly fileName: string;
  readonly bytes: Uint8Array;
  readonly mimeTypeHint?: string;
  readonly target: ConversionOutputTarget;
  readonly options?: Partial<ConversionOptions>;
  readonly bridges?: ConversionPipelineBridges;
  readonly cancellationToken?: CancellationToken;
  readonly onProgress?: ProgressCallback;
}

const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8', { fatal: false });

function sanitizeWinAnsi(raw: string): string {
  // Replace non-WinAnsi characters safely so pdf-lib standard fonts never throw.
  return raw
    .replace(/\t/g, '  ')
    .replace(/\r/g, '')
    .replace(/[“”]/g, '"')
    .replace(/[‘’]/g, "'")
    .replace(/[–—]/g, '-')
    .replace(/…/g, '...')
    .replace(/•/g, '*')
    .replace(/[^\x20-\x7E\xA0-\xFF]/g, '?');
}

function wrapTextToWidth(
  text: string,
  maxWidth: number,
  fontSize: number,
  font: { widthOfTextAtSize: (t: string, s: number) => number }
): string[] {
  const safeMax = Math.max(40, maxWidth);
  const words = text.split(/\s+/).filter(Boolean);
  if (words.length === 0) return [''];
  const lines: string[] = [];
  let cur = '';
  for (const word of words) {
    const candidate = cur ? `${cur} ${word}` : word;
    if (font.widthOfTextAtSize(candidate, fontSize) <= safeMax) {
      cur = candidate;
    } else {
      if (cur) lines.push(cur);
      if (font.widthOfTextAtSize(word, fontSize) <= safeMax) {
        cur = word;
      } else {
        // Hard-break long unspaced tokens
        let chunk = '';
        for (const ch of word) {
          if (font.widthOfTextAtSize(chunk + ch, fontSize) > safeMax && chunk) {
            lines.push(chunk);
            chunk = ch;
          } else {
            chunk += ch;
          }
        }
        cur = chunk;
      }
    }
  }
  if (cur) lines.push(cur);
  return lines;
}

function decodeHtmlEntities(raw: string): string {
  return raw
    .replace(/&nbsp;/gi, ' ')
    .replace(/&amp;/gi, '&')
    .replace(/&lt;/gi, '<')
    .replace(/&gt;/gi, '>')
    .replace(/&quot;/gi, '"')
    .replace(/&#39;|&apos;/gi, "'")
    .replace(/&#(\d+);/g, (_, num: string) => {
      const code = Number.parseInt(num, 10);
      return Number.isFinite(code) && code > 0 && code < 0x10ffff ? String.fromCodePoint(code) : '';
    });
}

function sanitizeHtmlToBlocks(html: string): {
  blocks: Array<{ kind: 'heading' | 'text' | 'bullet'; text: string }>;
  strippedCount: number;
} {
  let strippedCount = 0;
  const countAndStrip = (src: string, re: RegExp): string =>
    src.replace(re, () => {
      strippedCount++;
      return '\n';
    });

  let clean = html;
  clean = countAndStrip(clean, /<script[\s\S]*?<\/script>/gi);
  clean = countAndStrip(clean, /<style[\s\S]*?<\/style>/gi);
  clean = countAndStrip(clean, /<(iframe|object|embed|svg|canvas)[\s\S]*?<\/\1>/gi);
  clean = clean.replace(/<(script|style|iframe|object|embed|link|meta)[^>]*\/?>/gi, () => {
    strippedCount++;
    return '\n';
  });
  // Insert line breaks for block tags
  clean = clean.replace(/<br\s*\/?>/gi, '\n');
  clean = clean.replace(/<\/(p|div|tr|h[1-6]|li|blockquote|pre|section|article|header|footer)>/gi, '\n');
  clean = clean.replace(/<li[^>]*>/gi, '\n• ');
  clean = clean.replace(/<(h[1-6])[^>]*>/gi, '\n__H__ ');
  clean = clean.replace(/<\/(td|th)>/gi, ' | ');
  clean = clean.replace(/<[^>]+>/g, '');

  const blocks: Array<{ kind: 'heading' | 'text' | 'bullet'; text: string }> = [];
  for (const rawLine of decodeHtmlEntities(clean).split('\n')) {
    const trimmed = rawLine.replace(/\s+/g, ' ').trim();
    if (!trimmed) continue;
    if (trimmed.startsWith('__H__ ')) {
      blocks.push({ kind: 'heading', text: trimmed.slice(6).trim() });
    } else if (trimmed.startsWith('• ')) {
      blocks.push({ kind: 'bullet', text: trimmed });
    } else {
      blocks.push({ kind: 'text', text: trimmed });
    }
  }
  return { blocks, strippedCount };
}

function extractHtmlTablesToCsv(html: string): { csv: string; tableCount: number } {
  const safe = html
    .replace(/<script[\s\S]*?<\/script>/gi, '')
    .replace(/<style[\s\S]*?<\/style>/gi, '');
  const tables = safe.match(/<table[\s\S]*?<\/table>/gi) ?? [];
  if (tables.length === 0) return { csv: '', tableCount: 0 };
  const rows: string[][] = [];
  const firstTable = tables[0]!;
  for (const tr of firstTable.matchAll(/<tr[^>]*>([\s\S]*?)<\/tr>/gi)) {
    const cells: string[] = [];
    for (const cell of tr[1]!.matchAll(/<(?:td|th)[^>]*>([\s\S]*?)<\/(?:td|th)>/gi)) {
      const txt = decodeHtmlEntities(cell[1]!.replace(/<[^>]+>/g, ' '))
        .replace(/\s+/g, ' ')
        .trim();
      cells.push(txt);
    }
    if (cells.length > 0) rows.push(cells);
  }
  const csv = rows
    .map((r) =>
      r
        .map((c) => (/[",\n\r]/.test(c) ? `"${c.replace(/"/g, '""')}"` : c))
        .join(',')
    )
    .join('\r\n');
  return { csv, tableCount: tables.length };
}

function parseMarkdownToBlocks(md: string): Array<{ kind: 'heading' | 'text' | 'bullet' | 'code'; text: string }> {
  const blocks: Array<{ kind: 'heading' | 'text' | 'bullet' | 'code'; text: string }> = [];
  let inCode = false;
  for (const raw of md.replace(/\r\n/g, '\n').split('\n')) {
    if (raw.trim().startsWith('```')) {
      inCode = !inCode;
      continue;
    }
    if (inCode) {
      blocks.push({ kind: 'code', text: raw });
      continue;
    }
    const trimmed = raw.trim();
    if (!trimmed) {
      blocks.push({ kind: 'text', text: '' });
      continue;
    }
    const headingMatch = trimmed.match(/^#{1,6}\s+(.*)$/);
    if (headingMatch) {
      blocks.push({ kind: 'heading', text: headingMatch[1]!.replace(/\*\*/g, '') });
      continue;
    }
    const bulletMatch = trimmed.match(/^[-*+]\s+(.*)$/);
    if (bulletMatch) {
      blocks.push({ kind: 'bullet', text: `• ${bulletMatch[1]!.replace(/\*\*/g, '')}` });
      continue;
    }
    const cleaned = trimmed
      .replace(/\*\*([^*]+)\*\*/g, '$1')
      .replace(/\*([^*]+)\*/g, '$1')
      .replace(/`([^`]+)`/g, '$1')
      .replace(/\[([^\]]+)\]\(([^)]+)\)/g, '$1 ($2)');
    blocks.push({ kind: 'text', text: cleaned });
  }
  return blocks;
}

async function renderStructuredBlocksToPdf(params: {
  sourceFormat: DocumentFormat;
  title: string;
  blocks: Array<{ kind: 'heading' | 'text' | 'bullet' | 'code'; text: string }>;
  options: ConversionOptions;
}): Promise<{ bytes: Uint8Array; pageCount: number }> {
  const { sourceFormat, title, blocks, options } = params;
  const preset = COMPRESSION_PRESETS.find((p) => p.id === options.compression) ?? COMPRESSION_PRESETS[1]!;
  const { width, height } = getPageDimensionsPt(sourceFormat, options);
  const margin = Math.min(options.marginsPt, Math.floor(Math.min(width, height) * 0.35));
  const contentW = Math.max(80, width - margin * 2);

  const doc = await PDFDocument.create();
  doc.setTitle(options.title || title);
  doc.setCreator('PdfCraft Offline Converter');

  const bodyFont = await doc.embedFont(StandardFonts.Helvetica);
  const boldFont = await doc.embedFont(StandardFonts.HelveticaBold);
  const monoFont = await doc.embedFont(StandardFonts.Courier);

  let page = doc.addPage([width, height]);
  let y = height - margin;

  const ensureSpace = (needed: number) => {
    if (y - needed < margin) {
      page = doc.addPage([width, height]);
      y = height - margin;
    }
  };

  for (const blk of blocks) {
    if (blk.text === '') {
      y -= 8;
      continue;
    }
    const font = blk.kind === 'heading' ? boldFont : blk.kind === 'code' ? monoFont : bodyFont;
    const size = blk.kind === 'heading' ? 13 : blk.kind === 'code' ? 9 : 10.5;
    const lineH = blk.kind === 'heading' ? 18 : blk.kind === 'code' ? 12.5 : 14.5;
    const indent = blk.kind === 'bullet' ? 12 : 0;
    const safeText = sanitizeWinAnsi(blk.text);
    const wrapped = wrapTextToWidth(safeText, contentW - indent, size, font);

    if (blk.kind === 'heading') {
      ensureSpace(lineH + 8);
      y -= 4;
    }

    for (const line of wrapped) {
      ensureSpace(lineH);
      page.drawText(line, {
        x: margin + indent,
        y: y - size,
        size,
        font,
        color: blk.kind === 'heading' ? rgb(0.08, 0.1, 0.16) : rgb(0.16, 0.18, 0.22),
      });
      y -= lineH;
    }
    if (blk.kind === 'heading') y -= 2;
  }

  const bytes = await doc.save({ useObjectStreams: preset.useObjectStreams });
  return { bytes, pageCount: doc.getPageCount() };
}

async function renderCsvToPdf(params: {
  title: string;
  csvText: string;
  options: ConversionOptions;
}): Promise<{ bytes: Uint8Array; pageCount: number; rowCount: number; colCount: number }> {
  const { title, csvText, options } = params;
  const rows = parseCsvRows(csvText);
  const colCount = rows.reduce((max, r) => Math.max(max, r.length), 0);
  const preset = COMPRESSION_PRESETS.find((p) => p.id === options.compression) ?? COMPRESSION_PRESETS[1]!;
  const { width, height } = getPageDimensionsPt('csv', options);
  const margin = Math.min(options.marginsPt, Math.floor(Math.min(width, height) * 0.35));
  const contentW = Math.max(100, width - margin * 2);

  const doc = await PDFDocument.create();
  doc.setTitle(options.title || title);
  doc.setCreator('PdfCraft Offline Converter');

  const font = await doc.embedFont(StandardFonts.Helvetica);
  const bold = await doc.embedFont(StandardFonts.HelveticaBold);

  const visibleCols = Math.max(1, Math.min(colCount || 1, 12));
  const colW = contentW / visibleCols;
  const rowH = 18;
  const fontSize = Math.max(6.5, Math.min(9.5, colW / 9));

  let page = doc.addPage([width, height]);
  let y = height - margin;

  page.drawText(sanitizeWinAnsi(title), {
    x: margin,
    y: y - 12,
    size: 12,
    font: bold,
    color: rgb(0.08, 0.1, 0.16),
  });
  y -= 24;

  const maxRows = Math.min(rows.length, 2000);
  for (let r = 0; r < maxRows; r++) {
    if (y - rowH < margin) {
      page = doc.addPage([width, height]);
      y = height - margin;
    }
    const isHeader = r === 0;
    if (isHeader) {
      page.drawRectangle({
        x: margin,
        y: y - rowH,
        width: contentW,
        height: rowH,
        color: rgb(0.09, 0.16, 0.29),
      });
    } else if (r % 2 === 1) {
      page.drawRectangle({
        x: margin,
        y: y - rowH,
        width: contentW,
        height: rowH,
        color: rgb(0.96, 0.97, 0.98),
      });
    }
    const row = rows[r] ?? [];
    for (let c = 0; c < visibleCols; c++) {
      const cell = sanitizeWinAnsi(row[c] ?? '');
      const maxChars = Math.max(4, Math.floor((colW - 6) / (fontSize * 0.56)));
      const clipped = cell.length > maxChars ? `${cell.slice(0, maxChars - 1)}…` : cell;
      page.drawText(clipped, {
        x: margin + c * colW + 3,
        y: y - rowH + 5,
        size: fontSize,
        font: isHeader ? bold : font,
        color: isHeader ? rgb(1, 1, 1) : rgb(0.15, 0.18, 0.22),
      });
    }
    y -= rowH;
  }

  const bytes = await doc.save({ useObjectStreams: preset.useObjectStreams });
  return { bytes, pageCount: doc.getPageCount(), rowCount: rows.length, colCount };
}

async function applyPdfTransforms(params: {
  pdfBytes: Uint8Array;
  sourceFormat: DocumentFormat;
  options: ConversionOptions;
  applyLayoutOverride: boolean;
  title?: string;
}): Promise<{
  bytes: Uint8Array;
  originalPageCount: number;
  selectedIndices: number[];
}> {
  const { pdfBytes, sourceFormat, options, applyLayoutOverride, title } = params;
  const preset = COMPRESSION_PRESETS.find((p) => p.id === options.compression) ?? COMPRESSION_PRESETS[1]!;
  const srcDoc = await PDFDocument.load(pdfBytes, { ignoreEncryption: false });
  const originalPageCount = srcDoc.getPageCount();
  const parsedRange = parseConversionPageRange(options.pageRange, originalPageCount);
  if (!parsedRange.ok) {
    throw new DocumentError('CORRUPTED_INPUT', parsedRange.error ?? 'Invalid page range.', {
      recoverable: true,
    });
  }

  const selectedIndices = [...parsedRange.indices];
  const needsPageSubset = selectedIndices.length !== originalPageCount ||
    selectedIndices.some((idx, pos) => idx !== pos);
  const needsGeometry = applyLayoutOverride && (options.pageSize !== 'auto' || options.orientation !== 'auto' || options.marginsPt > 0);

  const outDoc = await PDFDocument.create();
  if (title) outDoc.setTitle(title);
  outDoc.setCreator('PdfCraft Offline Converter');

  if (!needsGeometry) {
    const copied = await outDoc.copyPages(srcDoc, selectedIndices);
    for (const p of copied) outDoc.addPage(p);
  } else {
    const targetDims = getPageDimensionsPt(sourceFormat, options);
    const margin = Math.min(options.marginsPt, Math.floor(Math.min(targetDims.width, targetDims.height) * 0.35));
    const drawW = Math.max(40, targetDims.width - margin * 2);
    const drawH = Math.max(40, targetDims.height - margin * 2);

    const embedded = await outDoc.embedPages(selectedIndices.map((i) => srcDoc.getPage(i)));
    for (const emb of embedded) {
      const page = outDoc.addPage([targetDims.width, targetDims.height]);
      const scale = Math.min(drawW / emb.width, drawH / emb.height);
      const w = emb.width * scale;
      const h = emb.height * scale;
      page.drawPage(emb, {
        x: margin + (drawW - w) / 2,
        y: margin + (drawH - h) / 2,
        width: w,
        height: h,
      });
    }
  }

  if (!needsPageSubset && !needsGeometry && !preset.useObjectStreams && sourceFormat === 'pdf') {
    return { bytes: pdfBytes.slice(), originalPageCount, selectedIndices };
  }

  const outBytes = await outDoc.save({ useObjectStreams: preset.useObjectStreams });
  return { bytes: outBytes, originalPageCount, selectedIndices };
}

async function renderImageToPdf(params: {
  bytes: Uint8Array;
  sourceFormat: 'jpg' | 'png' | 'webp';
  title: string;
  options: ConversionOptions;
  bridges?: ConversionPipelineBridges;
}): Promise<{ bytes: Uint8Array; warnings: string[] }> {
  const { bytes, sourceFormat, title, options, bridges } = params;
  const warnings: string[] = [];
  let embedBytes = bytes;
  let embedKind: 'jpg' | 'png' = sourceFormat === 'png' ? 'png' : 'jpg';
  const preset = COMPRESSION_PRESETS.find((p) => p.id === options.compression) ?? COMPRESSION_PRESETS[1]!;

  if (sourceFormat === 'webp') {
    if (!bridges?.imageTranscoder) {
      throw new DocumentError(
        'CAPABILITY_UNSUPPORTED',
        'WebP → PDF requires a local browser canvas transcoder, which is unavailable in this runtime.'
      );
    }
    embedBytes = await bridges.imageTranscoder({
      bytes,
      sourceFormat: 'webp',
      targetFormat: 'png',
      quality: options.imageQuality,
      maxDimensionPx: Math.round(2400 * (preset.imageScale / 1.5)),
    });
    embedKind = 'png';
    warnings.push('WebP raster was transcoded locally to PNG before embedding in PDF.');
  } else if (options.compression === 'compact' && bridges?.imageTranscoder) {
    embedBytes = await bridges.imageTranscoder({
      bytes,
      sourceFormat,
      targetFormat: 'jpg',
      quality: Math.min(options.imageQuality, preset.defaultJpegQuality),
      maxDimensionPx: 1800,
    });
    embedKind = 'jpg';
    warnings.push('Image re-encoded with compact JPEG compression for smaller offline file size.');
  }

  const doc = await PDFDocument.create();
  doc.setTitle(options.title || title);
  doc.setCreator('PdfCraft Offline Converter');

  const embedded =
    embedKind === 'png' ? await doc.embedPng(embedBytes) : await doc.embedJpg(embedBytes);

  let pageW = embedded.width;
  let pageH = embedded.height;
  if (options.pageSize !== 'auto' || options.orientation !== 'auto') {
    const d = getPageDimensionsPt(sourceFormat, options);
    pageW = d.width;
    pageH = d.height;
  } else if (options.marginsPt > 0) {
    // Keep natural image aspect inside US Letter-scaled frame when margins requested
    const scale = Math.min(612 / Math.max(1, embedded.width), 792 / Math.max(1, embedded.height), 1);
    pageW = embedded.width * scale + options.marginsPt * 2;
    pageH = embedded.height * scale + options.marginsPt * 2;
  }

  const margin = Math.min(options.marginsPt, Math.floor(Math.min(pageW, pageH) * 0.35));
  const drawW = Math.max(16, pageW - margin * 2);
  const drawH = Math.max(16, pageH - margin * 2);
  const scale = Math.min(drawW / embedded.width, drawH / embedded.height);
  const w = embedded.width * scale;
  const h = embedded.height * scale;

  const page = doc.addPage([pageW, pageH]);
  page.drawImage(embedded, {
    x: margin + (drawW - w) / 2,
    y: margin + (drawH - h) / 2,
    width: w,
    height: h,
  });

  const outBytes = await doc.save({ useObjectStreams: preset.useObjectStreams });
  return { bytes: outBytes, warnings };
}

/**
 * Validates any conversion artifact by inspecting magic bytes, container
 * structure, dimensions, or text integrity.
 */
export async function validateConversionOutput(
  artifact: ConversionArtifact
): Promise<OutputValidationResult> {
  const checks: OutputValidationCheck[] = [];
  const errors: string[] = [];
  let unitCount = 1;

  const nonEmpty = artifact.bytes.byteLength > 0;
  checks.push({
    name: 'Non-empty output',
    passed: nonEmpty,
    detail: nonEmpty ? `${artifact.bytes.byteLength} bytes` : 'Output is 0 bytes',
  });
  if (!nonEmpty) errors.push('Output file is empty.');

  if (artifact.format === 'pdf' && nonEmpty) {
    const header = new TextDecoder('latin1').decode(artifact.bytes.subarray(0, 5));
    const hasHeader = header === '%PDF-';
    checks.push({ name: 'PDF header', passed: hasHeader, detail: hasHeader ? header : 'Missing %PDF-' });
    if (!hasHeader) errors.push('Output lacks valid %PDF- header.');
    try {
      const parsed = await PDFDocument.load(artifact.bytes, { ignoreEncryption: true });
      unitCount = parsed.getPageCount();
      const hasPages = unitCount > 0;
      checks.push({
        name: 'PDF structure & pages',
        passed: hasPages,
        detail: `${unitCount} page(s) parsed`,
      });
      if (!hasPages) errors.push('PDF contains 0 pages.');
    } catch (err) {
      checks.push({ name: 'PDF structure & pages', passed: false, detail: 'Parse failed' });
      errors.push(`PDF parse failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  } else if (artifact.format === 'docx' && nonEmpty) {
    try {
      const parsed = await parseDocxBytes(artifact.bytes);
      unitCount = parsed.blocks.length;
      checks.push({ name: 'DOCX OOXML archive', passed: true, detail: `${unitCount} block(s)` });
    } catch (err) {
      checks.push({ name: 'DOCX OOXML archive', passed: false, detail: 'Invalid DOCX' });
      errors.push(err instanceof Error ? err.message : String(err));
    }
  } else if (artifact.format === 'xlsx' && nonEmpty) {
    try {
      const parsed = await parseXlsxBytes(artifact.bytes);
      unitCount = parsed.sheets.length;
      checks.push({ name: 'XLSX OOXML archive', passed: true, detail: `${unitCount} sheet(s)` });
    } catch (err) {
      checks.push({ name: 'XLSX OOXML archive', passed: false, detail: 'Invalid XLSX' });
      errors.push(err instanceof Error ? err.message : String(err));
    }
  } else if (artifact.format === 'pptx' && nonEmpty) {
    try {
      const parsed = await parsePptxBytes(artifact.bytes);
      unitCount = parsed.slides.length;
      checks.push({ name: 'PPTX OOXML archive', passed: true, detail: `${unitCount} slide(s)` });
    } catch (err) {
      checks.push({ name: 'PPTX OOXML archive', passed: false, detail: 'Invalid PPTX' });
      errors.push(err instanceof Error ? err.message : String(err));
    }
  } else if ((artifact.format === 'png' || artifact.format === 'jpg' || artifact.format === 'webp') && nonEmpty) {
    const dims = readImageDimensions(artifact.bytes, artifact.format);
    const valid = dims !== null && dims.width > 0 && dims.height > 0;
    checks.push({
      name: `${artifact.format.toUpperCase()} header & dimensions`,
      passed: valid,
      detail: valid ? `${dims!.width}×${dims!.height}px` : 'Unrecognized image header',
    });
    if (!valid) errors.push(`Invalid ${artifact.format.toUpperCase()} image header.`);
  } else if (artifact.format === 'csv' && nonEmpty) {
    const txt = decoder.decode(artifact.bytes);
    const rows = parseCsvRows(txt);
    unitCount = rows.length;
    checks.push({ name: 'CSV row parsing', passed: rows.length > 0, detail: `${rows.length} row(s)` });
    if (rows.length === 0) errors.push('CSV output parsed 0 rows.');
  } else if (artifact.format === 'tsv' && nonEmpty) {
    const rows = parseTsvRows(decoder.decode(artifact.bytes));
    unitCount = rows.length;
    checks.push({ name: 'TSV row parsing', passed: rows.length > 0, detail: `${rows.length} row(s)` });
    if (rows.length === 0) errors.push('TSV output parsed 0 rows.');
  } else if (artifact.format === 'rtf' && nonEmpty) {
    try {
      const parsed = parseRtfBytes(artifact.bytes, artifact.fileName);
      unitCount = parsed.paragraphs.length;
      checks.push({ name: 'RTF structure', passed: true, detail: `${unitCount} paragraph(s)` });
    } catch (err) {
      checks.push({ name: 'RTF structure', passed: false, detail: 'Invalid RTF' });
      errors.push(err instanceof Error ? err.message : String(err));
    }
  } else if (artifact.format === 'odt' && nonEmpty) {
    try {
      const parsed = await parseOdtBytes(artifact.bytes, artifact.fileName);
      unitCount = parsed.blocks.length;
      checks.push({ name: 'ODT archive', passed: true, detail: `${unitCount} block(s)` });
    } catch (err) {
      checks.push({ name: 'ODT archive', passed: false, detail: 'Invalid ODT' });
      errors.push(err instanceof Error ? err.message : String(err));
    }
  } else if (artifact.format === 'ods' && nonEmpty) {
    try {
      const parsed = await parseOdsBytes(artifact.bytes, artifact.fileName);
      unitCount = parsed.sheets.length;
      checks.push({ name: 'ODS archive', passed: true, detail: `${unitCount} sheet(s)` });
    } catch (err) {
      checks.push({ name: 'ODS archive', passed: false, detail: 'Invalid ODS' });
      errors.push(err instanceof Error ? err.message : String(err));
    }
  } else if (artifact.format === 'odp' && nonEmpty) {
    try {
      const parsed = await parseOdpBytes(artifact.bytes, artifact.fileName);
      unitCount = parsed.slides.length;
      checks.push({ name: 'ODP archive', passed: true, detail: `${unitCount} slide(s)` });
    } catch (err) {
      checks.push({ name: 'ODP archive', passed: false, detail: 'Invalid ODP' });
      errors.push(err instanceof Error ? err.message : String(err));
    }
  } else if (artifact.format === 'epub' && nonEmpty) {
    try {
      const parsed = await parseEpubBytes(artifact.bytes, artifact.fileName);
      unitCount = parsed.chapters.length;
      checks.push({ name: 'EPUB archive', passed: true, detail: `${unitCount} chapter(s)` });
    } catch (err) {
      checks.push({ name: 'EPUB archive', passed: false, detail: 'Invalid EPUB' });
      errors.push(err instanceof Error ? err.message : String(err));
    }
  } else if (artifact.format === 'xml' && nonEmpty) {
    const check = validateSafeXml(decoder.decode(artifact.bytes));
    unitCount = check.elementCount;
    checks.push({ name: 'Safe XML well-formedness', passed: check.wellFormed, detail: check.error ?? `${unitCount} element(s)` });
    if (!check.wellFormed) errors.push(check.error ?? 'Malformed XML.');
  } else if (artifact.format === 'json' && nonEmpty) {
    const check = validateJsonText(decoder.decode(artifact.bytes));
    unitCount = check.topLevelCount;
    checks.push({ name: 'JSON syntax', passed: check.valid, detail: check.error ?? `${check.kind} (${unitCount})` });
    if (!check.valid) errors.push(check.error ?? 'Invalid JSON.');
  } else if (nonEmpty) {
    const txt = decoder.decode(artifact.bytes);
    unitCount = txt.split(/\r?\n/).length;
    checks.push({ name: 'UTF-8 text decoding', passed: true, detail: `${unitCount} line(s)` });
  }

  return {
    valid: errors.length === 0,
    format: artifact.format,
    byteLength: artifact.bytes.byteLength,
    unitCount,
    checks,
    errors,
  };
}

/**
 * Executes a single offline conversion across all 11 supported input formats,
 * validates the output artifact(s), and attaches an honest fidelity report.
 */
export async function runUniversalConversion(
  input: UniversalConversionInput
): Promise<UniversalConversionResult> {
  const startedAt = Date.now();
  const { fileName, bytes, mimeTypeHint, target, bridges, cancellationToken, onProgress } = input;
  const options = clampConversionOptions(input.options ?? {});

  cancellationToken?.throwIfCancelled();
  reportProgress(onProgress, 0.05, `Detecting format for ${fileName}`);

  if (bytes.byteLength === 0) {
    throw new DocumentError('CORRUPTED_INPUT', `"${fileName}" is empty (0 bytes).`);
  }
  if (isOleCompoundFile(bytes)) {
    throw new DocumentError(
      'PASSWORD_REQUIRED',
      `"${fileName}" uses legacy or password-protected OLE Office encryption. Remove protection before converting.`,
      { recoverable: false }
    );
  }

  const route = resolveWorkspaceRoute(bytes, fileName, mimeTypeHint);
  const sourceFormat = route.format;
  const allowedTargets = getOutputTargetsForInput(sourceFormat);
  if (!allowedTargets.includes(target)) {
    throw new DocumentError(
      'CAPABILITY_UNSUPPORTED',
      `Conversion from ${sourceFormat.toUpperCase()} to "${target}" is not supported offline.`
    );
  }

  const targetFormat = resolveOutputFormat(sourceFormat, target);
  const warnings: string[] = [];
  const preserved: string[] = [];
  const approximated: string[] = [];
  const dropped: string[] = [];
  const unsupported: string[] = [];
  let artifacts: ConversionArtifact[] = [];
  let selectedUnitIndices: number[] = [0];

  cancellationToken?.throwIfCancelled();

  // 1. Original editable format identity copy
  if (target === 'original') {
    reportProgress(onProgress, 0.5, `Preserving original ${sourceFormat.toUpperCase()}`);
    artifacts = [
      {
        fileName,
        format: sourceFormat,
        mimeType: FORMAT_MIME_TYPES[sourceFormat],
        bytes: bytes.slice(),
      },
    ];
    preserved.push(`Exact ${sourceFormat.toUpperCase()} byte stream (unmodified copy)`);
  }
  // 2. Target: PDF
  else if (targetFormat === 'pdf') {
    if (sourceFormat === 'docx') {
      reportProgress(onProgress, 0.2, 'Parsing DOCX structure');
      const parsed = await parseDocxBytes(bytes);
      cancellationToken?.throwIfCancelled();
      warnings.push(...parsed.warnings.map((w) => w.message));
      reportProgress(onProgress, 0.5, 'Rendering DOCX pages to PDF');
      const basePdf = await exportDocxToPdf(parsed);
      const transformed = await applyPdfTransforms({
        pdfBytes: basePdf,
        sourceFormat,
        options,
        applyLayoutOverride: options.pageSize !== 'auto' || options.orientation !== 'auto',
        title: options.title || parsed.metadata.title || fileName,
      });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [
        {
          fileName: replaceExtension(fileName, 'pdf'),
          format: 'pdf',
          mimeType: FORMAT_MIME_TYPES.pdf,
          bytes: transformed.bytes,
        },
      ];
      preserved.push('Paragraph text, headings, lists, tables, embedded PNG/JPEG images, headers & footers');
      if (options.pageRange) preserved.push(`Selected page range (${options.pageRange})`);
      approximated.push('Typography uses standard PDF Helvetica metrics (custom fonts substituted)');
      if (parsed.warnings.length > 0) unsupported.push('Auxiliary Word features reported in compatibility warnings');
    } else if (sourceFormat === 'xlsx') {
      reportProgress(onProgress, 0.2, 'Parsing XLSX workbook');
      const parsed = await parseXlsxBytes(bytes);
      cancellationToken?.throwIfCancelled();
      warnings.push(...parsed.warnings.map((w) => w.message));
      reportProgress(onProgress, 0.5, 'Rendering XLSX worksheets to PDF');
      const basePdf = await exportXlsxToPdf(parsed);
      const transformed = await applyPdfTransforms({
        pdfBytes: basePdf,
        sourceFormat,
        options,
        applyLayoutOverride: options.pageSize !== 'auto' || options.orientation !== 'auto',
        title: options.title || parsed.metadata.title || fileName,
      });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [
        {
          fileName: replaceExtension(fileName, 'pdf'),
          format: 'pdf',
          mimeType: FORMAT_MIME_TYPES.pdf,
          bytes: transformed.bytes,
        },
      ];
      preserved.push('Worksheet cell values, formatted numbers, basic fills, borders, vector charts');
      dropped.push('Live spreadsheet formulas (rendered as calculated values in PDF)');
      if (parsed.warnings.length > 0) unsupported.push('Unsupported Excel features reported in warnings');
    } else if (sourceFormat === 'pptx') {
      reportProgress(onProgress, 0.2, 'Parsing PPTX slides & masters');
      const parsed = await parsePptxBytes(bytes);
      cancellationToken?.throwIfCancelled();
      warnings.push(...parsed.warnings.map((w) => w.message));
      reportProgress(onProgress, 0.5, 'Rendering PPTX slides to PDF');
      const exported = await exportPptxToPdf(parsed);
      warnings.push(...exported.warnings.map((w) => w.message));
      const transformed = await applyPdfTransforms({
        pdfBytes: exported.bytes,
        sourceFormat,
        options,
        applyLayoutOverride: options.pageSize !== 'auto' || options.orientation !== 'auto',
        title: options.title || parsed.metadata.title || fileName,
      });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [
        {
          fileName: replaceExtension(fileName, 'pdf'),
          format: 'pdf',
          mimeType: FORMAT_MIME_TYPES.pdf,
          bytes: transformed.bytes,
        },
      ];
      preserved.push('Slide backgrounds, text boxes, shapes, tables, embedded PNG/JPEG images');
      dropped.push('Animations, slide transitions, embedded audio/video');
      if (exported.warnings.length > 0 || parsed.warnings.length > 0) {
        unsupported.push('Complex SmartArt/charts/timing XML flattened or omitted in PDF output');
      }
    } else if (sourceFormat === 'txt') {
      reportProgress(onProgress, 0.4, 'Paginating TXT into PDF');
      const text = decoder.decode(bytes);
      const blocks = text.replace(/\r\n/g, '\n').split('\n').map((line) => ({ kind: 'text' as const, text: line }));
      const base = await renderStructuredBlocksToPdf({ sourceFormat, title: fileName, blocks, options });
      const transformed = await applyPdfTransforms({
        pdfBytes: base.bytes,
        sourceFormat,
        options: { ...options, pageSize: 'auto', orientation: 'auto', marginsPt: 0 },
        applyLayoutOverride: false,
      });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: transformed.bytes }];
      preserved.push('Line order and plain text content');
      approximated.push('Non-WinAnsi characters replaced safely with "?"');
    } else if (sourceFormat === 'markdown') {
      reportProgress(onProgress, 0.4, 'Rendering Markdown into PDF');
      const blocks = parseMarkdownToBlocks(decoder.decode(bytes));
      const base = await renderStructuredBlocksToPdf({ sourceFormat, title: fileName, blocks, options });
      const transformed = await applyPdfTransforms({
        pdfBytes: base.bytes,
        sourceFormat,
        options: { ...options, pageSize: 'auto', orientation: 'auto', marginsPt: 0 },
        applyLayoutOverride: false,
      });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: transformed.bytes }];
      preserved.push('Headings, bullet lists, inline links text, fenced code blocks');
      approximated.push('GFM tables, footnotes, and images rendered as plain text');
    } else if (sourceFormat === 'html') {
      reportProgress(onProgress, 0.4, 'Sanitizing HTML & rendering PDF');
      const { blocks, strippedCount } = sanitizeHtmlToBlocks(decoder.decode(bytes));
      if (strippedCount > 0) {
        warnings.push(`Stripped ${strippedCount} script, style, or embedded active element(s) for offline safety.`);
      }
      const base = await renderStructuredBlocksToPdf({ sourceFormat, title: fileName, blocks, options });
      const transformed = await applyPdfTransforms({
        pdfBytes: base.bytes,
        sourceFormat,
        options: { ...options, pageSize: 'auto', orientation: 'auto', marginsPt: 0 },
        applyLayoutOverride: false,
      });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: transformed.bytes }];
      preserved.push('Safe document text, headings, list items, table cell text');
      dropped.push('Scripts, external CSS, web fonts, remote images, and interactive widgets');
    } else if (sourceFormat === 'csv') {
      reportProgress(onProgress, 0.4, 'Formatting CSV table into PDF');
      const rendered = await renderCsvToPdf({ title: fileName, csvText: decoder.decode(bytes), options });
      if (rendered.colCount > 12) {
        warnings.push(`CSV has ${rendered.colCount} columns; PDF table shows the first 12 columns for readability.`);
      }
      if (rendered.rowCount > 2000) {
        warnings.push(`CSV has ${rendered.rowCount} rows; PDF table caps at the first 2,000 rows.`);
      }
      const transformed = await applyPdfTransforms({
        pdfBytes: rendered.bytes,
        sourceFormat,
        options: { ...options, pageSize: 'auto', orientation: 'auto', marginsPt: 0 },
        applyLayoutOverride: false,
      });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: transformed.bytes }];
      preserved.push(`Tabular header row and cell values (${rendered.rowCount} rows)`);
      if (rendered.colCount > 12) truncatedWarningPush(dropped, `Columns beyond column 12`);
    } else if (sourceFormat === 'jpg' || sourceFormat === 'png' || sourceFormat === 'webp') {
      reportProgress(onProgress, 0.4, `Embedding ${sourceFormat.toUpperCase()} into PDF`);
      const res = await renderImageToPdf({ bytes, sourceFormat, title: fileName, options, bridges });
      warnings.push(...res.warnings);
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: res.bytes }];
      preserved.push('Visual raster image and aspect ratio');
      if (sourceFormat === 'webp') approximated.push('WebP transcoded locally to PNG before embedding');
      dropped.push('EXIF/ICC color profiles when re-encoded');
    } else if (sourceFormat === 'rtf') {
      reportProgress(onProgress, 0.35, 'Parsing RTF & rendering PDF');
      const parsed = parseRtfBytes(bytes, fileName);
      warnings.push(...parsed.warnings);
      const base = await exportRtfToPdf(parsed, { title: options.title || parsed.title });
      const transformed = await applyPdfTransforms({
        pdfBytes: base.bytes,
        sourceFormat,
        options,
        applyLayoutOverride: options.pageSize !== 'auto' || options.orientation !== 'auto',
      });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: transformed.bytes }];
      preserved.push(`RTF reading-order paragraphs (${parsed.paragraphs.length})`);
      approximated.push('Typography uses standard Helvetica metrics');
      if (parsed.unsupportedFeatures.length > 0) unsupported.push(...parsed.unsupportedFeatures);
    } else if (sourceFormat === 'odt') {
      reportProgress(onProgress, 0.3, 'Parsing ODT archive & rendering PDF');
      const parsed = await parseOdtBytes(bytes, fileName);
      warnings.push(...parsed.warnings);
      const base = await exportOdtToPdf(parsed, { title: options.title || parsed.metadata.title });
      const transformed = await applyPdfTransforms({
        pdfBytes: base.bytes,
        sourceFormat,
        options,
        applyLayoutOverride: options.pageSize !== 'auto' || options.orientation !== 'auto',
      });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: transformed.bytes }];
      preserved.push(`ODT headings, paragraphs, lists, tables (${parsed.blocks.length} blocks)`);
      approximated.push('Standard PDF fonts used without LibreOffice layout engine');
    } else if (sourceFormat === 'ods') {
      reportProgress(onProgress, 0.3, 'Parsing ODS sheets & rendering PDF');
      const parsed = await parseOdsBytes(bytes, fileName);
      warnings.push(...parsed.warnings);
      const base = await exportOdsToPdf(parsed, { title: options.title || parsed.metadata.title });
      const transformed = await applyPdfTransforms({
        pdfBytes: base.bytes,
        sourceFormat,
        options,
        applyLayoutOverride: options.pageSize !== 'auto' || options.orientation !== 'auto',
      });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: transformed.bytes }];
      preserved.push(`ODS worksheets (${parsed.sheets.length} sheet(s))`);
      dropped.push('Live OpenFormula recalculation, charts, and pivot tables');
    } else if (sourceFormat === 'odp') {
      reportProgress(onProgress, 0.3, 'Parsing ODP slides & rendering PDF');
      const parsed = await parseOdpBytes(bytes, fileName);
      warnings.push(...parsed.warnings);
      const base = await exportOdpToPdf(parsed, { title: options.title || parsed.metadata.title });
      const transformed = await applyPdfTransforms({
        pdfBytes: base.bytes,
        sourceFormat,
        options,
        applyLayoutOverride: options.pageSize !== 'auto' || options.orientation !== 'auto',
      });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: transformed.bytes }];
      preserved.push(`ODP slide titles and text boxes (${parsed.slides.length} slide(s))`);
      dropped.push('Master styling, shapes, animations, transitions, and embedded media');
    } else if (sourceFormat === 'epub') {
      reportProgress(onProgress, 0.3, 'Parsing EPUB spine & rendering PDF');
      const parsed = await parseEpubBytes(bytes, fileName);
      warnings.push(...parsed.warnings);
      const base = await exportEpubToPdf(parsed, { title: options.title || parsed.metadata.title });
      const transformed = await applyPdfTransforms({
        pdfBytes: base.bytes,
        sourceFormat,
        options,
        applyLayoutOverride: options.pageSize !== 'auto' || options.orientation !== 'auto',
      });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: transformed.bytes }];
      preserved.push(`EPUB spine reading order (${parsed.chapters.length} chapter(s))`);
      dropped.push('Complex CSS layouts, scripts, MathML, SVG overlays, and media');
    } else if (sourceFormat === 'xml') {
      reportProgress(onProgress, 0.35, 'Validating XML & rendering PDF');
      const raw = decoder.decode(bytes);
      const check = validateSafeXml(raw);
      if (check.securityBlocked) {
        throw new DocumentError('CORRUPTED_INPUT', check.error ?? 'Unsafe XML rejected.', { recoverable: false });
      }
      if (!check.wellFormed && check.error) warnings.push(check.error);
      const base = await renderMonospaceTextToPdf({ title: options.title || fileName, text: raw });
      const transformed = await applyPdfTransforms({ pdfBytes: base.bytes, sourceFormat, options: { ...options, pageSize: 'auto', orientation: 'auto', marginsPt: 0 }, applyLayoutOverride: false });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: transformed.bytes }];
      preserved.push(`Monospace XML source (${check.elementCount} element(s))`);
    } else if (sourceFormat === 'json') {
      reportProgress(onProgress, 0.35, 'Validating JSON & rendering PDF');
      const raw = decoder.decode(bytes);
      const check = validateJsonText(raw);
      if (!check.valid && check.error) warnings.push(check.error);
      const pretty = check.valid ? JSON.stringify(JSON.parse(raw), null, 2) : raw;
      const base = await renderMonospaceTextToPdf({ title: options.title || fileName, text: pretty });
      const transformed = await applyPdfTransforms({ pdfBytes: base.bytes, sourceFormat, options: { ...options, pageSize: 'auto', orientation: 'auto', marginsPt: 0 }, applyLayoutOverride: false });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: transformed.bytes }];
      preserved.push(`Pretty-printed JSON (${check.kind})`);
    } else if (sourceFormat === 'tsv') {
      reportProgress(onProgress, 0.35, 'Formatting TSV table into PDF');
      const csvText = tsvToCsv(decoder.decode(bytes));
      const rendered = await renderCsvToPdf({ title: fileName, csvText, options });
      if (rendered.colCount > 12) warnings.push(`TSV has ${rendered.colCount} columns; PDF table shows first 12 columns.`);
      const transformed = await applyPdfTransforms({ pdfBytes: rendered.bytes, sourceFormat, options: { ...options, pageSize: 'auto', orientation: 'auto', marginsPt: 0 }, applyLayoutOverride: false });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: transformed.bytes }];
      preserved.push(`Tabular TSV rows (${rendered.rowCount} rows)`);
    } else if (sourceFormat === 'pdf') {
      reportProgress(onProgress, 0.4, 'Optimizing PDF pages & layout');
      const transformed = await applyPdfTransforms({
        pdfBytes: bytes,
        sourceFormat: 'pdf',
        options,
        applyLayoutOverride: true,
        title: options.title,
      });
      selectedUnitIndices = transformed.selectedIndices;
      artifacts = [{ fileName: replaceExtension(fileName, 'pdf'), format: 'pdf', mimeType: FORMAT_MIME_TYPES.pdf, bytes: transformed.bytes }];
      preserved.push(`${transformed.selectedIndices.length} of ${transformed.originalPageCount} page(s)`);
      if (options.pageSize !== 'auto' || options.orientation !== 'auto' || options.marginsPt > 0) {
        approximated.push('Pages scaled proportionally to fit requested layout & margins');
      }
      if (options.compression !== 'none') {
        preserved.push(`Compression preset: ${options.compression}`);
      }
    }
  }
  // 3. Target: Plain Text (.txt)
  else if (targetFormat === 'txt') {
    reportProgress(onProgress, 0.4, `Extracting plain text from ${sourceFormat.toUpperCase()}`);
    let plain = '';
    if (sourceFormat === 'docx') {
      plain = extractDocxPlainText(await parseDocxBytes(bytes));
    } else if (sourceFormat === 'xlsx') {
      plain = extractWorkbookPlainText(await parseXlsxBytes(bytes));
    } else if (sourceFormat === 'pptx') {
      plain = extractPresentationPlainText(await parsePptxBytes(bytes));
    } else if (sourceFormat === 'rtf') {
      const parsed = parseRtfBytes(bytes, fileName);
      warnings.push(...parsed.warnings);
      plain = extractRtfPlainText(parsed);
    } else if (sourceFormat === 'odt') {
      const parsed = await parseOdtBytes(bytes, fileName);
      warnings.push(...parsed.warnings);
      plain = extractOdtPlainText(parsed);
    } else if (sourceFormat === 'ods') {
      const parsed = await parseOdsBytes(bytes, fileName);
      warnings.push(...parsed.warnings);
      plain = extractOdsPlainText(parsed);
    } else if (sourceFormat === 'odp') {
      const parsed = await parseOdpBytes(bytes, fileName);
      warnings.push(...parsed.warnings);
      plain = extractOdpPlainText(parsed);
    } else if (sourceFormat === 'epub') {
      const parsed = await parseEpubBytes(bytes, fileName);
      warnings.push(...parsed.warnings);
      plain = extractEpubPlainText(parsed);
    } else if (sourceFormat === 'xml') {
      plain = extractXmlPlainText(decoder.decode(bytes));
    } else if (sourceFormat === 'html') {
      const { blocks, strippedCount } = sanitizeHtmlToBlocks(decoder.decode(bytes));
      if (strippedCount > 0) warnings.push(`Stripped ${strippedCount} active/style element(s).`);
      plain = blocks.map((b) => b.text).join('\n');
    } else if (sourceFormat === 'pdf') {
      plain = await extractComparableText(
        { name: fileName, format: 'pdf', bytes },
        { pdfTextExtractor: bridges?.pdfTextExtractor }
      );
      if (!plain.trim()) {
        warnings.push('No embedded text layer found in PDF (scanned pages require OCR).');
      }
    } else {
      plain = decoder.decode(bytes);
    }
    artifacts = [
      {
        fileName: replaceExtension(fileName, 'txt'),
        format: 'txt',
        mimeType: FORMAT_MIME_TYPES.txt,
        bytes: encoder.encode(plain),
      },
    ];
    preserved.push('Reading-order text content');
    dropped.push('Fonts, styling, layout, embedded images, and interactive controls');
  }
  // 4. Target: CSV (.csv)
  else if (targetFormat === 'csv') {
    reportProgress(onProgress, 0.4, `Extracting CSV table from ${sourceFormat.toUpperCase()}`);
    let csvText = '';
    if (sourceFormat === 'xlsx') {
      const wb = await parseXlsxBytes(bytes);
      const sheetIdx = parseConversionPageRange(options.pageRange, wb.sheets.length);
      if (!sheetIdx.ok) {
        throw new DocumentError('CORRUPTED_INPUT', sheetIdx.error ?? 'Invalid sheet range.', { recoverable: true });
      }
      const chosen = sheetIdx.indices[0] ?? 0;
      selectedUnitIndices = [chosen];
      const sheet = wb.sheets[chosen];
      csvText = sheet ? exportSheetToCsv(sheet) : '';
      if (wb.sheets.length > 1) {
        warnings.push(`Exported worksheet "${sheet?.name ?? 'Sheet1'}" (1 of ${wb.sheets.length}); CSV supports one sheet.`);
      }
      preserved.push(`Tabular cell values for worksheet "${sheet?.name ?? 'Sheet1'}"`);
      dropped.push('Formulas (values only), formatting, merges, charts, and additional worksheets');
    } else if (sourceFormat === 'html') {
      const extracted = extractHtmlTablesToCsv(decoder.decode(bytes));
      if (extracted.tableCount === 0) {
        throw new DocumentError('CORRUPTED_INPUT', `"${fileName}" does not contain any HTML <table> elements.`);
      }
      if (extracted.tableCount > 1) {
        warnings.push(`Exported the first of ${extracted.tableCount} HTML tables.`);
      }
      csvText = extracted.csv;
      preserved.push('First HTML <table> rows and columns');
      dropped.push('Styling, scripts, links, and non-table text');
    } else if (sourceFormat === 'ods') {
      const wb = await parseOdsBytes(bytes, fileName);
      warnings.push(...wb.warnings);
      const sheetIdx = parseConversionPageRange(options.pageRange, wb.sheets.length);
      if (!sheetIdx.ok) {
        throw new DocumentError('CORRUPTED_INPUT', sheetIdx.error ?? 'Invalid sheet range.', { recoverable: true });
      }
      const chosen = sheetIdx.indices[0] ?? 0;
      selectedUnitIndices = [chosen];
      const sheet = wb.sheets[chosen];
      csvText = sheet ? exportOdsSheetToCsv(sheet) : '';
      if (wb.sheets.length > 1) {
        warnings.push(`Exported sheet "${sheet?.name ?? 'Sheet1'}" (1 of ${wb.sheets.length}); CSV supports one sheet.`);
      }
      preserved.push(`Tabular cell values for ODS sheet "${sheet?.name ?? 'Sheet1'}"`);
      dropped.push('OpenFormula strings (values only), formatting, and extra sheets');
    } else if (sourceFormat === 'json') {
      csvText = jsonArrayToCsv(decoder.decode(bytes));
      preserved.push('Top-level JSON object keys and values');
      dropped.push('Nested structure flattened to JSON strings; prototype keys ignored');
    } else if (sourceFormat === 'tsv') {
      csvText = tsvToCsv(decoder.decode(bytes));
      preserved.push('All TSV rows and columns converted to RFC 4180 CSV');
    } else {
      csvText = decoder.decode(bytes);
      preserved.push('Original CSV rows and columns');
    }
    artifacts = [
      {
        fileName: replaceExtension(fileName, 'csv'),
        format: 'csv',
        mimeType: FORMAT_MIME_TYPES.csv,
        bytes: encoder.encode(csvText),
      },
    ];
  }
  // 5. Target: Images (PNG / JPG / WebP)
  else if (targetFormat === 'png' || targetFormat === 'jpg' || targetFormat === 'webp') {
    const preset = COMPRESSION_PRESETS.find((p) => p.id === options.compression) ?? COMPRESSION_PRESETS[1]!;
    if (sourceFormat === 'pdf') {
      if (!bridges?.pdfPageRenderer) {
        throw new DocumentError(
          'CAPABILITY_UNSUPPORTED',
          `PDF → ${targetFormat.toUpperCase()} rasterization requires a browser canvas renderer.`
        );
      }
      const loaded = await PDFDocument.load(bytes, { ignoreEncryption: true });
      const range = parseConversionPageRange(options.pageRange, loaded.getPageCount());
      if (!range.ok) {
        throw new DocumentError('CORRUPTED_INPUT', range.error ?? 'Invalid page range.', { recoverable: true });
      }
      selectedUnitIndices = [...range.indices];
      reportProgress(onProgress, 0.2, `Rendering ${selectedUnitIndices.length} PDF page(s)`);
      const rendered = await bridges.pdfPageRenderer({
        pdfBytes: bytes,
        pageIndices: selectedUnitIndices,
        targetFormat,
        quality: options.imageQuality,
        scale: preset.imageScale,
        cancellationToken,
        onProgress,
      });
      const baseName = fileName.replace(/\.[^.]+$/, '');
      artifacts = rendered.map((r) => ({
        fileName:
          rendered.length === 1
            ? `${baseName}.${targetFormat}`
            : `${baseName}-p${r.pageIndex + 1}.${targetFormat}`,
        format: targetFormat,
        mimeType: FORMAT_MIME_TYPES[targetFormat],
        bytes: r.bytes,
        unitIndex: r.pageIndex,
      }));
      preserved.push(`${rendered.length} rendered page image(s) at ${preset.imageScale}x scale`);
      dropped.push('Selectable vector text, bookmarks, links, annotations editing, and form fields');
    } else if (sourceFormat === 'jpg' || sourceFormat === 'png' || sourceFormat === 'webp') {
      if (!bridges?.imageTranscoder) {
        throw new DocumentError(
          'CAPABILITY_UNSUPPORTED',
          `${sourceFormat.toUpperCase()} → ${targetFormat.toUpperCase()} requires a browser canvas transcoder.`
        );
      }
      reportProgress(onProgress, 0.4, `Transcoding ${sourceFormat.toUpperCase()} to ${targetFormat.toUpperCase()}`);
      const outBytes = await bridges.imageTranscoder({
        bytes,
        sourceFormat,
        targetFormat,
        quality: options.imageQuality,
        maxDimensionPx: Math.round(3000 * (preset.imageScale / 1.5)),
      });
      artifacts = [
        {
          fileName: replaceExtension(fileName, targetFormat),
          format: targetFormat,
          mimeType: FORMAT_MIME_TYPES[targetFormat],
          bytes: outBytes,
        },
      ];
      preserved.push(`Visual raster pixels (${Math.round(options.imageQuality * 100)}% quality)`);
      dropped.push('EXIF metadata and alpha transparency when converting to JPEG');
    }
  }

  cancellationToken?.throwIfCancelled();
  if (artifacts.length === 0) {
    throw new DocumentError('IO_FAILURE', 'Conversion produced no output artifact.');
  }

  reportProgress(onProgress, 0.9, 'Validating output artifact');
  const primaryArtifact = artifacts[0]!;
  const validation = await validateConversionOutput(primaryArtifact);
  if (!validation.valid) {
    warnings.push(...validation.errors.map((e) => `Validation issue: ${e}`));
  }

  const totalOutputBytes = artifacts.reduce((sum, a) => sum + a.bytes.byteLength, 0);
  const fidelity = buildFidelityReport({
    sourceFormat,
    targetFormat,
    sourceBytes: bytes.byteLength,
    outputBytes: totalOutputBytes,
    warnings,
    preserved,
    approximated,
    dropped,
    unsupported,
  });

  reportProgress(onProgress, 1, 'Conversion & validation complete');

  return {
    sourceName: fileName,
    sourceFormat,
    targetFormat,
    targetKind: target,
    primaryArtifact,
    artifacts,
    selectedUnitIndices,
    validation,
    fidelity,
    durationMs: Date.now() - startedAt,
  };
}

function truncatedWarningPush(list: string[], message: string): void {
  if (!list.includes(message)) list.push(message);
}
