import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { PDFDocument } from 'pdf-lib';
import {
  analyzeScanLighting,
  applyScanEnhancements,
  createPixelBuffer,
  detectDocumentEdges,
  processScanPage,
  rotatePixelBuffer,
  warpPerspective,
  type PixelBuffer,
} from '../src/scanner/imageProcessing.ts';
import {
  SCAN_PRESETS,
  assessDeviceCapabilities,
  buildScanPdfFilename,
  classifyCameraError,
  computeQuadOutputDimensions,
  createAdjustmentsForPreset,
  generateScannedPdfBytes,
  isConvexQuad,
  orderQuadCorners,
  removeScanPage,
  reorderScanPages,
  rotateQuad90CW,
  sanitizePdfFilename,
  type ScanQuad,
} from '../src/scanner/scannerModel.ts';

function setPixel(buf: PixelBuffer, x: number, y: number, r: number, g: number, b: number) {
  if (x < 0 || y < 0 || x >= buf.width || y >= buf.height) return;
  const i = (y * buf.width + x) * 4;
  buf.data[i] = r;
  buf.data[i + 1] = g;
  buf.data[i + 2] = b;
  buf.data[i + 3] = 255;
}

/** Point-in-convex-quad test for rendering synthetic skewed pages. */
function isInsideQuad(px: number, py: number, pts: Array<{ x: number; y: number }>): boolean {
  let sign = 0;
  for (let i = 0; i < 4; i++) {
    const a = pts[i];
    const b = pts[(i + 1) % 4];
    const cross = (b.x - a.x) * (py - a.y) - (b.y - a.y) * (px - a.x);
    if (Math.abs(cross) < 1e-6) continue;
    const s = cross > 0 ? 1 : -1;
    if (sign === 0) sign = s;
    else if (sign !== s) return false;
  }
  return true;
}

function makeSkewedDocumentScene(options?: {
  width?: number;
  height?: number;
  shadow?: boolean;
  lowLight?: boolean;
  withTextBars?: boolean;
  quadPx?: Array<{ x: number; y: number }>;
}): { buf: PixelBuffer; quad: ScanQuad } {
  const w = options?.width ?? 240;
  const h = options?.height ?? 180;
  const buf = createPixelBuffer(w, h);
  const quadPx = options?.quadPx ?? [
    { x: 42, y: 24 },
    { x: 204, y: 34 },
    { x: 218, y: 156 },
    { x: 24, y: 148 },
  ];

  const baseBg = options?.lowLight ? 22 : 45;
  const basePaper = options?.lowLight ? 115 : 238;

  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const inside = isInsideQuad(x, y, quadPx);
      let v = inside ? basePaper : baseBg;
      if (options?.shadow) {
        // Strong left-to-right diagonal shadow gradient across the page.
        const shadowFactor = 0.42 + 0.58 * ((x / w) * 0.75 + (y / h) * 0.25);
        v *= shadowFactor;
      }
      if (inside && options?.withTextBars) {
        // Horizontal dark ink lines simulating receipt/printed text.
        if (y % 14 >= 6 && y % 14 <= 8 && x > 62 && x < 182 && (x % 9 < 7)) {
          v *= 0.22;
        }
      }
      const c = Math.max(0, Math.min(255, Math.round(v)));
      setPixel(buf, x, y, c, c, c);
    }
  }

  return {
    buf,
    quad: {
      tl: { x: quadPx[0].x / (w - 1), y: quadPx[0].y / (h - 1) },
      tr: { x: quadPx[1].x / (w - 1), y: quadPx[1].y / (h - 1) },
      br: { x: quadPx[2].x / (w - 1), y: quadPx[2].y / (h - 1) },
      bl: { x: quadPx[3].x / (w - 1), y: quadPx[3].y / (h - 1) },
    },
  };
}

/** Tiny valid 1x1 PNG encoded as base64 data URL (used for pure pdf-lib tests). */
const TINY_PNG_DATA_URL =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';

describe('PC-019 Document Scanner Geometry & Presets', () => {
  it('orders corners clockwise, validates convexity, and rotates quads 360 degrees accurately', () => {
    const scrambled = [
      { x: 0.9, y: 0.85 },
      { x: 0.12, y: 0.14 },
      { x: 0.1, y: 0.88 },
      { x: 0.88, y: 0.12 },
    ];
    const ordered = orderQuadCorners(scrambled);
    assert.ok(isConvexQuad(ordered));
    assert.ok(ordered.tl.x < 0.2 && ordered.tl.y < 0.2);
    assert.ok(ordered.br.x > 0.8 && ordered.br.y > 0.8);

    const bowtie: ScanQuad = {
      tl: { x: 0.1, y: 0.1 },
      tr: { x: 0.9, y: 0.9 },
      br: { x: 0.9, y: 0.1 },
      bl: { x: 0.1, y: 0.9 },
    };
    assert.equal(isConvexQuad(bowtie), false);

    let r = ordered;
    for (let i = 0; i < 4; i++) r = rotateQuad90CW(r);
    assert.ok(Math.abs(r.tl.x - ordered.tl.x) < 1e-6);
    assert.ok(Math.abs(r.tl.y - ordered.tl.y) < 1e-6);

    const dims = computeQuadOutputDimensions(2000, 1500, ordered, 1200);
    assert.ok(Math.max(dims.width, dims.height) <= 1200);
    assert.ok(dims.width > 300 && dims.height > 300);
  });

  it('provides distinct presets for receipts, notes, books, and printed pages', () => {
    assert.equal(SCAN_PRESETS.receipt.defaults.mode, 'bw');
    assert.equal(SCAN_PRESETS.receipt.recommendedPageSize, 'receipt');
    assert.equal(SCAN_PRESETS.book.defaults.mode, 'grayscale');
    assert.equal(SCAN_PRESETS.notes.defaults.mode, 'enhanced');
    assert.equal(SCAN_PRESETS.printed.defaults.mode, 'enhanced');
  });

  it('reorders and deletes multi-page sessions safely', () => {
    const pages = [{ id: 'p1' }, { id: 'p2' }, { id: 'p3' }];
    assert.deepEqual(
      reorderScanPages(pages, 0, 2).map((p) => p.id),
      ['p2', 'p3', 'p1']
    );
    assert.deepEqual(
      reorderScanPages(pages, -1, 2).map((p) => p.id),
      ['p1', 'p2', 'p3']
    );
    assert.deepEqual(
      removeScanPage(pages, 'p2').map((p) => p.id),
      ['p1', 'p3']
    );
  });
});

describe('PC-019 Edge Detection, Perspective Warp & Image Enhancement', () => {
  it('detects edges of a skewed bright page on a dark desk accurately', () => {
    const { buf, quad } = makeSkewedDocumentScene({ withTextBars: true });
    const result = detectDocumentEdges(buf);
    assert.ok(result.method !== 'fallback', `expected contour/bright detection, got ${result.method}`);
    assert.ok(result.confidence > 0.5, `confidence too low: ${result.confidence}`);

    for (const key of ['tl', 'tr', 'br', 'bl'] as const) {
      const dx = Math.abs(result.quad[key].x - quad[key].x);
      const dy = Math.abs(result.quad[key].y - quad[key].y);
      assert.ok(dx < 0.08 && dy < 0.08, `corner ${key} off by (${dx.toFixed(3)}, ${dy.toFixed(3)})`);
    }
  });

  it('falls back safely with warning on a completely uniform frame', () => {
    const flat = createPixelBuffer(120, 120);
    flat.data.fill(180);
    const result = detectDocumentEdges(flat);
    assert.equal(result.method, 'fallback');
    assert.ok(result.warnings.length > 0);
  });

  it('rectifies perspective skew so output corners contain paper instead of desk background', () => {
    const { buf, quad } = makeSkewedDocumentScene();
    const warped = warpPerspective(buf, quad, 400);
    assert.ok(warped.width > 120 && warped.height > 90);
    // Inset slightly inside warped corners: all 4 should be bright paper (> 200), not dark desk (45).
    const sample = (x: number, y: number) => warped.data[(y * warped.width + x) * 4];
    assert.ok(sample(6, 6) > 190);
    assert.ok(sample(warped.width - 7, 6) > 190);
    assert.ok(sample(warped.width - 7, warped.height - 7) > 190);
    assert.ok(sample(6, warped.height - 7) > 190);
  });

  it('rotates images losslessly 0 -> 90 -> 90 -> 90 -> 90 back to original orientation', () => {
    const src = createPixelBuffer(20, 12);
    setPixel(src, 1, 2, 220, 40, 80);
    const r90 = rotatePixelBuffer(src, 90);
    assert.equal(r90.width, 12);
    assert.equal(r90.height, 20);
    const r360 = rotatePixelBuffer(
      rotatePixelBuffer(rotatePixelBuffer(r90, 90), 90),
      90
    );
    assert.equal(r360.width, 20);
    assert.equal(r360.height, 12);
    const idx = (2 * 20 + 1) * 4;
    assert.equal(r360.data[idx], 220);
    assert.equal(r360.data[idx + 1], 40);
    assert.equal(r360.data[idx + 2], 80);
  });

  it('flags low light and uneven shadows and dramatically flattens backgrounds locally', () => {
    const { buf } = makeSkewedDocumentScene({
      shadow: true,
      lowLight: true,
      withTextBars: true,
    });
    const light = analyzeScanLighting(buf);
    assert.equal(light.isLowLight, true);
    assert.ok(light.hasUnevenBackground || light.hasHeavyShadows);
    assert.ok(light.hints.length > 0);

    // Shadowed receipt processed in B&W adaptive mode keeps white paper bright on BOTH left (shadow) & right (lit) edges.
    const page = createPixelBuffer(180, 120);
    for (let y = 0; y < page.height; y++) {
      for (let x = 0; x < page.width; x++) {
        const grad = 0.38 + 0.62 * (x / page.width);
        let v = 235 * grad;
        // Two dark ink stripes: one in deep shadow (x=30), one in bright light (x=140).
        if ((x >= 28 && x <= 32) || (x >= 138 && x <= 142)) {
          if (y > 20 && y < 100) v *= 0.25;
        }
        const c = Math.round(v);
        setPixel(page, x, y, c, c, c);
      }
    }

    const bw = applyScanEnhancements(page, createAdjustmentsForPreset('receipt'));
    const px = (x: number, y: number) => bw.data[(y * bw.width + x) * 4];
    // Paper background on both shadowed left & bright right should be clean white.
    assert.ok(px(10, 60) > 220, `shadowed paper stayed too dark: ${px(10, 60)}`);
    assert.ok(px(165, 60) > 220, `bright paper was not white: ${px(165, 60)}`);
    // Text strokes in both shadow and bright regions should be dark ink.
    assert.ok(px(30, 60) < 40, `shadowed ink washed out: ${px(30, 60)}`);
    assert.ok(px(140, 60) < 40, `bright ink washed out: ${px(140, 60)}`);

    // Grayscale mode produces identical R=G=B channels.
    const gray = applyScanEnhancements(page, createAdjustmentsForPreset('book'));
    assert.equal(gray.data[100], gray.data[101]);
    assert.equal(gray.data[101], gray.data[102]);
  });

  it('runs full processScanPage pipeline end-to-end safely', () => {
    const { buf, quad } = makeSkewedDocumentScene({ shadow: true, withTextBars: true });
    const out = processScanPage(buf, quad, createAdjustmentsForPreset('printed', 90), 500);
    assert.ok(out.width > 50 && out.height > 50);
  });
});

describe('PC-019 Camera Permissions, Device Compatibility & PDF Generation', () => {
  it('classifies camera permission and hardware errors with actionable fallback guidance', () => {
    assert.equal(classifyCameraError({ name: 'NotAllowedError' }).state, 'permission-denied');
    assert.equal(classifyCameraError({ name: 'NotFoundError' }).state, 'not-found');
    assert.equal(classifyCameraError({ name: 'NotReadableError' }).state, 'in-use');
    assert.equal(classifyCameraError({ name: 'SecurityError' }).state, 'insecure-context');
    assert.equal(classifyCameraError({ name: 'TypeError' }).state, 'unsupported');
    assert.equal(classifyCameraError(new Error('weird failure')).state, 'unknown');
  });

  it('evaluates low-memory, standard, high-performance, and insecure device profiles', () => {
    const low = assessDeviceCapabilities({
      hasMediaDevices: false,
      hasGetUserMedia: false,
      hasPermissionsApi: false,
      isSecureContext: false,
      hasCanvas2d: true,
      deviceMemoryGb: 2,
      hardwareConcurrency: 2,
    });
    assert.equal(low.cameraSupported, false);
    assert.equal(low.galleryFallbackRequired, true);
    assert.equal(low.profile, 'low-memory');
    assert.equal(low.recommendedMaxDim, 1600);

    const high = assessDeviceCapabilities({
      hasMediaDevices: true,
      hasGetUserMedia: true,
      hasPermissionsApi: true,
      isSecureContext: true,
      hasCanvas2d: true,
      deviceMemoryGb: 8,
      hardwareConcurrency: 8,
    });
    assert.equal(high.cameraSupported, true);
    assert.equal(high.profile, 'high-performance');
    assert.equal(high.recommendedMaxDim, 2400);
  });

  it('builds valid multi-page A4 and 80mm receipt PDFs offline and rejects empty inputs', async () => {
    await assert.rejects(() =>
      generateScannedPdfBytes([], { title: 'Empty', pageSize: 'a4', quality: 'balanced' })
    );

    const progress: number[] = [];
    const bytes = await generateScannedPdfBytes(
      [
        { dataUrl: TINY_PNG_DATA_URL, width: 800, height: 1130 },
        { dataUrl: TINY_PNG_DATA_URL, width: 600, height: 1800 },
      ],
      { title: 'Receipt Bundle', pageSize: 'receipt', quality: 'balanced' },
      (cur) => progress.push(cur)
    );
    assert.deepEqual(progress, [1, 2]);
    assert.equal(new TextDecoder().decode(bytes.slice(0, 5)), '%PDF-');

    const parsed = await PDFDocument.load(bytes);
    assert.equal(parsed.getPageCount(), 2);
    assert.equal(parsed.getTitle(), 'Receipt Bundle');
    assert.equal(parsed.getCreator(), 'PdfCraft On-Device Scanner');
    const [p1, p2] = parsed.getPages();
    assert.ok(Math.abs(p1.getSize().width - 226.77) < 1);
    assert.ok(p2.getSize().height > p1.getSize().height);

    const a4Bytes = await generateScannedPdfBytes(
      [{ dataUrl: TINY_PNG_DATA_URL, width: 1200, height: 800 }],
      { title: 'Landscape Book', pageSize: 'a4', quality: 'crisp' }
    );
    const a4Doc = await PDFDocument.load(a4Bytes);
    const { width, height } = a4Doc.getPage(0).getSize();
    assert.ok(width > height);

    assert.equal(sanitizePdfFilename('  my/bad:scan*name  '), 'my bad scan name.pdf');
    assert.equal(buildScanPdfFilename('receipt', 3, new Date('2027-01-02T00:00:00Z')), 'Receipt 2027-01-02 (3p).pdf');
  });
});
