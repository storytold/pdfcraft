import * as pdfjsLib from 'pdfjs-dist';
import pdfjsWorker from 'pdfjs-dist/build/pdf.worker.mjs?url';
import { PDFDocument, StandardFonts, degrees, rgb } from 'pdf-lib';
import type { DocAnnotations } from '../types';

pdfjsLib.GlobalWorkerOptions.workerSrc = pdfjsWorker;

export function cloneBytes(bytes: Uint8Array): Uint8Array {
  return bytes.slice();
}

export async function openPdfJsDoc(bytes: Uint8Array) {
  const loadingTask = pdfjsLib.getDocument({ data: cloneBytes(bytes) });
  return loadingTask.promise;
}

export async function renderPageThumbnail(
  bytes: Uint8Array,
  pageIndex = 0,
  targetWidth = 180,
  extraRotation = 0
): Promise<{ dataUrl: string; pageCount: number }> {
  const doc = await openPdfJsDoc(bytes);
  try {
    const pageCount = doc.numPages;
    const safeIdx = Math.max(0, Math.min(pageIndex, pageCount - 1));
    const page = await doc.getPage(safeIdx + 1);
    const baseVp = page.getViewport({ scale: 1, rotation: (page.rotate + extraRotation) % 360 });
    const scale = Math.min(2, targetWidth / Math.max(1, baseVp.width));
    const vp = page.getViewport({ scale, rotation: (page.rotate + extraRotation) % 360 });
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(vp.width));
    canvas.height = Math.max(1, Math.round(vp.height));
    const ctx = canvas.getContext('2d');
    if (ctx) {
      ctx.fillStyle = '#ffffff';
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      await page.render({ canvasContext: ctx, viewport: vp }).promise;
    }
    const dataUrl = canvas.toDataURL('image/jpeg', 0.78);
    page.cleanup();
    return { dataUrl, pageCount };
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

export async function extractPdfTexts(bytes: Uint8Array): Promise<string[]> {
  const doc = await openPdfJsDoc(bytes);
  try {
    const texts: string[] = [];
    for (let i = 1; i <= doc.numPages; i++) {
      const page = await doc.getPage(i);
      const tc = await page.getTextContent();
      const parts: string[] = [];
      for (const item of tc.items) {
        if ('str' in item) {
          parts.push(item.str);
          if (item.hasEOL) parts.push('\n');
          else parts.push(' ');
        }
      }
      texts.push(parts.join('').replace(/[ \t]+/g, ' ').replace(/\n\s*\n+/g, '\n\n').trim());
      page.cleanup();
    }
    return texts;
  } finally {
    await doc.destroy();
  }
}

export interface PdfSearchHit {
  page: number; // 0-indexed
  snippet: string;
  matchIndexInPage: number;
}

export async function searchPdfText(bytes: Uint8Array, query: string): Promise<PdfSearchHit[]> {
  const q = query.trim().toLowerCase();
  if (!q) return [];
  const texts = await extractPdfTexts(bytes);
  const hits: PdfSearchHit[] = [];
  texts.forEach((text, page) => {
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
      count++;
      idx = found + Math.max(1, q.length);
    }
  });
  return hits;
}

export async function renderPageToDataUrl(
  bytes: Uint8Array,
  pageIndex: number,
  scale = 2,
  mime: 'image/png' | 'image/jpeg' = 'image/png'
): Promise<string> {
  const doc = await openPdfJsDoc(bytes);
  try {
    const page = await doc.getPage(pageIndex + 1);
    const vp = page.getViewport({ scale });
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(vp.width));
    canvas.height = Math.max(1, Math.round(vp.height));
    const ctx = canvas.getContext('2d');
    if (ctx) {
      ctx.fillStyle = '#ffffff';
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      await page.render({ canvasContext: ctx, viewport: vp }).promise;
    }
    const url = canvas.toDataURL(mime, 0.92);
    page.cleanup();
    return url;
  } finally {
    await doc.destroy();
  }
}

export async function createPdfFromText(title: string, body: string): Promise<Uint8Array> {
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
    page.drawText(title.trim().slice(0, 120), {
      x: margin,
      y,
      size: 18,
      font: bold,
      color: rgb(0.12, 0.12, 0.12),
    });
    y -= 32;
  }

  const paragraphs = body.replace(/\r\n/g, '\n').split('\n');
  for (const para of paragraphs) {
    if (!para.trim()) {
      y -= lineHeight * 0.7;
      if (y < margin) {
        page = pdf.addPage([pageWidth, pageHeight]);
        y = pageHeight - margin;
      }
      continue;
    }
    const words = para.split(/\s+/);
    let line = '';
    for (const word of words) {
      const candidate = line ? `${line} ${word}` : word;
      let width = 0;
      try {
        width = font.widthOfTextAtSize(candidate, fontSize);
      } catch {
        // Fallback for non-WinAnsi glyphs
        const safe = candidate.replace(/[^\x20-\x7E\xA0-\xFF]/g, '?');
        width = font.widthOfTextAtSize(safe, fontSize);
      }
      if (width > maxWidth && line) {
        if (y < margin) {
          page = pdf.addPage([pageWidth, pageHeight]);
          y = pageHeight - margin;
        }
        page.drawText(line.replace(/[^\x20-\x7E\xA0-\xFF]/g, '?'), {
          x: margin,
          y,
          size: fontSize,
          font,
          color: rgb(0.15, 0.15, 0.15),
        });
        y -= lineHeight;
        line = word;
      } else {
        line = candidate;
      }
    }
    if (line) {
      if (y < margin) {
        page = pdf.addPage([pageWidth, pageHeight]);
        y = pageHeight - margin;
      }
      page.drawText(line.replace(/[^\x20-\x7E\xA0-\xFF]/g, '?'), {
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

async function dataUrlToBytes(dataUrl: string): Promise<{ bytes: Uint8Array; isPng: boolean }> {
  const res = await fetch(dataUrl);
  const blob = await res.blob();
  const buf = await blob.arrayBuffer();
  const isPng = blob.type.includes('png') || dataUrl.startsWith('data:image/png');
  return { bytes: new Uint8Array(buf), isPng };
}

export async function createPdfFromImages(dataUrls: string[]): Promise<Uint8Array> {
  const pdf = await PDFDocument.create();
  for (const dataUrl of dataUrls) {
    const { bytes, isPng } = await dataUrlToBytes(dataUrl);
    const img = isPng ? await pdf.embedPng(bytes) : await pdf.embedJpg(bytes);
    const maxW = 595; // A4 width pt
    const maxH = 842; // A4 height pt
    const scale = Math.min(maxW / img.width, maxH / img.height, 1);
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

export async function combinePdfs(byteList: Uint8Array[]): Promise<Uint8Array> {
  const out = await PDFDocument.create();
  for (const b of byteList) {
    const src = await PDFDocument.load(b, { ignoreEncryption: true });
    const copied = await out.copyPages(src, src.getPageIndices());
    copied.forEach((p) => out.addPage(p));
  }
  return out.save();
}

export type PagePlanItem =
  | { kind: 'source'; sourceIndex: number; rotateDelta: number }
  | { kind: 'blank' };

export async function applyOrganizePlan(
  bytes: Uint8Array,
  plan: PagePlanItem[]
): Promise<Uint8Array> {
  const src = await PDFDocument.load(bytes, { ignoreEncryption: true });
  const out = await PDFDocument.create();
  const refSize = src.getPageCount() > 0 ? src.getPage(0).getSize() : { width: 612, height: 792 };

  for (const item of plan) {
    if (item.kind === 'blank') {
      out.addPage([refSize.width, refSize.height]);
    } else {
      const [copied] = await out.copyPages(src, [item.sourceIndex]);
      if (item.rotateDelta !== 0) {
        const current = copied.getRotation().angle;
        copied.setRotation(degrees((current + item.rotateDelta + 360) % 360));
      }
      out.addPage(copied);
    }
  }
  return out.save();
}

export async function cropPdfPages(
  bytes: Uint8Array,
  marginsPct: { top: number; right: number; bottom: number; left: number },
  targetPageIndex: number | null // null = all pages
): Promise<Uint8Array> {
  const pdf = await PDFDocument.load(bytes, { ignoreEncryption: true });
  const indices =
    targetPageIndex === null ? pdf.getPageIndices() : [Math.max(0, Math.min(targetPageIndex, pdf.getPageCount() - 1))];

  for (const idx of indices) {
    const page = pdf.getPage(idx);
    const media = page.getMediaBox();
    const dxLeft = (media.width * Math.max(0, Math.min(45, marginsPct.left))) / 100;
    const dxRight = (media.width * Math.max(0, Math.min(45, marginsPct.right))) / 100;
    const dyTop = (media.height * Math.max(0, Math.min(45, marginsPct.top))) / 100;
    const dyBottom = (media.height * Math.max(0, Math.min(45, marginsPct.bottom))) / 100;
    const newX = media.x + dxLeft;
    const newY = media.y + dyBottom;
    const newW = Math.max(50, media.width - dxLeft - dxRight);
    const newH = Math.max(50, media.height - dyTop - dyBottom);
    page.setCropBox(newX, newY, newW, newH);
  }
  return pdf.save();
}

export async function compressPdfBytes(
  bytes: Uint8Array,
  level: 'low' | 'medium' | 'high'
): Promise<Uint8Array> {
  // For high/medium compression on image-heavy PDFs, re-rasterize pages with JPEG quality.
  if (level === 'high' || level === 'medium') {
    const scale = level === 'high' ? 1.1 : 1.5;
    const quality = level === 'high' ? 0.55 : 0.72;
    const jsDoc = await openPdfJsDoc(bytes);
    const out = await PDFDocument.create();
    try {
      for (let i = 1; i <= jsDoc.numPages; i++) {
        const page = await jsDoc.getPage(i);
        const origVp = page.getViewport({ scale: 1 });
        const vp = page.getViewport({ scale });
        const canvas = document.createElement('canvas');
        canvas.width = Math.max(1, Math.round(vp.width));
        canvas.height = Math.max(1, Math.round(vp.height));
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
        page.cleanup();
      }
      const rasterBytes = await out.save({ useObjectStreams: true });
      // Only return rasterized copy if it actually reduced size
      if (rasterBytes.byteLength < bytes.byteLength) return rasterBytes;
    } finally {
      await jsDoc.destroy();
    }
  }
  const pdf = await PDFDocument.load(bytes, { ignoreEncryption: true });
  return pdf.save({ useObjectStreams: true });
}

function hexToRgb(hex: string) {
  const c = hex.replace('#', '');
  if (c.length !== 6) return rgb(0.08, 0.48, 0.95);
  return rgb(
    parseInt(c.slice(0, 2), 16) / 255,
    parseInt(c.slice(2, 4), 16) / 255,
    parseInt(c.slice(4, 6), 16) / 255
  );
}

function safeWinAnsi(text: string): string {
  return text.replace(/[^\x20-\x7E\xA0-\xFF]/g, '?');
}

export async function exportPdfWithAnnotations(
  bytes: Uint8Array,
  annotations: DocAnnotations
): Promise<Uint8Array> {
  const hasAny =
    annotations.inks.length > 0 ||
    annotations.markups.length > 0 ||
    annotations.comments.length > 0 ||
    annotations.texts.length > 0 ||
    annotations.fillSigns.length > 0;
  if (!hasAny) return cloneBytes(bytes);

  const pdf = await PDFDocument.load(bytes, { ignoreEncryption: true });
  const font = await pdf.embedFont(StandardFonts.Helvetica);
  const bold = await pdf.embedFont(StandardFonts.HelveticaBold);

  const getCrop = (pageIdx: number) => {
    const page = pdf.getPage(pageIdx);
    const crop = page.getCropBox();
    return { page, x0: crop.x, y0: crop.y, w: crop.width, h: crop.height };
  };

  // Markups
  for (const m of annotations.markups) {
    if (m.page < 0 || m.page >= pdf.getPageCount()) continue;
    const { page, x0, y0, w, h } = getCrop(m.page);
    const color = hexToRgb(m.color);
    const rx = x0 + m.x * w;
    const rw = Math.max(2, m.w * w);
    const rh = Math.max(2, m.h * h);
    const ryTop = y0 + (1 - m.y) * h;
    if (m.kind === 'highlight') {
      page.drawRectangle({
        x: rx,
        y: ryTop - rh,
        width: rw,
        height: rh,
        color,
        opacity: Math.max(0.15, Math.min(0.6, m.opacity)),
      });
    } else if (m.kind === 'underline') {
      page.drawLine({
        start: { x: rx, y: ryTop - rh },
        end: { x: rx + rw, y: ryTop - rh },
        thickness: 1.5,
        color,
        opacity: m.opacity,
      });
    } else {
      page.drawLine({
        start: { x: rx, y: ryTop - rh / 2 },
        end: { x: rx + rw, y: ryTop - rh / 2 },
        thickness: 1.5,
        color,
        opacity: m.opacity,
      });
    }
  }

  // Inks
  for (const ink of annotations.inks) {
    if (ink.page < 0 || ink.page >= pdf.getPageCount() || ink.points.length < 2) continue;
    const { page, x0, y0, w, h } = getCrop(ink.page);
    const color = hexToRgb(ink.color);
    for (let i = 1; i < ink.points.length; i++) {
      const a = ink.points[i - 1];
      const b = ink.points[i];
      page.drawLine({
        start: { x: x0 + a.x * w, y: y0 + (1 - a.y) * h },
        end: { x: x0 + b.x * w, y: y0 + (1 - b.y) * h },
        thickness: Math.max(1, ink.width),
        color,
        opacity: ink.opacity,
      });
    }
  }

  // Text annotations
  for (const t of annotations.texts) {
    if (t.page < 0 || t.page >= pdf.getPageCount() || !t.text.trim()) continue;
    const { page, x0, y0, w, h } = getCrop(t.page);
    page.drawText(safeWinAnsi(t.text), {
      x: x0 + t.x * w,
      y: y0 + (1 - t.y) * h - t.fontSize,
      size: t.fontSize,
      font,
      color: hexToRgb(t.color),
    });
  }

  // Sticky comment markers
  for (const c of annotations.comments) {
    if (c.page < 0 || c.page >= pdf.getPageCount()) continue;
    const { page, x0, y0, w, h } = getCrop(c.page);
    const cx = x0 + c.x * w;
    const cy = y0 + (1 - c.y) * h;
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

  // Fill & Sign items
  for (const fs of annotations.fillSigns) {
    if (fs.page < 0 || fs.page >= pdf.getPageCount()) continue;
    const { page, x0, y0, w, h } = getCrop(fs.page);
    const px = x0 + fs.x * w;
    const py = y0 + (1 - fs.y) * h;
    const color = hexToRgb(fs.color);
    if (fs.kind === 'text') {
      const size = fs.fontSize ?? 13;
      page.drawText(safeWinAnsi(fs.value), { x: px, y: py - size, size, font, color });
    } else if (fs.kind === 'check') {
      page.drawLine({ start: { x: px, y: py - 7 }, end: { x: px + 4, y: py - 11 }, thickness: 2, color });
      page.drawLine({ start: { x: px + 4, y: py - 11 }, end: { x: px + 11, y: py - 2 }, thickness: 2, color });
    } else if (fs.kind === 'cross') {
      page.drawLine({ start: { x: px, y: py - 2 }, end: { x: px + 10, y: py - 12 }, thickness: 2, color });
      page.drawLine({ start: { x: px + 10, y: py - 2 }, end: { x: px, y: py - 12 }, thickness: 2, color });
    } else if (fs.kind === 'dot') {
      page.drawCircle({ x: px + 4, y: py - 6, size: 4, color });
    } else if (fs.kind === 'signature' && fs.value.startsWith('data:image/')) {
      try {
        const { bytes: sigBytes, isPng } = await dataUrlToBytes(fs.value);
        const img = isPng ? await pdf.embedPng(sigBytes) : await pdf.embedJpg(sigBytes);
        const drawW = (fs.width ?? 0.24) * w;
        const drawH = (fs.height ?? 0.08) * h;
        page.drawImage(img, { x: px, y: py - drawH, width: drawW, height: drawH });
      } catch {
        // Skip invalid signature image bytes
      }
    }
  }

  return pdf.save();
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
