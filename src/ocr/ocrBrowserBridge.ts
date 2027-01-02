/**
 * PC-020: Browser Bridge for Offline OCR.
 *
 * - Builds runtime multi-font ASCII templates locally on `<canvas>` (sans-serif,
 *   monospace, serif — zero Adobe assets, zero network calls) so real scanned
 *   receipts and printed pages recognize cleanly in browsers.
 * - Renders PDF pages sequentially via local pdf.js and aggressively releases
 *   canvas memory after every page (low-memory safe).
 * - Persists user-imported `.pcocr` / `.traineddata` packs in IndexedDB.
 *   NEVER downloads language packs silently.
 */

import { openPdfJsDoc } from '../lib/pdfEngine';
import type { PixelBuffer } from '../scanner/imageProcessing';
import { getBuiltinEnglishTemplates } from './ocrEngine';
import {
  DEFAULT_OCR_LANGUAGE_PACKS,
  type OcrGlyphTemplate,
  type OcrLanguagePackMeta,
  type PcocrPackPayload,
} from './ocrModel';

const DB_NAME = 'pdfcraft_ocr_packs_v1';
const STORE_NAME = 'packs';
const DB_VERSION = 1;

interface StoredPackEntry {
  code: string;
  meta: OcrLanguagePackMeta;
  payload?: PcocrPackPayload;
  rawBytes?: Uint8Array;
}

function openPackDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(DB_NAME, DB_VERSION);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(STORE_NAME)) {
        db.createObjectStore(STORE_NAME, { keyPath: 'code' });
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error('Could not open OCR language pack store.'));
  });
}

export async function loadInstalledOcrPacks(): Promise<{
  catalog: OcrLanguagePackMeta[];
  payloads: Record<string, PcocrPackPayload>;
}> {
  const map = new Map<string, OcrLanguagePackMeta>();
  for (const p of DEFAULT_OCR_LANGUAGE_PACKS) map.set(p.code, { ...p });
  const payloads: Record<string, PcocrPackPayload> = {};

  if (typeof indexedDB === 'undefined') {
    return { catalog: Array.from(map.values()), payloads };
  }

  try {
    const db = await openPackDb();
    const entries = await new Promise<StoredPackEntry[]>((resolve, reject) => {
      const tx = db.transaction(STORE_NAME, 'readonly');
      const req = tx.objectStore(STORE_NAME).getAll();
      req.onsuccess = () => resolve((req.result as StoredPackEntry[]) ?? []);
      req.onerror = () => reject(req.error);
    });
    db.close();
    for (const entry of entries) {
      map.set(entry.code, entry.meta);
      if (entry.payload) payloads[entry.code] = entry.payload;
    }
  } catch {
    // Graceful fallback to built-in catalog if IndexedDB is blocked in private mode.
  }

  return {
    catalog: Array.from(map.values()).sort((a, b) => a.priority - b.priority || a.name.localeCompare(b.name)),
    payloads,
  };
}

export async function saveImportedOcrPack(entry: StoredPackEntry): Promise<void> {
  const db = await openPackDb();
  await new Promise<void>((resolve, reject) => {
    const tx = db.transaction(STORE_NAME, 'readwrite');
    tx.objectStore(STORE_NAME).put(entry);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error ?? new Error('Failed to store OCR language pack.'));
  });
  db.close();
}

export async function removeImportedOcrPack(code: string): Promise<void> {
  const db = await openPackDb();
  await new Promise<void>((resolve, reject) => {
    const tx = db.transaction(STORE_NAME, 'readwrite');
    tx.objectStore(STORE_NAME).delete(code);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error ?? new Error('Failed to remove OCR language pack.'));
  });
  db.close();
}

const RUNTIME_ASCII =
  'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789.,:;/-$%!?()';

let cachedBrowserEnglishTemplates: OcrGlyphTemplate[] | null = null;

/**
 * Generates normalized 16x16 ASCII glyph templates locally on an offscreen canvas
 * using open/generic CSS font families (`sans-serif`, `monospace`, `serif`) plus
 * the built-in 5x7 dot-matrix templates. Zero network requests, zero Adobe assets.
 */
export function getBrowserEnglishTemplates(): readonly OcrGlyphTemplate[] {
  if (cachedBrowserEnglishTemplates) return cachedBrowserEnglishTemplates;
  if (typeof document === 'undefined') return getBuiltinEnglishTemplates();

  const out: OcrGlyphTemplate[] = [...getBuiltinEnglishTemplates()];
  const canvas = document.createElement('canvas');
  canvas.width = 64;
  canvas.height = 64;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  if (!ctx) return out;

  const fonts = [
    'bold 40px sans-serif',
    '40px sans-serif',
    '40px monospace',
    'bold 40px monospace',
    '40px serif',
  ];

  for (const fontSpec of fonts) {
    for (const ch of RUNTIME_ASCII) {
      ctx.fillStyle = '#ffffff';
      ctx.fillRect(0, 0, 64, 64);
      ctx.fillStyle = '#000000';
      ctx.font = fontSpec;
      ctx.textBaseline = 'top';
      ctx.fillText(ch, 10, 10);

      const img = ctx.getImageData(0, 0, 64, 64).data;
      let minX = 64;
      let maxX = -1;
      let minY = 64;
      let maxY = -1;
      for (let y = 0; y < 64; y++) {
        for (let x = 0; x < 64; x++) {
          if (img[(y * 64 + x) * 4] < 160) {
            if (x < minX) minX = x;
            if (x > maxX) maxX = x;
            if (y < minY) minY = y;
            if (y > maxY) maxY = y;
          }
        }
      }
      if (maxX < minX || maxY < minY) continue;

      const bw = Math.max(1, maxX - minX + 1);
      const bh = Math.max(1, maxY - minY + 1);
      const features = new Array<number>(256).fill(0);
      for (let ty = 0; ty < 16; ty++) {
        const y0 = Math.floor(minY + (ty / 16) * bh);
        const y1 = Math.max(y0 + 1, Math.ceil(minY + ((ty + 1) / 16) * bh));
        for (let tx = 0; tx < 16; tx++) {
          const x0 = Math.floor(minX + (tx / 16) * bw);
          const x1 = Math.max(x0 + 1, Math.ceil(minX + ((tx + 1) / 16) * bw));
          let ink = 0;
          let cnt = 0;
          for (let y = y0; y < y1; y++) {
            for (let x = x0; x < x1; x++) {
              ink += img[(y * 64 + x) * 4] < 160 ? 1 : 0;
              cnt++;
            }
          }
          features[ty * 16 + tx] = cnt > 0 ? ink / cnt : 0;
        }
      }
      out.push({ char: ch, aspect: bw / bh, features });
    }
  }

  canvas.width = 0;
  canvas.height = 0;
  cachedBrowserEnglishTemplates = out;
  return out;
}

/**
 * Renders a single PDF page via local pdf.js into a PixelBuffer + JPEG data URL
 * for OCR review and searchable PDF generation, then releases canvas memory immediately.
 */
export async function renderPdfPageForOcr(
  pdfBytes: Uint8Array,
  pageNumber: number,
  maxDimensionPx: number
): Promise<{ buffer: PixelBuffer; imageDataUrl: string; pageCount: number }> {
  const doc = await openPdfJsDoc(pdfBytes);
  try {
    const pageCount = doc.numPages;
    const clampedPage = Math.max(1, Math.min(pageCount, pageNumber));
    const page = await doc.getPage(clampedPage);
    try {
      const baseVp = page.getViewport({ scale: 1 });
      const longest = Math.max(1, baseVp.width, baseVp.height);
      const scale = Math.min(2.2, maxDimensionPx / longest);
      const vp = page.getViewport({ scale });

      const canvas = document.createElement('canvas');
      canvas.width = Math.max(1, Math.round(vp.width));
      canvas.height = Math.max(1, Math.round(vp.height));
      const ctx = canvas.getContext('2d', { willReadFrequently: true });
      if (!ctx) throw new Error('2D canvas context unavailable.');

      ctx.fillStyle = '#ffffff';
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      await page.render({ canvasContext: ctx, viewport: vp }).promise;

      const raw = ctx.getImageData(0, 0, canvas.width, canvas.height);
      const buffer: PixelBuffer = {
        data: new Uint8ClampedArray(raw.data),
        width: canvas.width,
        height: canvas.height,
      };
      const imageDataUrl = canvas.toDataURL('image/jpeg', 0.86);
      canvas.width = 0;
      canvas.height = 0;
      return { buffer, imageDataUrl, pageCount };
    } finally {
      page.cleanup();
    }
  } finally {
    await doc.destroy();
  }
}
