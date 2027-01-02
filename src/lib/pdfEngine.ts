import * as pdfjsLib from 'pdfjs-dist';
import pdfjsWorker from 'pdfjs-dist/build/pdf.worker.mjs?url';
import { PDFDocument } from 'pdf-lib';
import type { DocAnnotations } from '../types';
import {
  PDF_LIMITS,
  PdfEngineError,
  applyOrganizePlanCore,
  checkCancelled,
  clampCanvasDimensions,
  clampFinite,
  combinePdfsCore,
  createPdfFromTextCore,
  cropPdfPagesCore,
  exportPdfWithAnnotationsCore,
  extractAllPageTexts,
  normalizePdfError,
  searchPageTexts,
  validatePdfBytes,
  type CancellationLike,
  type CorePagePlanItem,
  type PdfJsLikeDocument,
} from './pdfCore';

pdfjsLib.GlobalWorkerOptions.workerSrc = pdfjsWorker;

export { PDF_LIMITS, PdfEngineError, validatePdfBytes, normalizePdfError };

export function cloneBytes(bytes: Uint8Array): Uint8Array {
  return bytes.slice();
}

export async function openPdfJsDoc(bytes: Uint8Array, password?: string) {
  validatePdfBytes(bytes);
  try {
    const loadingTask = pdfjsLib.getDocument({
      data: cloneBytes(bytes),
      password,
    });
    return await loadingTask.promise;
  } catch (err) {
    throw normalizePdfError(err, 'open PDF');
  }
}

function releaseCanvas(canvas: HTMLCanvasElement): void {
  canvas.width = 0;
  canvas.height = 0;
}

export async function renderPageThumbnail(
  bytes: Uint8Array,
  pageIndex = 0,
  targetWidth = 180,
  extraRotation = 0,
  token?: CancellationLike
): Promise<{ dataUrl: string; pageCount: number }> {
  checkCancelled(token);
  const doc = await openPdfJsDoc(bytes);
  try {
    const pageCount = doc.numPages;
    if (pageCount <= 0) {
      throw new PdfEngineError('CORRUPTED_PDF', 'Document contains no pages.');
    }
    const safeIdx = Math.max(0, Math.min(Math.trunc(pageIndex), pageCount - 1));
    const safeTargetW = clampFinite(targetWidth, 16, 1024, 180);
    const safeExtraRot = Number.isFinite(extraRotation) ? Math.round(extraRotation) : 0;
    const page = await doc.getPage(safeIdx + 1);
    const canvas = document.createElement('canvas');
    try {
      checkCancelled(token);
      const rot = (((page.rotate + safeExtraRot) % 360) + 360) % 360;
      const baseVp = page.getViewport({ scale: 1, rotation: rot });
      const rawScale = clampFinite(safeTargetW / Math.max(1, baseVp.width), 0.05, 2, 1);
      const rawVp = page.getViewport({ scale: rawScale, rotation: rot });
      const dims = clampCanvasDimensions(rawVp.width, rawVp.height, 1024, 1024 * 1024);
      const vp = page.getViewport({ scale: rawScale * dims.clampedScaleFactor, rotation: rot });
      canvas.width = dims.width;
      canvas.height = dims.height;
      const ctx = canvas.getContext('2d');
      if (ctx) {
        ctx.fillStyle = '#ffffff';
        ctx.fillRect(0, 0, canvas.width, canvas.height);
        await page.render({ canvasContext: ctx, viewport: vp }).promise;
      }
      const dataUrl = canvas.toDataURL('image/jpeg', 0.78);
      return { dataUrl, pageCount };
    } finally {
      releaseCanvas(canvas);
      page.cleanup();
    }
  } catch (err) {
    throw normalizePdfError(err, 'render thumbnail');
  } finally {
    await doc.destroy();
  }
}

export async function getPdfPageCount(bytes: Uint8Array): Promise<number> {
  const doc = await openPdfJsDoc(bytes);
  try {
    return doc.numPages;
  } finally {
    await doc.destroy();
  }
}

export async function extractPdfTexts(
  bytes: Uint8Array,
  token?: CancellationLike
): Promise<string[]> {
  const doc = await openPdfJsDoc(bytes);
  try {
    return await extractAllPageTexts(doc as unknown as PdfJsLikeDocument, token);
  } catch (err) {
    throw normalizePdfError(err, 'extract PDF text');
  } finally {
    await doc.destroy();
  }
}

export interface PdfSearchHit {
  page: number; // 0-indexed
  snippet: string;
  matchIndexInPage: number;
}

export async function searchPdfText(
  bytes: Uint8Array,
  query: string,
  token?: CancellationLike
): Promise<PdfSearchHit[]> {
  const q = query.trim();
  if (!q) return [];
  const texts = await extractPdfTexts(bytes, token);
  return searchPageTexts(texts, q, PDF_LIMITS.maxSearchHits, token);
}

export async function renderPageToDataUrl(
  bytes: Uint8Array,
  pageIndex: number,
  scale = 2,
  mime: 'image/png' | 'image/jpeg' = 'image/png',
  token?: CancellationLike
): Promise<string> {
  checkCancelled(token);
  const doc = await openPdfJsDoc(bytes);
  try {
    const count = doc.numPages;
    if (count <= 0) {
      throw new PdfEngineError('CORRUPTED_PDF', 'Document contains no pages.');
    }
    const safeIdx = Math.max(0, Math.min(Math.trunc(pageIndex), count - 1));
    const safeScale = clampFinite(scale, 0.1, 6, 2);
    const page = await doc.getPage(safeIdx + 1);
    const canvas = document.createElement('canvas');
    try {
      checkCancelled(token);
      const rawVp = page.getViewport({ scale: safeScale });
      const dims = clampCanvasDimensions(rawVp.width, rawVp.height);
      const vp = page.getViewport({ scale: safeScale * dims.clampedScaleFactor });
      canvas.width = dims.width;
      canvas.height = dims.height;
      const ctx = canvas.getContext('2d');
      if (ctx) {
        ctx.fillStyle = '#ffffff';
        ctx.fillRect(0, 0, canvas.width, canvas.height);
        await page.render({ canvasContext: ctx, viewport: vp }).promise;
      }
      return canvas.toDataURL(mime, 0.92);
    } finally {
      releaseCanvas(canvas);
      page.cleanup();
    }
  } catch (err) {
    throw normalizePdfError(err, 'render page image');
  } finally {
    await doc.destroy();
  }
}

export async function createPdfFromText(
  title: string,
  body: string,
  token?: CancellationLike
): Promise<Uint8Array> {
  return createPdfFromTextCore(title, body, token);
}

async function dataUrlToBytes(dataUrl: string): Promise<{ bytes: Uint8Array; isPng: boolean }> {
  const match = /^data:(image\/(?:png|jpeg|jpg|webp));base64,([A-Za-z0-9+/=\s]+)$/i.exec(dataUrl.trim());
  if (!match) {
    throw new PdfEngineError('INVALID_INPUT', 'Only base64-encoded image data URLs are permitted.');
  }
  const mime = match[1].toLowerCase();
  const raw = atob(match[2].replace(/\s+/g, ''));
  const bytes = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) {
    bytes[i] = raw.charCodeAt(i);
  }
  return { bytes, isPng: mime === 'image/png' };
}

export async function createPdfFromImages(
  dataUrls: string[],
  token?: CancellationLike
): Promise<Uint8Array> {
  if (!Array.isArray(dataUrls) || dataUrls.length === 0) {
    throw new PdfEngineError('INVALID_INPUT', 'Provide at least one image to convert to PDF.');
  }
  const pdf = await PDFDocument.create();
  for (const dataUrl of dataUrls) {
    checkCancelled(token);
    const { bytes, isPng } = await dataUrlToBytes(dataUrl);
    const img = isPng ? await pdf.embedPng(bytes) : await pdf.embedJpg(bytes);
    const maxW = 595; // A4 width pt
    const maxH = 842; // A4 height pt
    const scale = Math.min(maxW / Math.max(1, img.width), maxH / Math.max(1, img.height), 1);
    const drawW = img.width * scale;
    const drawH = img.height * scale;
    const page = pdf.addPage([Math.max(drawW, 200), Math.max(drawH, 200)]);
    const { width, height } = page.getSize();
    page.drawImage(img, {
      x: (width - drawW) / 2,
      y: (height - drawH) / 2,
      width: drawW,
      height: drawH,
    });
  }
  return pdf.save();
}

export async function combinePdfs(
  byteList: Uint8Array[],
  token?: CancellationLike
): Promise<Uint8Array> {
  return combinePdfsCore(byteList, token);
}

export type PagePlanItem = CorePagePlanItem;

export async function applyOrganizePlan(
  bytes: Uint8Array,
  plan: PagePlanItem[],
  token?: CancellationLike
): Promise<Uint8Array> {
  return applyOrganizePlanCore(bytes, plan, token);
}

export async function cropPdfPages(
  bytes: Uint8Array,
  marginsPct: { top: number; right: number; bottom: number; left: number },
  targetPageIndex: number | null, // null = all pages
  token?: CancellationLike
): Promise<Uint8Array> {
  return cropPdfPagesCore(bytes, marginsPct, targetPageIndex, token);
}

export async function compressPdfBytes(
  bytes: Uint8Array,
  level: 'low' | 'medium' | 'high',
  token?: CancellationLike
): Promise<Uint8Array> {
  validatePdfBytes(bytes);
  checkCancelled(token);
  if (level === 'high' || level === 'medium') {
    const scale = level === 'high' ? 1.1 : 1.5;
    const quality = level === 'high' ? 0.55 : 0.72;
    const jsDoc = await openPdfJsDoc(bytes);
    const out = await PDFDocument.create();
    try {
      const pageTotal = Math.min(jsDoc.numPages, PDF_LIMITS.maxPagesPerOperation);
      for (let i = 1; i <= pageTotal; i++) {
        checkCancelled(token);
        const page = await jsDoc.getPage(i);
        const canvas = document.createElement('canvas');
        try {
          const origVp = page.getViewport({ scale: 1 });
          const rawVp = page.getViewport({ scale });
          const dims = clampCanvasDimensions(rawVp.width, rawVp.height, 2400, 2400 * 2400);
          const vp = page.getViewport({ scale: scale * dims.clampedScaleFactor });
          canvas.width = dims.width;
          canvas.height = dims.height;
          const ctx = canvas.getContext('2d');
          if (ctx) {
            ctx.fillStyle = '#ffffff';
            ctx.fillRect(0, 0, canvas.width, canvas.height);
            await page.render({ canvasContext: ctx, viewport: vp }).promise;
          }
          const jpgDataUrl = canvas.toDataURL('image/jpeg', quality);
          const { bytes: jpgBytes } = await dataUrlToBytes(jpgDataUrl);
          const img = await out.embedJpg(jpgBytes);
          const newPage = out.addPage([origVp.width, origVp.height]);
          newPage.drawImage(img, { x: 0, y: 0, width: origVp.width, height: origVp.height });
        } finally {
          releaseCanvas(canvas);
          page.cleanup();
        }
      }
      const rasterBytes = await out.save({ useObjectStreams: true });
      if (rasterBytes.byteLength < bytes.byteLength) return rasterBytes;
    } catch (err) {
      throw normalizePdfError(err, 'compress PDF');
    } finally {
      await jsDoc.destroy();
    }
  }
  try {
    const pdf = await PDFDocument.load(bytes, { ignoreEncryption: true });
    return await pdf.save({ useObjectStreams: true });
  } catch (err) {
    throw normalizePdfError(err, 'optimize PDF');
  }
}

export async function exportPdfWithAnnotations(
  bytes: Uint8Array,
  annotations: DocAnnotations,
  token?: CancellationLike
): Promise<Uint8Array> {
  return exportPdfWithAnnotationsCore(bytes, annotations, dataUrlToBytes, token);
}

export function downloadBytes(bytes: Uint8Array, filename: string, mime = 'application/pdf') {
  const blob = new Blob([bytes.slice().buffer], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 4000);
}

export function downloadDataUrl(dataUrl: string, filename: string) {
  const a = document.createElement('a');
  a.href = dataUrl;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
}
