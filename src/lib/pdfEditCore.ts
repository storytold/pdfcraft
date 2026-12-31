import { PDFDocument, StandardFonts, degrees } from 'pdf-lib';
import {
  PDF_LIMITS,
  PdfEngineError,
  checkCancelled,
  clampFinite,
  normalizePdfError,
  safeHexToRgb,
  safeWinAnsi,
  validatePdfBytes,
  type CancellationLike,
} from './pdfCore.ts';
import {
  EDIT_LIMITS,
  assertSaveTargetAllowed,
  expandTemplateTokens,
  formatPageNumberLabel,
  parsePageRanges,
  type EditWorkspaceState,
  type SaveTargetRequest,
  type ValidationReport,
} from '../editor/editModel.ts';

export interface DecodedImagePayload {
  bytes: Uint8Array;
  isPng: boolean;
}

/**
 * Pure base64 data-URL decoder (safe in Node, Bun, and browser without `fetch`).
 */
export function decodeImageDataUrlPure(dataUrl: string): DecodedImagePayload {
  const match = /^data:(image\/(?:png|jpe?g));base64,([A-Za-z0-9+/=]+)$/i.exec(
    (dataUrl || '').trim()
  );
  if (!match) {
    throw new PdfEngineError('INVALID_INPUT', 'Embedded image must be a valid PNG or JPEG data URL.');
  }
  const isPng = match[1].toLowerCase().includes('png');
  const b64 = match[2];
  const binStr = atob(b64);
  if (binStr.length > EDIT_LIMITS.maxImageBytes) {
    throw new PdfEngineError(
      'RESOURCE_LIMIT_EXCEEDED',
      `Embedded image exceeds the ${Math.round(EDIT_LIMITS.maxImageBytes / (1024 * 1024))} MiB limit.`
    );
  }
  const out = new Uint8Array(binStr.length);
  for (let i = 0; i < binStr.length; i++) {
    out[i] = binStr.charCodeAt(i);
  }
  return { bytes: out, isPng };
}

/**
 * Applies the full PC-009 workspace editing state onto an immutable copy of `sourceBytes`:
 * - Page reorder / duplicate / delete / rotate / insert blank
 * - Crop margins
 * - Added text, replacement text-patch overlays, and resized/positioned PNG/JPEG images
 * - Watermark
 * - Headers & footers with `{page}`, `{total}`, `{date}` tokens
 * - Page numbering
 * - Document metadata (title, author, subject, keywords, creator)
 *
 * Original `sourceBytes` is NEVER mutated.
 */
export async function applyEditWorkspaceCore(
  sourceBytes: Uint8Array,
  state: EditWorkspaceState,
  options?: {
    currentPageIndex?: number;
    dateLabel?: string;
    token?: CancellationLike;
  }
): Promise<Uint8Array> {
  validatePdfBytes(sourceBytes);
  checkCancelled(options?.token);

  if (!Array.isArray(state.plan) || state.plan.length === 0) {
    throw new PdfEngineError('INVALID_INPUT', 'A PDF must retain at least one page.');
  }
  if (state.plan.length > PDF_LIMITS.maxPagesPerOperation) {
    throw new PdfEngineError(
      'RESOURCE_LIMIT_EXCEEDED',
      `Edited page count (${state.plan.length}) exceeds the ${PDF_LIMITS.maxPagesPerOperation}-page limit.`
    );
  }
  if (state.objects.length > EDIT_LIMITS.maxObjectsPerDoc) {
    throw new PdfEngineError(
      'RESOURCE_LIMIT_EXCEEDED',
      `Object count (${state.objects.length}) exceeds the ${EDIT_LIMITS.maxObjectsPerDoc} object limit.`
    );
  }

  try {
    const src = await PDFDocument.load(sourceBytes.slice(), { ignoreEncryption: true });
    const srcCount = src.getPageCount();
    const out = await PDFDocument.create();
    const refSize = srcCount > 0 ? src.getPage(0).getSize() : { width: 612, height: 792 };

    // 1. Assemble page plan (reorder, duplicate, delete, rotate, blank)
    for (const item of state.plan) {
      checkCancelled(options?.token);
      if (item.kind === 'blank') {
        const p = out.addPage([refSize.width, refSize.height]);
        const delta = Number.isFinite(item.rotateDelta) ? Math.round(item.rotateDelta) : 0;
        if (delta !== 0) p.setRotation(degrees(((delta % 360) + 360) % 360));
      } else {
        if (
          !Number.isInteger(item.sourceIndex) ||
          item.sourceIndex < 0 ||
          item.sourceIndex >= srcCount
        ) {
          throw new PdfEngineError(
            'INVALID_INPUT',
            `Page index ${item.sourceIndex} is out of bounds for ${srcCount} source pages.`
          );
        }
        const [copied] = await out.copyPages(src, [item.sourceIndex]);
        const delta = Number.isFinite(item.rotateDelta) ? Math.round(item.rotateDelta) : 0;
        if (delta !== 0) {
          const current = copied.getRotation().angle;
          copied.setRotation(degrees((((current + delta) % 360) + 360) % 360));
        }
        out.addPage(copied);
      }
    }

    const totalPages = out.getPageCount();
    const font = await out.embedFont(StandardFonts.Helvetica);
    const bold = await out.embedFont(StandardFonts.HelveticaBold);

    // 2. Apply crop margins across all pages if non-zero
    const top = clampFinite(state.cropAll.top, 0, 40, 0);
    const right = clampFinite(state.cropAll.right, 0, 40, 0);
    const bottom = clampFinite(state.cropAll.bottom, 0, 40, 0);
    const left = clampFinite(state.cropAll.left, 0, 40, 0);
    if (top > 0 || right > 0 || bottom > 0 || left > 0) {
      for (let i = 0; i < totalPages; i++) {
        checkCancelled(options?.token);
        const page = out.getPage(i);
        const media = page.getMediaBox();
        const dxLeft = (media.width * left) / 100;
        const dxRight = (media.width * right) / 100;
        const dyTop = (media.height * top) / 100;
        const dyBottom = (media.height * bottom) / 100;
        page.setCropBox(
          media.x + dxLeft,
          media.y + dyBottom,
          Math.max(50, media.width - dxLeft - dxRight),
          Math.max(50, media.height - dyTop - dyBottom)
        );
      }
    }

    // 3. Draw watermark
    if (state.watermark.enabled && state.watermark.text.trim()) {
      const wmText = safeWinAnsi(
        state.watermark.text.trim().slice(0, EDIT_LIMITS.maxWatermarkTextLen)
      );
      const wmSize = clampFinite(state.watermark.fontSize, 12, 140, 52);
      const wmOpacity = clampFinite(state.watermark.opacity, 0.05, 0.9, 0.2);
      const wmAngle = clampFinite(state.watermark.rotationDeg, -90, 90, 45);
      const wmColor = safeHexToRgb(state.watermark.color);
      const targetIdx =
        state.watermark.scope === 'current'
          ? Math.max(0, Math.min(options?.currentPageIndex ?? 0, totalPages - 1))
          : -1;
      for (let i = 0; i < totalPages; i++) {
        if (targetIdx !== -1 && i !== targetIdx) continue;
        checkCancelled(options?.token);
        const page = out.getPage(i);
        const box = page.getCropBox();
        const textWidth = bold.widthOfTextAtSize(wmText, wmSize);
        const rad = (wmAngle * Math.PI) / 180;
        const cx = box.x + box.width / 2;
        const cy = box.y + box.height / 2;
        page.drawText(wmText, {
          x: cx - (Math.cos(rad) * textWidth) / 2,
          y: cy - (Math.sin(rad) * textWidth) / 2 - wmSize * 0.25,
          size: wmSize,
          font: bold,
          color: wmColor,
          opacity: wmOpacity,
          rotate: degrees(wmAngle),
        });
      }
    }

    // 4. Draw headers & footers
    if (state.headerFooter.enabled) {
      const hf = state.headerFooter;
      const hfSize = clampFinite(hf.fontSize, 7, 18, 9);
      const hfColor = safeHexToRgb(hf.color);
      const margin = clampFinite(hf.marginPt, 10, 72, 26);
      for (let i = 0; i < totalPages; i++) {
        if (hf.skipFirstPage && i === 0) continue;
        checkCancelled(options?.token);
        const page = out.getPage(i);
        const box = page.getCropBox();
        const pageNo = i + 1;
        const drawSlot = (raw: string, y: number, align: 'left' | 'center' | 'right') => {
          const text = safeWinAnsi(
            expandTemplateTokens(raw, pageNo, totalPages, options?.dateLabel).slice(
              0,
              EDIT_LIMITS.maxHeaderFooterLen
            )
          );
          if (!text.trim()) return;
          const tw = font.widthOfTextAtSize(text, hfSize);
          const x =
            align === 'left'
              ? box.x + margin
              : align === 'right'
                ? box.x + box.width - margin - tw
                : box.x + (box.width - tw) / 2;
          page.drawText(text, { x, y, size: hfSize, font, color: hfColor });
        };
        const topY = box.y + box.height - margin;
        const botY = box.y + margin - hfSize * 0.35;
        drawSlot(hf.headerLeft, topY, 'left');
        drawSlot(hf.headerCenter, topY, 'center');
        drawSlot(hf.headerRight, topY, 'right');
        drawSlot(hf.footerLeft, botY, 'left');
        drawSlot(hf.footerCenter, botY, 'center');
        drawSlot(hf.footerRight, botY, 'right');
      }
    }

    // 5. Draw page numbers
    if (state.pageNumbers.enabled) {
      const pn = state.pageNumbers;
      const pnSize = clampFinite(pn.fontSize, 7, 18, 9);
      const pnColor = safeHexToRgb(pn.color);
      const startNum = Number.isFinite(pn.startNumber) ? Math.max(1, Math.trunc(pn.startNumber)) : 1;
      for (let i = 0; i < totalPages; i++) {
        if (pn.skipFirstPage && i === 0) continue;
        checkCancelled(options?.token);
        const page = out.getPage(i);
        const box = page.getCropBox();
        const label = safeWinAnsi(formatPageNumberLabel(pn, startNum + i, startNum + totalPages - 1));
        const tw = font.widthOfTextAtSize(label, pnSize);
        const padX = 28;
        const padY = 18;
        const x = pn.position.includes('left')
          ? box.x + padX
          : pn.position.includes('right')
            ? box.x + box.width - padX - tw
            : box.x + (box.width - tw) / 2;
        const y = pn.position.startsWith('top') ? box.y + box.height - padY - pnSize * 0.5 : box.y + padY;
        page.drawText(label, { x, y, size: pnSize, font, color: pnColor });
      }
    }

    // 6. Draw added text, overlay text-patches, and embedded images
    for (const obj of state.objects) {
      checkCancelled(options?.token);
      if (!Number.isInteger(obj.pageIndex) || obj.pageIndex < 0 || obj.pageIndex >= totalPages) {
        continue;
      }
      const page = out.getPage(obj.pageIndex);
      const box = page.getCropBox();
      const x = box.x + clampFinite(obj.x, 0, 1, 0.1) * box.width;
      const w = Math.max(8, clampFinite(obj.w, 0.02, 1, 0.25) * box.width);
      const h = Math.max(8, clampFinite(obj.h, 0.015, 1, 0.08) * box.height);
      const yTop = box.y + (1 - clampFinite(obj.y, 0, 1, 0.1)) * box.height;
      const opacity = clampFinite(obj.opacity, 0.05, 1, 1);

      if (obj.kind === 'image') {
        if (!obj.dataUrl) continue;
        try {
          const { bytes: imgBytes, isPng } = decodeImageDataUrlPure(obj.dataUrl);
          const embedded = isPng ? await out.embedPng(imgBytes) : await out.embedJpg(imgBytes);
          page.drawImage(embedded, {
            x,
            y: yTop - h,
            width: w,
            height: h,
            opacity,
          });
        } catch {
          // Skip invalid image bytes without corrupting entire save
        }
      } else {
        if (obj.kind === 'text_patch') {
          page.drawRectangle({
            x,
            y: yTop - h,
            width: w,
            height: h,
            color: safeHexToRgb(obj.backgroundColor),
            opacity: 1,
          });
        }
        const safeText = safeWinAnsi(obj.text);
        if (!safeText.trim()) continue;
        const size = clampFinite(obj.fontSize, 6, 96, 13);
        const fnt = obj.bold ? bold : font;
        const lineHeight = size * 1.25;
        const lines = safeText.split(/\r?\n/);
        let curY = yTop - size;
        for (const line of lines) {
          if (curY < yTop - h - size * 0.25) break;
          page.drawText(line, {
            x: obj.kind === 'text_patch' ? x + 2 : x,
            y: curY,
            size,
            font: fnt,
            color: safeHexToRgb(obj.color),
            opacity,
          });
          curY -= lineHeight;
        }
      }
    }

    // 7. Apply metadata (trimmed & bounded)
    const meta = state.metadata;
    if (meta.title.trim()) out.setTitle(meta.title.trim().slice(0, EDIT_LIMITS.maxMetadataFieldLen));
    if (meta.author.trim()) out.setAuthor(meta.author.trim().slice(0, EDIT_LIMITS.maxMetadataFieldLen));
    if (meta.subject.trim()) out.setSubject(meta.subject.trim().slice(0, EDIT_LIMITS.maxMetadataFieldLen));
    if (meta.keywords.trim()) {
      const kwList = meta.keywords
        .split(',')
        .map((k) => k.trim())
        .filter(Boolean)
        .slice(0, 32);
      if (kwList.length > 0) out.setKeywords(kwList);
    }
    if (meta.creator.trim()) {
      out.setCreator(meta.creator.trim().slice(0, EDIT_LIMITS.maxMetadataFieldLen));
    }
    out.setModificationDate(new Date());

    return await out.save();
  } catch (err) {
    throw normalizePdfError(err, 'apply edit workspace');
  }
}

/**
 * Splits a PDF into multiple validated PDFs according to a 1-indexed range expression (e.g. `"1-2, 3-4"`).
 */
export async function splitPdfByRangesCore(
  sourceBytes: Uint8Array,
  rangeSpec: string,
  baseName: string,
  token?: CancellationLike
): Promise<Array<{ name: string; bytes: Uint8Array; pageCount: number }>> {
  validatePdfBytes(sourceBytes);
  checkCancelled(token);
  const src = await PDFDocument.load(sourceBytes.slice(), { ignoreEncryption: true });
  const total = src.getPageCount();
  const parsed = parsePageRanges(rangeSpec, total);
  if (!parsed.ok) {
    throw new PdfEngineError('INVALID_INPUT', parsed.error);
  }
  const stem = (baseName || 'document.pdf').replace(/\.pdf$/i, '');
  const outputs: Array<{ name: string; bytes: Uint8Array; pageCount: number }> = [];
  for (const r of parsed.ranges) {
    checkCancelled(optionsToken(token));
    const partDoc = await PDFDocument.create();
    const copied = await partDoc.copyPages(src, r.pageIndices);
    for (const p of copied) partDoc.addPage(p);
    const bytes = await partDoc.save();
    outputs.push({
      name: `${stem} (${r.label}).pdf`,
      bytes,
      pageCount: copied.length,
    });
  }
  return outputs;
}

function optionsToken(t?: CancellationLike): CancellationLike | undefined {
  return t;
}

/**
 * Extracts selected 0-indexed pages into a new standalone PDF without modifying the source.
 */
export async function extractPdfPagesCore(
  sourceBytes: Uint8Array,
  pageIndices: readonly number[],
  token?: CancellationLike
): Promise<Uint8Array> {
  validatePdfBytes(sourceBytes);
  checkCancelled(token);
  if (!pageIndices || pageIndices.length === 0) {
    throw new PdfEngineError('INVALID_INPUT', 'Select at least one page to extract.');
  }
  const src = await PDFDocument.load(sourceBytes.slice(), { ignoreEncryption: true });
  const count = src.getPageCount();
  const validIndices = pageIndices.filter((i) => Number.isInteger(i) && i >= 0 && i < count);
  if (validIndices.length === 0) {
    throw new PdfEngineError('INVALID_INPUT', 'Selected pages are out of bounds.');
  }
  const out = await PDFDocument.create();
  const copied = await out.copyPages(src, validIndices);
  for (const p of copied) out.addPage(p);
  return out.save();
}

/**
 * Reads existing document metadata safely for populating the Edit Workspace Metadata tab.
 */
export async function readPdfMetadataCore(sourceBytes: Uint8Array): Promise<{
  title: string;
  author: string;
  subject: string;
  keywords: string;
  creator: string;
  pageCount: number;
}> {
  validatePdfBytes(sourceBytes);
  const doc = await PDFDocument.load(sourceBytes.slice(), { ignoreEncryption: true });
  return {
    title: doc.getTitle() ?? '',
    author: doc.getAuthor() ?? '',
    subject: doc.getSubject() ?? '',
    keywords: doc.getKeywords() ?? '',
    creator: doc.getCreator() ?? '',
    pageCount: doc.getPageCount(),
  };
}

/**
 * Post-save structural integrity validator executed inside every transactional save.
 * Re-parses the saved bytes from scratch to verify header, xref/table readability, and page count.
 */
export async function validateSavedPdfBytes(
  savedBytes: Uint8Array,
  expectedPageCount?: number
): Promise<ValidationReport> {
  const errors: string[] = [];
  const warnings: string[] = [];
  let headerValid = false;
  let pageCount = 0;

  try {
    validatePdfBytes(savedBytes, 'saved PDF');
    headerValid = true;
  } catch (err) {
    errors.push(err instanceof Error ? err.message : 'Invalid PDF header or empty output.');
    return {
      ok: false,
      pageCount: 0,
      byteLength: savedBytes?.byteLength ?? 0,
      headerValid: false,
      errors,
      warnings,
    };
  }

  try {
    const reopened = await PDFDocument.load(savedBytes.slice(), { ignoreEncryption: false });
    pageCount = reopened.getPageCount();
    if (pageCount <= 0) {
      errors.push('Saved PDF contains zero readable pages.');
    }
    if (expectedPageCount !== undefined && pageCount !== expectedPageCount) {
      errors.push(
        `Page count mismatch after save: expected ${expectedPageCount}, reopened ${pageCount}.`
      );
    }
  } catch (err) {
    errors.push(
      `Saved PDF failed reopen integrity check: ${err instanceof Error ? err.message : String(err)}`
    );
  }

  if (savedBytes.byteLength < 100) {
    warnings.push('Output file is unusually small; verify page content visually.');
  }

  return {
    ok: errors.length === 0,
    pageCount,
    byteLength: savedBytes.byteLength,
    headerValid,
    errors,
    warnings,
  };
}

/**
 * Transactional save helper:
 * 1. Enforces explicit overwrite confirmation when `mode === 'overwrite_source'`.
 * 2. Executes `buildBytes()` against a clean copy of the source (never mutates in place).
 * 3. Validates the output by re-opening it before allowing commit.
 * 4. Calls `commit(name, bytes, mode)` only if validation passes!
 */
export async function executeTransactionalPdfSave(params: {
  request: SaveTargetRequest;
  expectedPageCount: number;
  buildBytes: () => Promise<Uint8Array>;
  commit: (targetName: string, bytes: Uint8Array, mode: 'save_copy' | 'overwrite_source') => Promise<void>;
}): Promise<{ targetName: string; mode: 'save_copy' | 'overwrite_source'; report: ValidationReport }> {
  const target = assertSaveTargetAllowed(params.request);
  const bytes = await params.buildBytes();
  const report = await validateSavedPdfBytes(bytes, params.expectedPageCount);
  if (!report.ok) {
    throw new PdfEngineError(
      'CORRUPTED_PDF',
      `Transactional save aborted — validation failed: ${report.errors.join(' ')}`
    );
  }
  await params.commit(target.targetName, bytes, target.mode);
  return { targetName: target.targetName, mode: target.mode, report };
}
