import { PDFDocument, StandardFonts, degrees, rgb } from 'pdf-lib';
import type { DocAnnotations } from '../types.ts';

/**
 * Hard safety and memory bounds enforced by the PdfCraft web PDF engine (PC-007).
 * Mirrors the defensive limits required of the native Rust engine (`crates/*`).
 */
export const PDF_LIMITS = {
  maxInputBytes: 256 * 1024 * 1024, // 256 MiB
  maxPagesPerOperation: 10_000,
  maxCanvasDimension: 4096,
  maxCanvasPixels: 16_777_216, // 4096 x 4096 (64 MiB RGBA)
  maxPageTextChars: 250_000,
  maxSearchHits: 500,
  maxAnnotationsPerExport: 5_000,
  maxInkPointsPerStroke: 10_000,
  maxCombineDocs: 100,
  maxUndoDepth: 15,
  maxUndoBytes: 32 * 1024 * 1024, // 32 MiB
  maxConcurrentHandles: 16,
  encryptScanWindowBytes: 1024 * 1024, // 1 MiB head/tail
} as const;

export type PdfEngineErrorCode =
  | 'INVALID_INPUT'
  | 'CORRUPTED_PDF'
  | 'PASSWORD_REQUIRED'
  | 'INVALID_PASSWORD'
  | 'UNSUPPORTED_FEATURE'
  | 'RESOURCE_LIMIT_EXCEEDED'
  | 'CANCELLED'
  | 'INTERNAL_ERROR';

export class PdfEngineError extends Error {
  public readonly code: PdfEngineErrorCode;
  public readonly recoverable: boolean;

  constructor(
    code: PdfEngineErrorCode,
    message: string,
    options?: { recoverable?: boolean; cause?: unknown }
  ) {
    super(message, options?.cause !== undefined ? { cause: options.cause } : undefined);
    this.name = 'PdfEngineError';
    this.code = code;
    this.recoverable = options?.recoverable ?? (code !== 'INTERNAL_ERROR');
  }
}

export interface CancellationLike {
  readonly isCancelled?: boolean;
  readonly aborted?: boolean;
  throwIfCancelled?: () => void;
}

export function checkCancelled(token?: CancellationLike): void {
  if (!token) return;
  if (typeof token.throwIfCancelled === 'function') {
    try {
      token.throwIfCancelled();
    } catch (err) {
      throw new PdfEngineError(
        'CANCELLED',
        err instanceof Error ? err.message : 'PDF operation was cancelled.',
        { cause: err }
      );
    }
    return;
  }
  if (token.isCancelled || token.aborted) {
    throw new PdfEngineError('CANCELLED', 'PDF operation was cancelled.');
  }
}

/**
 * Normalizes arbitrary pdf.js / pdf-lib errors into typed, actionable [PdfEngineError].
 */
export function normalizePdfError(err: unknown, context = 'PDF operation'): PdfEngineError {
  if (err instanceof PdfEngineError) return err;
  const msg = err instanceof Error ? err.message : String(err);
  const name = err instanceof Error ? err.name : '';
  const lower = `${name} ${msg}`.toLowerCase();

  if (lower.includes('cancel') || lower.includes('abort')) {
    return new PdfEngineError('CANCELLED', msg || `${context} cancelled.`, { cause: err });
  }
  if (
    lower.includes('password') &&
    (lower.includes('incorrect') || lower.includes('invalid') || lower.includes('wrong'))
  ) {
    return new PdfEngineError('INVALID_PASSWORD', 'The supplied PDF password is incorrect.', { cause: err });
  }
  if (
    lower.includes('password') ||
    lower.includes('encrypted') ||
    lower.includes('need password')
  ) {
    return new PdfEngineError('PASSWORD_REQUIRED', 'This PDF is password-protected.', { cause: err });
  }
  if (
    lower.includes('invalid pdf') ||
    lower.includes('invalidpdf') ||
    lower.includes('missing pdf') ||
    lower.includes('corrupt') ||
    lower.includes('malformed') ||
    lower.includes('xref') ||
    lower.includes('unexpected eof') ||
    lower.includes('failed to parse') ||
    lower.includes('no pdf header')
  ) {
    return new PdfEngineError('CORRUPTED_PDF', `Malformed or corrupted PDF during ${context}.`, { cause: err });
  }
  if (lower.includes('out of memory') || lower.includes('allocation') || lower.includes('too large')) {
    return new PdfEngineError('RESOURCE_LIMIT_EXCEEDED', `Resource limit exceeded during ${context}.`, {
      cause: err,
    });
  }
  if (lower.includes('unsupported') || lower.includes('not implemented')) {
    return new PdfEngineError('UNSUPPORTED_FEATURE', msg || `Unsupported PDF feature during ${context}.`, {
      cause: err,
    });
  }
  return new PdfEngineError('INTERNAL_ERROR', msg || `Unexpected error during ${context}.`, { cause: err });
}

/**
 * Validates raw PDF byte buffers before handing them to pdf.js or pdf-lib.
 * ISO 32000-2 §7.5.2 allows `%PDF-` to appear anywhere within the first 1024 bytes.
 */
export function validatePdfBytes(bytes: Uint8Array, label = 'document'): void {
  if (!(bytes instanceof Uint8Array) || bytes.byteLength === 0) {
    throw new PdfEngineError('INVALID_INPUT', `The ${label} is empty.`);
  }
  if (bytes.byteLength > PDF_LIMITS.maxInputBytes) {
    throw new PdfEngineError(
      'RESOURCE_LIMIT_EXCEEDED',
      `The ${label} exceeds the maximum allowed size (${PDF_LIMITS.maxInputBytes} bytes).`
    );
  }
  const scanLen = Math.min(bytes.byteLength, 1024);
  let foundHeader = false;
  for (let i = 0; i <= scanLen - 5; i++) {
    if (
      bytes[i] === 0x25 && // %
      bytes[i + 1] === 0x50 && // P
      bytes[i + 2] === 0x44 && // D
      bytes[i + 3] === 0x46 && // F
      bytes[i + 4] === 0x2d // -
    ) {
      foundHeader = true;
      break;
    }
  }
  if (!foundHeader) {
    throw new PdfEngineError(
      'CORRUPTED_PDF',
      `The ${label} does not contain a valid %PDF- header within the first 1024 bytes.`
    );
  }
}

/**
 * Bounded head/tail scan for PDF `/Encrypt` dictionary marker.
 * Avoids scanning multi-hundred-MB streams into JS strings.
 */
export function hasPdfEncryptMarker(bytes: Uint8Array): boolean {
  const win = PDF_LIMITS.encryptScanWindowBytes;
  const marker = '/Encrypt';
  const decodeAscii = (slice: Uint8Array): string => {
    let out = '';
    const step = 32768;
    for (let i = 0; i < slice.length; i += step) {
      const end = Math.min(slice.length, i + step);
      const chars = new Array<number>(end - i);
      for (let j = i; j < end; j++) {
        chars[j - i] = slice[j];
      }
      out += String.fromCharCode(...chars);
    }
    return out;
  };
  if (bytes.byteLength <= win * 2) {
    return decodeAscii(bytes).includes(marker);
  }
  return (
    decodeAscii(bytes.subarray(0, win)).includes(marker) ||
    decodeAscii(bytes.subarray(bytes.byteLength - win)).includes(marker)
  );
}

export function clampFinite(value: number, min: number, max: number, fallback: number): number {
  if (!Number.isFinite(value)) return fallback;
  return Math.max(min, Math.min(max, value));
}

/**
 * Clamps requested raster canvas dimensions to avoid OOM crashes on huge page boxes or extreme zooms.
 */
export function clampCanvasDimensions(
  width: number,
  height: number,
  maxDim: number = PDF_LIMITS.maxCanvasDimension,
  maxPixels: number = PDF_LIMITS.maxCanvasPixels
): { width: number; height: number; clampedScaleFactor: number } {
  const safeW = Number.isFinite(width) && width > 0 ? width : 1;
  const safeH = Number.isFinite(height) && height > 0 ? height : 1;
  let factor = 1;
  if (safeW > maxDim) factor = Math.min(factor, maxDim / safeW);
  if (safeH > maxDim) factor = Math.min(factor, maxDim / safeH);
  const scaledW = safeW * factor;
  const scaledH = safeH * factor;
  const pixels = scaledW * scaledH;
  if (pixels > maxPixels) {
    factor *= Math.sqrt(maxPixels / pixels);
  }
  return {
    width: Math.max(1, Math.round(safeW * factor)),
    height: Math.max(1, Math.round(safeH * factor)),
    clampedScaleFactor: factor,
  };
}

/**
 * Parses hex colors safely without ever yielding NaN RGB components.
 */
export function safeHexToRgb(hex: string) {
  const cleaned = (hex || '').trim().replace(/^#/, '');
  if (/^[0-9a-fA-F]{3}$/.test(cleaned)) {
    const r = parseInt(cleaned[0] + cleaned[0], 16) / 255;
    const g = parseInt(cleaned[1] + cleaned[1], 16) / 255;
    const b = parseInt(cleaned[2] + cleaned[2], 16) / 255;
    return rgb(r, g, b);
  }
  if (/^[0-9a-fA-F]{6}$/.test(cleaned)) {
    const r = parseInt(cleaned.slice(0, 2), 16) / 255;
    const g = parseInt(cleaned.slice(2, 4), 16) / 255;
    const b = parseInt(cleaned.slice(4, 6), 16) / 255;
    return rgb(r, g, b);
  }
  return rgb(0.08, 0.48, 0.95);
}

export function safeWinAnsi(text: string): string {
  return (text || '').replace(/[^\x20-\x7E\xA0-\xFF]/g, '?');
}

/**
 * Chunked binary -> base64 encoder avoiding O(N^2) single-character string concatenation
 * and stack overflows from spreading oversized arrays.
 */
export function bytesToBase64Chunked(bytes: Uint8Array, chunkSize = 0x8000): string {
  if (bytes.byteLength === 0) return '';
  const safeChunk = Math.max(1024, Math.min(chunkSize, 0x8000));
  const chunks: string[] = [];
  for (let i = 0; i < bytes.byteLength; i += safeChunk) {
    const slice = bytes.subarray(i, Math.min(i + safeChunk, bytes.byteLength));
    // Array.from(slice) avoided; apply on typed array subarray is stack-safe up to 32 KiB.
    chunks.push(String.fromCharCode.apply(null, slice as unknown as number[]));
  }
  return btoa(chunks.join(''));
}

export interface PdfJsLikePage {
  getTextContent(): Promise<{ items: Array<{ str?: string; hasEOL?: boolean }> }>;
  cleanup(): void;
}

export interface PdfJsLikeDocument {
  readonly numPages: number;
  getPage(pageNumber: number): Promise<PdfJsLikePage>;
  destroy(): Promise<void>;
}

export function normalizePageTextItems(items: Array<{ str?: string; hasEOL?: boolean }>): string {
  const parts: string[] = [];
  let len = 0;
  for (const item of items) {
    if (typeof item.str === 'string') {
      const remaining = PDF_LIMITS.maxPageTextChars - len;
      if (remaining <= 0) break;
      const chunk = item.str.length > remaining ? item.str.slice(0, remaining) : item.str;
      parts.push(chunk);
      len += chunk.length;
      if (len < PDF_LIMITS.maxPageTextChars) {
        parts.push(item.hasEOL ? '\n' : ' ');
        len += 1;
      }
    }
  }
  return parts
    .join('')
    .replace(/[ \t]+/g, ' ')
    .replace(/\n\s*\n+/g, '\n\n')
    .trim();
}

export async function extractSinglePageText(
  doc: PdfJsLikeDocument,
  pageIndex: number,
  token?: CancellationLike
): Promise<string> {
  checkCancelled(token);
  if (doc.numPages <= 0 || pageIndex < 0 || pageIndex >= doc.numPages) {
    return '';
  }
  const page = await doc.getPage(pageIndex + 1);
  try {
    checkCancelled(token);
    const tc = await page.getTextContent();
    return normalizePageTextItems(tc.items);
  } finally {
    page.cleanup();
  }
}

export async function extractAllPageTexts(
  doc: PdfJsLikeDocument,
  token?: CancellationLike
): Promise<string[]> {
  const total = Math.min(doc.numPages, PDF_LIMITS.maxPagesPerOperation);
  const texts: string[] = new Array(total);
  for (let i = 0; i < total; i++) {
    texts[i] = await extractSinglePageText(doc, i, token);
  }
  return texts;
}

export interface CoreSearchHit {
  page: number; // 0-indexed
  snippet: string;
  matchIndexInPage: number;
}

export function searchPageTexts(
  texts: readonly string[],
  query: string,
  maxHits: number = PDF_LIMITS.maxSearchHits,
  token?: CancellationLike
): CoreSearchHit[] {
  const q = query.trim().toLowerCase();
  if (!q) return [];
  const cap = Math.max(1, Math.min(maxHits, PDF_LIMITS.maxSearchHits));
  const hits: CoreSearchHit[] = [];
  for (let page = 0; page < texts.length; page++) {
    checkCancelled(token);
    const text = texts[page];
    const lower = text.toLowerCase();
    let idx = 0;
    let count = 0;
    while (idx < lower.length) {
      const found = lower.indexOf(q, idx);
      if (found === -1) break;
      const start = Math.max(0, found - 32);
      const end = Math.min(text.length, found + q.length + 32);
      const snippet = `${start > 0 ? '…' : ''}${text.slice(start, end).replace(/\s+/g, ' ')}${end < text.length ? '…' : ''}`;
      hits.push({ page, snippet, matchIndexInPage: count });
      if (hits.length >= cap) return hits;
      count++;
      idx = found + Math.max(1, q.length);
    }
  }
  return hits;
}

export async function createPdfFromTextCore(
  title: string,
  body: string,
  token?: CancellationLike
): Promise<Uint8Array> {
  checkCancelled(token);
  const pdf = await PDFDocument.create();
  const font = await pdf.embedFont(StandardFonts.Helvetica);
  const bold = await pdf.embedFont(StandardFonts.HelveticaBold);
  const pageWidth = 612;
  const pageHeight = 792;
  const margin = 56;
  const maxWidth = pageWidth - margin * 2;
  const fontSize = 11.5;
  const lineHeight = 16.5;

  let page = pdf.addPage([pageWidth, pageHeight]);
  let y = pageHeight - margin;

  if (title.trim()) {
    page.drawText(safeWinAnsi(title.trim().slice(0, 120)), {
      x: margin,
      y,
      size: 18,
      font: bold,
      color: rgb(0.12, 0.12, 0.12),
    });
    y -= 32;
  }

  const paragraphs = (body || '').replace(/\r\n/g, '\n').split('\n');
  for (const para of paragraphs) {
    checkCancelled(token);
    if (!para.trim()) {
      y -= lineHeight * 0.7;
      if (y < margin) {
        if (pdf.getPageCount() >= PDF_LIMITS.maxPagesPerOperation) break;
        page = pdf.addPage([pageWidth, pageHeight]);
        y = pageHeight - margin;
      }
      continue;
    }
    const words = para.split(/\s+/);
    let line = '';
    for (const word of words) {
      const safeWord = safeWinAnsi(word);
      const candidate = line ? `${line} ${safeWord}` : safeWord;
      const width = font.widthOfTextAtSize(candidate, fontSize);
      if (width > maxWidth && line) {
        if (y < margin) {
          if (pdf.getPageCount() >= PDF_LIMITS.maxPagesPerOperation) break;
          page = pdf.addPage([pageWidth, pageHeight]);
          y = pageHeight - margin;
        }
        page.drawText(line, {
          x: margin,
          y,
          size: fontSize,
          font,
          color: rgb(0.15, 0.15, 0.15),
        });
        y -= lineHeight;
        line = safeWord;
      } else {
        line = candidate;
      }
    }
    if (line) {
      if (y < margin) {
        if (pdf.getPageCount() >= PDF_LIMITS.maxPagesPerOperation) break;
        page = pdf.addPage([pageWidth, pageHeight]);
        y = pageHeight - margin;
      }
      page.drawText(line, {
        x: margin,
        y,
        size: fontSize,
        font,
        color: rgb(0.15, 0.15, 0.15),
      });
      y -= lineHeight;
    }
  }

  return pdf.save();
}

export async function combinePdfsCore(
  byteList: Uint8Array[],
  token?: CancellationLike
): Promise<Uint8Array> {
  if (!Array.isArray(byteList) || byteList.length === 0) {
    throw new PdfEngineError('INVALID_INPUT', 'Provide at least one PDF document to combine.');
  }
  if (byteList.length > PDF_LIMITS.maxCombineDocs) {
    throw new PdfEngineError(
      'RESOURCE_LIMIT_EXCEEDED',
      `Cannot combine more than ${PDF_LIMITS.maxCombineDocs} documents at once.`
    );
  }
  const out = await PDFDocument.create();
  let totalPages = 0;
  for (let i = 0; i < byteList.length; i++) {
    checkCancelled(token);
    const b = byteList[i];
    validatePdfBytes(b, `input PDF #${i + 1}`);
    try {
      const src = await PDFDocument.load(b, { ignoreEncryption: true });
      const indices = src.getPageIndices();
      if (totalPages + indices.length > PDF_LIMITS.maxPagesPerOperation) {
        throw new PdfEngineError(
          'RESOURCE_LIMIT_EXCEEDED',
          `Combined document exceeds the ${PDF_LIMITS.maxPagesPerOperation}-page limit.`
        );
      }
      const copied = await out.copyPages(src, indices);
      for (const p of copied) out.addPage(p);
      totalPages += copied.length;
    } catch (err) {
      throw normalizePdfError(err, `combine input #${i + 1}`);
    }
  }
  return out.save();
}

export type CorePagePlanItem =
  | { kind: 'source'; sourceIndex: number; rotateDelta: number }
  | { kind: 'blank' };

export async function applyOrganizePlanCore(
  bytes: Uint8Array,
  plan: CorePagePlanItem[],
  token?: CancellationLike
): Promise<Uint8Array> {
  validatePdfBytes(bytes);
  if (!Array.isArray(plan) || plan.length === 0) {
    throw new PdfEngineError('INVALID_INPUT', 'Organize plan must contain at least one page.');
  }
  if (plan.length > PDF_LIMITS.maxPagesPerOperation) {
    throw new PdfEngineError(
      'RESOURCE_LIMIT_EXCEEDED',
      `Organize plan exceeds the ${PDF_LIMITS.maxPagesPerOperation}-page limit.`
    );
  }
  try {
    const src = await PDFDocument.load(bytes, { ignoreEncryption: true });
    const srcCount = src.getPageCount();
    const out = await PDFDocument.create();
    const refSize = srcCount > 0 ? src.getPage(0).getSize() : { width: 612, height: 792 };

    for (const item of plan) {
      checkCancelled(token);
      if (item.kind === 'blank') {
        out.addPage([refSize.width, refSize.height]);
      } else {
        if (
          !Number.isInteger(item.sourceIndex) ||
          item.sourceIndex < 0 ||
          item.sourceIndex >= srcCount
        ) {
          throw new PdfEngineError(
            'INVALID_INPUT',
            `Page index ${item.sourceIndex} is out of bounds for a ${srcCount}-page document.`
          );
        }
        const [copied] = await out.copyPages(src, [item.sourceIndex]);
        const delta = Number.isFinite(item.rotateDelta) ? Math.round(item.rotateDelta) : 0;
        if (delta !== 0) {
          const current = copied.getRotation().angle;
          copied.setRotation(degrees(((current + delta) % 360 + 360) % 360));
        }
        out.addPage(copied);
      }
    }
    return out.save();
  } catch (err) {
    throw normalizePdfError(err, 'organize pages');
  }
}

export async function cropPdfPagesCore(
  bytes: Uint8Array,
  marginsPct: { top: number; right: number; bottom: number; left: number },
  targetPageIndex: number | null,
  token?: CancellationLike
): Promise<Uint8Array> {
  validatePdfBytes(bytes);
  checkCancelled(token);
  try {
    const pdf = await PDFDocument.load(bytes, { ignoreEncryption: true });
    const count = pdf.getPageCount();
    if (count === 0) {
      throw new PdfEngineError('CORRUPTED_PDF', 'Document contains no pages.');
    }
    const indices =
      targetPageIndex === null
        ? pdf.getPageIndices()
        : [Math.max(0, Math.min(Math.trunc(targetPageIndex), count - 1))];

    const top = clampFinite(marginsPct.top, 0, 45, 0);
    const right = clampFinite(marginsPct.right, 0, 45, 0);
    const bottom = clampFinite(marginsPct.bottom, 0, 45, 0);
    const left = clampFinite(marginsPct.left, 0, 45, 0);

    for (const idx of indices) {
      checkCancelled(token);
      const page = pdf.getPage(idx);
      const media = page.getMediaBox();
      const dxLeft = (media.width * left) / 100;
      const dxRight = (media.width * right) / 100;
      const dyTop = (media.height * top) / 100;
      const dyBottom = (media.height * bottom) / 100;
      const newX = media.x + dxLeft;
      const newY = media.y + dyBottom;
      const newW = Math.max(50, media.width - dxLeft - dxRight);
      const newH = Math.max(50, media.height - dyTop - dyBottom);
      page.setCropBox(newX, newY, newW, newH);
    }
    return pdf.save();
  } catch (err) {
    throw normalizePdfError(err, 'crop pages');
  }
}

export async function exportPdfWithAnnotationsCore(
  bytes: Uint8Array,
  annotations: DocAnnotations,
  decodeImageDataUrl?: (dataUrl: string) => Promise<{ bytes: Uint8Array; isPng: boolean }>,
  token?: CancellationLike
): Promise<Uint8Array> {
  validatePdfBytes(bytes);
  checkCancelled(token);

  const shapes = annotations.shapes ?? [];
  const attachments = annotations.attachments ?? [];
  const audioNotes = annotations.audioNotes ?? [];

  const totalCount =
    annotations.inks.length +
    annotations.markups.length +
    annotations.comments.length +
    annotations.texts.length +
    annotations.fillSigns.length +
    shapes.length +
    attachments.length +
    audioNotes.length;
  if (totalCount === 0) return bytes.slice();
  if (totalCount > PDF_LIMITS.maxAnnotationsPerExport) {
    throw new PdfEngineError(
      'RESOURCE_LIMIT_EXCEEDED',
      `Annotation count (${totalCount}) exceeds the ${PDF_LIMITS.maxAnnotationsPerExport} export limit.`
    );
  }

  try {
    const pdf = await PDFDocument.load(bytes, { ignoreEncryption: true });
    const font = await pdf.embedFont(StandardFonts.Helvetica);
    const bold = await pdf.embedFont(StandardFonts.HelveticaBold);
    const pageCount = pdf.getPageCount();

    const cropCache = new Map<number, { page: ReturnType<PDFDocument['getPage']>; x0: number; y0: number; w: number; h: number }>();
    const getCrop = (pageIdx: number) => {
      const cached = cropCache.get(pageIdx);
      if (cached) return cached;
      const page = pdf.getPage(pageIdx);
      const crop = page.getCropBox();
      const entry = { page, x0: crop.x, y0: crop.y, w: crop.width, h: crop.height };
      cropCache.set(pageIdx, entry);
      return entry;
    };

    for (const m of annotations.markups) {
      checkCancelled(token);
      if (!Number.isInteger(m.page) || m.page < 0 || m.page >= pageCount) continue;
      const { page, x0, y0, w, h } = getCrop(m.page);
      const color = safeHexToRgb(m.color);
      const rx = x0 + clampFinite(m.x, 0, 1, 0) * w;
      const rw = Math.max(2, clampFinite(m.w, 0, 1, 0.1) * w);
      const rh = Math.max(2, clampFinite(m.h, 0, 1, 0.02) * h);
      const ryTop = y0 + (1 - clampFinite(m.y, 0, 1, 0)) * h;
      const opacity = clampFinite(m.opacity, 0.1, 1, 0.35);
      if (m.kind === 'highlight') {
        page.drawRectangle({
          x: rx,
          y: ryTop - rh,
          width: rw,
          height: rh,
          color,
          opacity: Math.max(0.15, Math.min(0.6, opacity)),
        });
      } else if (m.kind === 'underline') {
        page.drawLine({
          start: { x: rx, y: ryTop - rh },
          end: { x: rx + rw, y: ryTop - rh },
          thickness: 1.5,
          color,
          opacity,
        });
      } else if (m.kind === 'squiggly') {
        const yBase = ryTop - rh + 1;
        const step = 4;
        const amp = 1.6;
        const maxSteps = Math.min(200, Math.max(2, Math.floor(rw / step)));
        const actualStep = rw / maxSteps;
        for (let i = 0; i < maxSteps; i++) {
          const sx = rx + i * actualStep;
          const ex = sx + actualStep;
          const sy = yBase + (i % 2 === 0 ? -amp : amp);
          const ey = yBase + (i % 2 === 0 ? amp : -amp);
          page.drawLine({
            start: { x: sx, y: sy },
            end: { x: ex, y: ey },
            thickness: 1.25,
            color,
            opacity,
          });
        }
      } else {
        page.drawLine({
          start: { x: rx, y: ryTop - rh / 2 },
          end: { x: rx + rw, y: ryTop - rh / 2 },
          thickness: 1.5,
          color,
          opacity,
        });
      }
    }

    for (const ink of annotations.inks) {
      checkCancelled(token);
      if (!Number.isInteger(ink.page) || ink.page < 0 || ink.page >= pageCount || ink.points.length < 2) {
        continue;
      }
      const { page, x0, y0, w, h } = getCrop(ink.page);
      const color = safeHexToRgb(ink.color);
      const thickness = clampFinite(ink.width, 0.5, 40, 2);
      const opacity = clampFinite(ink.opacity, 0.05, 1, 1);
      const pointCap = Math.min(ink.points.length, PDF_LIMITS.maxInkPointsPerStroke);
      for (let i = 1; i < pointCap; i++) {
        const a = ink.points[i - 1];
        const b = ink.points[i];
        page.drawLine({
          start: {
            x: x0 + clampFinite(a.x, 0, 1, 0) * w,
            y: y0 + (1 - clampFinite(a.y, 0, 1, 0)) * h,
          },
          end: {
            x: x0 + clampFinite(b.x, 0, 1, 0) * w,
            y: y0 + (1 - clampFinite(b.y, 0, 1, 0)) * h,
          },
          thickness,
          color,
          opacity,
        });
      }
    }

    for (const t of annotations.texts) {
      checkCancelled(token);
      if (!Number.isInteger(t.page) || t.page < 0 || t.page >= pageCount || !t.text.trim()) continue;
      const { page, x0, y0, w, h } = getCrop(t.page);
      const size = clampFinite(t.fontSize, 6, 144, 14);
      page.drawText(safeWinAnsi(t.text), {
        x: x0 + clampFinite(t.x, 0, 1, 0) * w,
        y: y0 + (1 - clampFinite(t.y, 0, 1, 0)) * h - size,
        size,
        font,
        color: safeHexToRgb(t.color),
      });
    }

    for (const c of annotations.comments) {
      checkCancelled(token);
      if (!Number.isInteger(c.page) || c.page < 0 || c.page >= pageCount) continue;
      const { page, x0, y0, w, h } = getCrop(c.page);
      const cx = x0 + clampFinite(c.x, 0, 1, 0) * w;
      const cy = y0 + (1 - clampFinite(c.y, 0, 1, 0)) * h;
      page.drawCircle({
        x: cx,
        y: cy,
        size: 9,
        color: rgb(0.95, 0.66, 0.23),
        borderColor: rgb(0.45, 0.29, 0.05),
        borderWidth: 1,
      });
      page.drawText('!', {
        x: cx - 2,
        y: cy - 3.5,
        size: 10,
        font: bold,
        color: rgb(0.2, 0.12, 0.02),
      });
    }

    for (const fs of annotations.fillSigns) {
      checkCancelled(token);
      if (!Number.isInteger(fs.page) || fs.page < 0 || fs.page >= pageCount) continue;
      const { page, x0, y0, w, h } = getCrop(fs.page);
      const px = x0 + clampFinite(fs.x, 0, 1, 0) * w;
      const py = y0 + (1 - clampFinite(fs.y, 0, 1, 0)) * h;
      const color = safeHexToRgb(fs.color);
      if (fs.kind === 'text') {
        const size = clampFinite(fs.fontSize ?? 13, 6, 96, 13);
        page.drawText(safeWinAnsi(fs.value), { x: px, y: py - size, size, font, color });
      } else if (fs.kind === 'check') {
        page.drawLine({ start: { x: px, y: py - 7 }, end: { x: px + 4, y: py - 11 }, thickness: 2, color });
        page.drawLine({ start: { x: px + 4, y: py - 11 }, end: { x: px + 11, y: py - 2 }, thickness: 2, color });
      } else if (fs.kind === 'cross') {
        page.drawLine({ start: { x: px, y: py - 2 }, end: { x: px + 10, y: py - 12 }, thickness: 2, color });
        page.drawLine({ start: { x: px + 10, y: py - 2 }, end: { x: px, y: py - 12 }, thickness: 2, color });
      } else if (fs.kind === 'dot') {
        page.drawCircle({ x: px + 4, y: py - 6, size: 4, color });
      } else if (fs.kind === 'signature' && fs.value.startsWith('data:image/') && decodeImageDataUrl) {
        try {
          const { bytes: sigBytes, isPng } = await decodeImageDataUrl(fs.value);
          const img = isPng ? await pdf.embedPng(sigBytes) : await pdf.embedJpg(sigBytes);
          const drawW = clampFinite(fs.width ?? 0.24, 0.02, 0.9, 0.24) * w;
          const drawH = clampFinite(fs.height ?? 0.08, 0.02, 0.9, 0.08) * h;
          page.drawImage(img, { x: px, y: py - drawH, width: drawW, height: drawH });
        } catch {
          // Skip invalid signature image bytes without aborting export.
        }
      }
    }

    for (const s of shapes) {
      checkCancelled(token);
      if (!Number.isInteger(s.page) || s.page < 0 || s.page >= pageCount) continue;
      const { page, x0, y0, w, h } = getCrop(s.page);
      const px0 = x0 + clampFinite(s.x0, 0, 1, 0) * w;
      const py0 = y0 + (1 - clampFinite(s.y0, 0, 1, 0)) * h;
      const px1 = x0 + clampFinite(s.x1, 0, 1, 0) * w;
      const py1 = y0 + (1 - clampFinite(s.y1, 0, 1, 0)) * h;
      const borderColor = safeHexToRgb(s.color);
      const borderWidth = clampFinite(s.strokeWidth, 0.5, 24, 2);
      const opacity = clampFinite(s.opacity, 0.05, 1, 1);

      if (s.kind === 'rect') {
        const minX = Math.min(px0, px1);
        const minY = Math.min(py0, py1);
        const rw = Math.max(2, Math.abs(px1 - px0));
        const rh = Math.max(2, Math.abs(py1 - py0));
        page.drawRectangle({
          x: minX,
          y: minY,
          width: rw,
          height: rh,
          borderColor,
          borderWidth,
          borderOpacity: opacity,
          ...(s.fillColor ? { color: safeHexToRgb(s.fillColor), opacity: Math.min(0.45, opacity) } : {}),
        });
      } else if (s.kind === 'ellipse') {
        const cx = (px0 + px1) / 2;
        const cy = (py0 + py1) / 2;
        const xScale = Math.max(2, Math.abs(px1 - px0) / 2);
        const yScale = Math.max(2, Math.abs(py1 - py0) / 2);
        page.drawEllipse({
          x: cx,
          y: cy,
          xScale,
          yScale,
          borderColor,
          borderWidth,
          borderOpacity: opacity,
          ...(s.fillColor ? { color: safeHexToRgb(s.fillColor), opacity: Math.min(0.45, opacity) } : {}),
        });
      } else {
        page.drawLine({
          start: { x: px0, y: py0 },
          end: { x: px1, y: py1 },
          thickness: borderWidth,
          color: borderColor,
          opacity,
        });
        if (s.kind === 'arrow') {
          const angle = Math.atan2(py1 - py0, px1 - px0);
          const headLen = Math.max(8, borderWidth * 4.5);
          const a1 = angle + Math.PI * 0.82;
          const a2 = angle - Math.PI * 0.82;
          page.drawLine({
            start: { x: px1, y: py1 },
            end: { x: px1 + Math.cos(a1) * headLen, y: py1 + Math.sin(a1) * headLen },
            thickness: borderWidth,
            color: borderColor,
            opacity,
          });
          page.drawLine({
            start: { x: px1, y: py1 },
            end: { x: px1 + Math.cos(a2) * headLen, y: py1 + Math.sin(a2) * headLen },
            thickness: borderWidth,
            color: borderColor,
            opacity,
          });
        }
      }
    }

    for (const att of attachments) {
      checkCancelled(token);
      if (!Number.isInteger(att.page) || att.page < 0 || att.page >= pageCount) continue;
      const { page, x0, y0, w, h } = getCrop(att.page);
      const ax = x0 + clampFinite(att.x, 0, 1, 0) * w;
      const ay = y0 + (1 - clampFinite(att.y, 0, 1, 0)) * h;
      page.drawRectangle({
        x: ax - 9,
        y: ay - 9,
        width: 18,
        height: 18,
        color: rgb(0.92, 0.95, 1),
        borderColor: rgb(0.16, 0.42, 0.82),
        borderWidth: 1,
      });
      page.drawText('A', {
        x: ax - 3.5,
        y: ay - 3.5,
        size: 9,
        font: bold,
        color: rgb(0.12, 0.3, 0.62),
      });
      if (att.dataBase64 && typeof atob === 'function') {
        try {
          const bin = atob(att.dataBase64);
          const raw = new Uint8Array(bin.length);
          for (let i = 0; i < bin.length; i++) raw[i] = bin.charCodeAt(i);
          await pdf.attach(raw, att.name || 'attachment.bin', {
            mimeType: att.mime || 'application/octet-stream',
            description: `PdfCraft annotation attachment on page ${att.page + 1}`,
          });
        } catch {
          // Keep visual pin even if browser/runtime rejects embedding raw bytes
        }
      }
    }

    for (const au of audioNotes) {
      checkCancelled(token);
      if (!Number.isInteger(au.page) || au.page < 0 || au.page >= pageCount) continue;
      const { page, x0, y0, w, h } = getCrop(au.page);
      const ux = x0 + clampFinite(au.x, 0, 1, 0) * w;
      const uy = y0 + (1 - clampFinite(au.y, 0, 1, 0)) * h;
      page.drawCircle({
        x: ux,
        y: uy,
        size: 9,
        color: rgb(0.93, 0.91, 1),
        borderColor: rgb(0.42, 0.25, 0.78),
        borderWidth: 1,
      });
      page.drawText('S', {
        x: ux - 3,
        y: uy - 3.5,
        size: 9,
        font: bold,
        color: rgb(0.32, 0.16, 0.64),
      });
    }

    return pdf.save();
  } catch (err) {
    throw normalizePdfError(err, 'export PDF with annotations');
  }
}
