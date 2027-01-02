/**
 * PC-019: On-Device Document Scanner Model & Pure PDF Generation.
 *
 * Runtime-agnostic types, presets optimized for receipts/notes/books/printed
 * pages, quad geometry helpers, camera permission & device compatibility
 * checks, multi-page session operations, and offline pdf-lib PDF generation.
 * Zero cloud calls and zero external scanning services.
 */

import { PDFDocument, StandardFonts } from 'pdf-lib';

export type ScanPresetId = 'receipt' | 'notes' | 'book' | 'printed';
export type ScanColorMode = 'original' | 'enhanced' | 'grayscale' | 'bw';
export type ScanRotation = 0 | 90 | 180 | 270;
export type ScanOutputPageSize = 'auto' | 'a4' | 'letter' | 'receipt';
export type ScanQualityPreset = 'compact' | 'balanced' | 'crisp';

export type CameraPermissionState =
  | 'idle'
  | 'requesting'
  | 'granted'
  | 'permission-denied'
  | 'not-found'
  | 'in-use'
  | 'insecure-context'
  | 'unsupported'
  | 'unknown';

export interface NormalizedPoint {
  x: number; // [0..1]
  y: number; // [0..1]
}

/** Clockwise normalized quadrilateral corners: top-left, top-right, bottom-right, bottom-left. */
export interface ScanQuad {
  tl: NormalizedPoint;
  tr: NormalizedPoint;
  br: NormalizedPoint;
  bl: NormalizedPoint;
}

export interface ScanAdjustments {
  preset: ScanPresetId;
  mode: ScanColorMode;
  rotation: ScanRotation;
  contrast: number; // -100..100
  brightness: number; // -100..100
  shadowRemoval: number; // 0..100
  sharpness: number; // 0..100
}

export interface ScanPresetSpec {
  id: ScanPresetId;
  label: string;
  description: string;
  defaults: Omit<ScanAdjustments, 'preset' | 'rotation'>;
  recommendedPageSize: ScanOutputPageSize;
}

export interface ScanPageRecord {
  id: string;
  label: string;
  sourceDataUrl: string;
  sourceWidth: number;
  sourceHeight: number;
  quad: ScanQuad;
  detectedQuad: ScanQuad;
  detectionConfidence: number; // 0..1
  detectionMethod: 'edge-contour' | 'bright-region' | 'fallback';
  adjustments: ScanAdjustments;
  processedDataUrl: string;
  processedWidth: number;
  processedHeight: number;
  warnings: string[];
  createdAt: number;
}

export interface ScanPdfBuildOptions {
  title: string;
  pageSize: ScanOutputPageSize;
  quality: ScanQualityPreset;
  marginPt?: number;
}

export interface DeviceCapabilityInput {
  hasMediaDevices: boolean;
  hasGetUserMedia: boolean;
  hasPermissionsApi: boolean;
  isSecureContext: boolean;
  hasCanvas2d: boolean;
  deviceMemoryGb?: number;
  hardwareConcurrency?: number;
}

export interface DeviceCapabilityReport {
  cameraSupported: boolean;
  galleryFallbackRequired: boolean;
  recommendedMaxDim: number;
  liveEdgeIntervalMs: number;
  profile: 'low-memory' | 'standard' | 'high-performance';
  notes: string[];
}

export const FULL_QUAD: ScanQuad = {
  tl: { x: 0, y: 0 },
  tr: { x: 1, y: 0 },
  br: { x: 1, y: 1 },
  bl: { x: 0, y: 1 },
};

export const DEFAULT_INSET_QUAD: ScanQuad = {
  tl: { x: 0.06, y: 0.06 },
  tr: { x: 0.94, y: 0.06 },
  br: { x: 0.94, y: 0.94 },
  bl: { x: 0.06, y: 0.94 },
};

export const SCAN_PRESETS: Record<ScanPresetId, ScanPresetSpec> = {
  receipt: {
    id: 'receipt',
    label: 'Receipt',
    description: 'High-contrast B&W tuned for thermal paper, creases, and shadows.',
    defaults: {
      mode: 'bw',
      contrast: 35,
      brightness: 8,
      shadowRemoval: 88,
      sharpness: 55,
    },
    recommendedPageSize: 'receipt',
  },
  notes: {
    id: 'notes',
    label: 'Notes',
    description: 'Clean white paper with crisp ink colors for handwritten or ruled pages.',
    defaults: {
      mode: 'enhanced',
      contrast: 22,
      brightness: 6,
      shadowRemoval: 65,
      sharpness: 38,
    },
    recommendedPageSize: 'a4',
  },
  book: {
    id: 'book',
    label: 'Book',
    description: 'Balanced grayscale with strong spine-shadow flattening and soft contrast.',
    defaults: {
      mode: 'grayscale',
      contrast: 18,
      brightness: 10,
      shadowRemoval: 82,
      sharpness: 30,
    },
    recommendedPageSize: 'a4',
  },
  printed: {
    id: 'printed',
    label: 'Printed page',
    description: 'Crisp white background and legible typography for letters, forms, and handouts.',
    defaults: {
      mode: 'enhanced',
      contrast: 28,
      brightness: 10,
      shadowRemoval: 76,
      sharpness: 46,
    },
    recommendedPageSize: 'a4',
  },
};

export const SCAN_PRESET_LIST: readonly ScanPresetSpec[] = [
  SCAN_PRESETS.printed,
  SCAN_PRESETS.receipt,
  SCAN_PRESETS.notes,
  SCAN_PRESETS.book,
];

export const SCAN_QUALITY_JPEG: Record<ScanQualityPreset, number> = {
  compact: 0.68,
  balanced: 0.84,
  crisp: 0.93,
};

export const SCAN_QUALITY_MAX_DIM: Record<ScanQualityPreset, number> = {
  compact: 1400,
  balanced: 1900,
  crisp: 2400,
};

export function createAdjustmentsForPreset(
  preset: ScanPresetId,
  rotation: ScanRotation = 0
): ScanAdjustments {
  const spec = SCAN_PRESETS[preset];
  return {
    preset,
    rotation,
    ...spec.defaults,
  };
}

export function clamp01(value: number): number {
  if (!Number.isFinite(value)) return 0;
  return Math.max(0, Math.min(1, value));
}

export function clampRange(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) return min;
  return Math.max(min, Math.min(max, value));
}

export function clampQuad(quad: ScanQuad): ScanQuad {
  return {
    tl: { x: clamp01(quad.tl.x), y: clamp01(quad.tl.y) },
    tr: { x: clamp01(quad.tr.x), y: clamp01(quad.tr.y) },
    br: { x: clamp01(quad.br.x), y: clamp01(quad.br.y) },
    bl: { x: clamp01(quad.bl.x), y: clamp01(quad.bl.y) },
  };
}

export function cloneQuad(quad: ScanQuad): ScanQuad {
  return {
    tl: { x: quad.tl.x, y: quad.tl.y },
    tr: { x: quad.tr.x, y: quad.tr.y },
    br: { x: quad.br.x, y: quad.br.y },
    bl: { x: quad.bl.x, y: quad.bl.y },
  };
}

export function quadArea(quad: ScanQuad): number {
  const pts = [quad.tl, quad.tr, quad.br, quad.bl];
  let sum = 0;
  for (let i = 0; i < 4; i++) {
    const a = pts[i];
    const b = pts[(i + 1) % 4];
    sum += a.x * b.y - b.x * a.y;
  }
  return Math.abs(sum) * 0.5;
}

function cross(o: NormalizedPoint, a: NormalizedPoint, b: NormalizedPoint): number {
  return (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x);
}

/** Checks that a normalized quad is strictly non-self-intersecting and convex with non-trivial area. */
export function isConvexQuad(quad: ScanQuad, minArea = 0.01): boolean {
  const q = clampQuad(quad);
  const pts = [q.tl, q.tr, q.br, q.bl];
  let sign = 0;
  for (let i = 0; i < 4; i++) {
    const c = cross(pts[i], pts[(i + 1) % 4], pts[(i + 2) % 4]);
    if (Math.abs(c) < 1e-6) return false;
    const curSign = c > 0 ? 1 : -1;
    if (sign === 0) sign = curSign;
    else if (sign !== curSign) return false;
  }
  return quadArea(q) >= minArea;
}

/** Ensures 4 arbitrary corner points are ordered clockwise: tl, tr, br, bl. */
export function orderQuadCorners(points: readonly NormalizedPoint[]): ScanQuad {
  if (points.length !== 4) return cloneQuad(DEFAULT_INSET_QUAD);
  const clamped = points.map((p) => ({ x: clamp01(p.x), y: clamp01(p.y) }));
  const cx = clamped.reduce((s, p) => s + p.x, 0) / 4;
  const cy = clamped.reduce((s, p) => s + p.y, 0) / 4;
  const sorted = [...clamped].sort(
    (a, b) => Math.atan2(a.y - cy, a.x - cx) - Math.atan2(b.y - cy, b.x - cx)
  );
  // Find top-left (smallest x + y) and rotate cyclically.
  let tlIdx = 0;
  let bestSum = Infinity;
  for (let i = 0; i < 4; i++) {
    const sum = sorted[i].x + sorted[i].y;
    if (sum < bestSum) {
      bestSum = sum;
      tlIdx = i;
    }
  }
  return {
    tl: sorted[tlIdx],
    tr: sorted[(tlIdx + 1) % 4],
    br: sorted[(tlIdx + 2) % 4],
    bl: sorted[(tlIdx + 3) % 4],
  };
}

/** Rotates normalized quad coordinates 90 degrees clockwise to keep crop synced with rotation. */
export function rotateQuad90CW(quad: ScanQuad): ScanQuad {
  const mapPt = (p: NormalizedPoint): NormalizedPoint => ({
    x: clamp01(1 - p.y),
    y: clamp01(p.x),
  });
  return {
    tl: mapPt(quad.bl),
    tr: mapPt(quad.tl),
    br: mapPt(quad.tr),
    bl: mapPt(quad.br),
  };
}

export function rotateStep(rotation: ScanRotation, delta: 90 | -90): ScanRotation {
  const next = (rotation + delta + 360) % 360;
  if (next === 90 || next === 180 || next === 270) return next;
  return 0;
}

/** Computes realistic rectified output dimensions from source dimensions and normalized quad. */
export function computeQuadOutputDimensions(
  sourceWidth: number,
  sourceHeight: number,
  quad: ScanQuad,
  maxDim = 2200
): { width: number; height: number } {
  const sw = Math.max(1, Math.round(sourceWidth));
  const sh = Math.max(1, Math.round(sourceHeight));
  const q = clampQuad(quad);
  const dist = (a: NormalizedPoint, b: NormalizedPoint) =>
    Math.hypot((b.x - a.x) * sw, (b.y - a.y) * sh);

  const topW = dist(q.tl, q.tr);
  const botW = dist(q.bl, q.br);
  const leftH = dist(q.tl, q.bl);
  const rightH = dist(q.tr, q.br);

  let width = Math.max(32, Math.round(Math.max(topW, botW)));
  let height = Math.max(32, Math.round(Math.max(leftH, rightH)));

  const longest = Math.max(width, height);
  if (longest > maxDim) {
    const scale = maxDim / longest;
    width = Math.max(32, Math.round(width * scale));
    height = Math.max(32, Math.round(height * scale));
  }
  return { width, height };
}

export function reorderScanPages<T extends { id: string }>(
  pages: readonly T[],
  fromIndex: number,
  toIndex: number
): T[] {
  if (
    fromIndex < 0 ||
    toIndex < 0 ||
    fromIndex >= pages.length ||
    toIndex >= pages.length ||
    fromIndex === toIndex
  ) {
    return [...pages];
  }
  const next = [...pages];
  const [moved] = next.splice(fromIndex, 1);
  next.splice(toIndex, 0, moved);
  return next;
}

export function removeScanPage<T extends { id: string }>(pages: readonly T[], pageId: string): T[] {
  return pages.filter((p) => p.id !== pageId);
}

export function classifyCameraError(error: unknown): {
  state: CameraPermissionState;
  title: string;
  message: string;
  canRetry: boolean;
} {
  const errObj = typeof error === 'object' && error !== null ? (error as { name?: string; message?: string }) : {};
  const name = (errObj.name ?? '').toLowerCase();
  const msg = (errObj.message ?? String(error ?? '')).toLowerCase();

  if (name === 'notallowederror' || name === 'permissiondeniederror' || msg.includes('permission')) {
    return {
      state: 'permission-denied',
      title: 'Camera permission denied',
      message:
        'Allow camera access in your browser or device settings to capture pages directly, or import photos from your gallery.',
      canRetry: true,
    };
  }
  if (name === 'notfounderror' || name === 'devicesnotfounderror' || msg.includes('no camera')) {
    return {
      state: 'not-found',
      title: 'No camera detected',
      message: 'This device does not expose a camera right now. Import document photos from your gallery instead.',
      canRetry: true,
    };
  }
  if (name === 'notreadableerror' || name === 'trackstarterror' || msg.includes('in use')) {
    return {
      state: 'in-use',
      title: 'Camera is busy',
      message: 'Another app or tab is using the camera. Close it and retry, or import photos from your gallery.',
      canRetry: true,
    };
  }
  if (name === 'securityerror' || msg.includes('secure context') || msg.includes('https')) {
    return {
      state: 'insecure-context',
      title: 'Secure context required',
      message: 'Live camera capture requires HTTPS or localhost. You can still scan offline by importing gallery photos.',
      canRetry: false,
    };
  }
  if (name === 'typeerror' || msg.includes('not supported') || msg.includes('undefined')) {
    return {
      state: 'unsupported',
      title: 'Camera API unavailable',
      message: 'This browser does not support live camera capture. Import photos from your gallery to scan offline.',
      canRetry: false,
    };
  }
  return {
    state: 'unknown',
    title: 'Camera unavailable',
    message: 'Could not start the camera stream. Retry or import photos from your gallery.',
    canRetry: true,
  };
}

export function assessDeviceCapabilities(input: DeviceCapabilityInput): DeviceCapabilityReport {
  const notes: string[] = [];
  const cameraSupported = Boolean(
    input.isSecureContext && input.hasMediaDevices && input.hasGetUserMedia
  );

  if (!input.isSecureContext) {
    notes.push('Insecure context disables live camera capture; gallery import remains fully offline.');
  }
  if (!input.hasMediaDevices || !input.hasGetUserMedia) {
    notes.push('Live camera capture API unavailable on this device/browser.');
  }
  if (!input.hasCanvas2d) {
    notes.push('2D canvas unavailable; pixel enhancements may be degraded.');
  }

  const mem = input.deviceMemoryGb ?? 4;
  const cores = input.hardwareConcurrency ?? 4;

  if (mem <= 2 || cores <= 2) {
    notes.push('Low-memory profile active: capture resolution capped at 1600 px to keep processing smooth.');
    return {
      cameraSupported,
      galleryFallbackRequired: !cameraSupported,
      recommendedMaxDim: 1600,
      liveEdgeIntervalMs: 650,
      profile: 'low-memory',
      notes,
    };
  }

  if (mem >= 8 && cores >= 6) {
    return {
      cameraSupported,
      galleryFallbackRequired: !cameraSupported,
      recommendedMaxDim: 2400,
      liveEdgeIntervalMs: 220,
      profile: 'high-performance',
      notes,
    };
  }

  return {
    cameraSupported,
    galleryFallbackRequired: !cameraSupported,
    recommendedMaxDim: 2000,
    liveEdgeIntervalMs: 360,
    profile: 'standard',
    notes,
  };
}

export function buildScanPdfFilename(
  preset: ScanPresetId,
  pageCount: number,
  date = new Date()
): string {
  const stamp = date.toISOString().slice(0, 10);
  const label =
    preset === 'receipt'
      ? 'Receipt'
      : preset === 'notes'
        ? 'Notes'
        : preset === 'book'
          ? 'Book'
          : 'Scan';
  const suffix = pageCount > 1 ? ` (${pageCount}p)` : '';
  return `${label} ${stamp}${suffix}.pdf`;
}

export function sanitizePdfFilename(raw: string, fallback = 'Scan.pdf'): string {
  const cleaned = raw.trim().replace(/[\\/:*?"<>|]+/g, ' ').replace(/\s+/g, ' ').trim();
  if (!cleaned) return fallback;
  return cleaned.toLowerCase().endsWith('.pdf') ? cleaned : `${cleaned}.pdf`;
}

const BASE64_CHARS = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';

function decodeBase64(b64: string): Uint8Array {
  if (typeof atob === 'function') {
    const bin = atob(b64);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  }
  const clean = b64.replace(/[^A-Za-z0-9+/]/g, '');
  const outLen = Math.floor((clean.length * 3) / 4);
  const out = new Uint8Array(outLen);
  let pos = 0;
  for (let i = 0; i < clean.length; i += 4) {
    const a = BASE64_CHARS.indexOf(clean[i]);
    const b = BASE64_CHARS.indexOf(clean[i + 1]);
    const c = i + 2 < clean.length ? BASE64_CHARS.indexOf(clean[i + 2]) : -1;
    const d = i + 3 < clean.length ? BASE64_CHARS.indexOf(clean[i + 3]) : -1;
    if (a < 0 || b < 0) break;
    if (pos < outLen) out[pos++] = (a << 2) | (b >> 4);
    if (c >= 0 && pos < outLen) out[pos++] = ((b & 15) << 4) | (c >> 2);
    if (d >= 0 && pos < outLen) out[pos++] = ((c & 3) << 6) | d;
  }
  return out.subarray(0, pos);
}

export function decodeImageDataUrl(dataUrl: string): {
  bytes: Uint8Array;
  format: 'jpeg' | 'png';
} {
  const match = /^data:(image\/(?:jpeg|jpg|png));base64,([A-Za-z0-9+/=\s]+)$/i.exec(dataUrl.trim());
  if (!match) {
    throw new Error('Scanned page image must be a base64-encoded JPEG or PNG data URL.');
  }
  const mime = match[1].toLowerCase();
  const payload = match[2].replace(/\s+/g, '');
  const bytes = decodeBase64(payload);
  if (bytes.length === 0) {
    throw new Error('Scanned page image data is empty.');
  }
  return {
    bytes,
    format: mime.includes('png') ? 'png' : 'jpeg',
  };
}

export interface ScanPdfInputPage {
  dataUrl: string;
  width?: number;
  height?: number;
}

/**
 * Pure pdf-lib PDF builder for scanned pages (works identically in browser and Bun/Node tests).
 */
export async function generateScannedPdfBytes(
  pages: readonly ScanPdfInputPage[],
  options: ScanPdfBuildOptions,
  onProgress?: (current: number, total: number) => void
): Promise<Uint8Array> {
  if (!Array.isArray(pages) || pages.length === 0) {
    throw new Error('Capture or import at least one page before generating a PDF.');
  }

  const pdf = await PDFDocument.create();
  const title = sanitizePdfFilename(options.title).replace(/\.pdf$/i, '');
  pdf.setTitle(title);
  pdf.setCreator('PdfCraft On-Device Scanner');
  pdf.setProducer('PdfCraft Offline Engine');
  pdf.setCreationDate(new Date());

  // Touch standard font metadata only if we ever need annotations; zero network font fetches.
  void StandardFonts;

  const margin = clampRange(options.marginPt ?? (options.pageSize === 'auto' ? 0 : 18), 0, 72);

  for (let i = 0; i < pages.length; i++) {
    const item = pages[i];
    const { bytes, format } = decodeImageDataUrl(item.dataUrl);
    const img = format === 'png' ? await pdf.embedPng(bytes) : await pdf.embedJpg(bytes);

    const imgW = Math.max(1, item.width || img.width);
    const imgH = Math.max(1, item.height || img.height);
    const isLandscape = imgW > imgH * 1.05;

    let pageW: number;
    let pageH: number;

    switch (options.pageSize) {
      case 'a4':
        pageW = isLandscape ? 841.89 : 595.28;
        pageH = isLandscape ? 595.28 : 841.89;
        break;
      case 'letter':
        pageW = isLandscape ? 792 : 612;
        pageH = isLandscape ? 612 : 792;
        break;
      case 'receipt': {
        // 80mm thermal roll width (≈226.77 pt), auto height proportional to scan.
        pageW = 226.77;
        const innerW = Math.max(80, pageW - margin * 2);
        const scaledH = (imgH / imgW) * innerW;
        pageH = clampRange(scaledH + margin * 2, 180, 3200);
        break;
      }
      case 'auto':
      default: {
        // Fit cleanly around US Letter/A4 scale while preserving exact scan aspect ratio.
        const maxSide = 841.89;
        const scale = Math.min(maxSide / Math.max(imgW, imgH), 1);
        pageW = Math.max(180, imgW * scale + margin * 2);
        pageH = Math.max(180, imgH * scale + margin * 2);
        break;
      }
    }

    const page = pdf.addPage([pageW, pageH]);
    const availW = Math.max(20, pageW - margin * 2);
    const availH = Math.max(20, pageH - margin * 2);
    const fitScale = Math.min(availW / imgW, availH / imgH);
    const drawW = imgW * fitScale;
    const drawH = imgH * fitScale;

    page.drawImage(img, {
      x: (pageW - drawW) / 2,
      y: (pageH - drawH) / 2,
      width: drawW,
      height: drawH,
    });

    onProgress?.(i + 1, pages.length);
  }

  return pdf.save();
}
