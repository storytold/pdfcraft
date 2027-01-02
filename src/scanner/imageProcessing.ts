/**
 * PC-019: Pure On-Device Document Scanner Image Processing Pipeline.
 *
 * Implements:
 * - Lighting, shadow, contrast & blur diagnostics
 * - Automatic document edge & corner detection (Sobel + bright-paper contour)
 * - Exact planar homography perspective correction (bilinear interpolation)
 * - Lossless 0/90/180/270 rotation
 * - Integral-image illumination normalization (shadow & uneven bg removal)
 * - Color enhancement, grayscale & Bradley-Roth adaptive black-and-white
 *
 * Zero DOM dependencies — operates purely on RGBA pixel buffers so the full
 * computer-vision pipeline is deterministically testable in Bun/Node.
 */

import {
  DEFAULT_INSET_QUAD,
  clampQuad,
  clampRange,
  computeQuadOutputDimensions,
  isConvexQuad,
  orderQuadCorners,
  quadArea,
  type NormalizedPoint,
  type ScanAdjustments,
  type ScanQuad,
  type ScanRotation,
} from './scannerModel.ts';

export interface PixelBuffer {
  data: Uint8ClampedArray;
  width: number;
  height: number;
}

export interface LightingAnalysis {
  meanLuminance: number; // 0..255
  p5: number;
  p95: number;
  contrastSpread: number;
  shadowRatio: number; // fraction of dark pixels < 70
  unevennessScore: number; // 0..1 quadrant luminance spread
  blurVariance: number; // Laplacian variance heuristic
  isLowLight: boolean;
  hasHeavyShadows: boolean;
  hasUnevenBackground: boolean;
  isLowContrast: boolean;
  isPossiblyBlurry: boolean;
  hints: string[];
}

export interface EdgeDetectionResult {
  quad: ScanQuad;
  confidence: number; // 0..1
  method: 'edge-contour' | 'bright-region' | 'fallback';
  warnings: string[];
}

export const MAX_SCAN_DIMENSION = 2600;
const DETECT_MAX_DIM = 240;

export function assertValidPixelBuffer(buf: PixelBuffer): void {
  if (!buf || !buf.data || buf.width <= 0 || buf.height <= 0) {
    throw new Error('Invalid image buffer dimensions.');
  }
  const expected = buf.width * buf.height * 4;
  if (buf.data.length < expected) {
    throw new Error('Image buffer byte length does not match width × height × 4.');
  }
  if (buf.width > 12000 || buf.height > 12000) {
    throw new Error('Image dimensions exceed safe on-device processing limit.');
  }
}

export function createPixelBuffer(width: number, height: number): PixelBuffer {
  const w = Math.max(1, Math.round(width));
  const h = Math.max(1, Math.round(height));
  return {
    data: new Uint8ClampedArray(w * h * 4),
    width: w,
    height: h,
  };
}

export function clonePixelBuffer(src: PixelBuffer): PixelBuffer {
  assertValidPixelBuffer(src);
  return {
    data: new Uint8ClampedArray(src.data),
    width: src.width,
    height: src.height,
  };
}

function luma(r: number, g: number, b: number): number {
  return 0.299 * r + 0.587 * g + 0.114 * b;
}

/** Fast bilinear downscale for preview, edge detection, and memory capping. */
export function resizePixelBuffer(src: PixelBuffer, maxDim: number): PixelBuffer {
  assertValidPixelBuffer(src);
  const longest = Math.max(src.width, src.height);
  if (longest <= maxDim) return clonePixelBuffer(src);
  const scale = maxDim / longest;
  const dstW = Math.max(1, Math.round(src.width * scale));
  const dstH = Math.max(1, Math.round(src.height * scale));
  const dst = createPixelBuffer(dstW, dstH);

  const sxScale = src.width / dstW;
  const syScale = src.height / dstH;

  for (let y = 0; y < dstH; y++) {
    const sy = Math.min(src.height - 1, (y + 0.5) * syScale - 0.5);
    const y0 = Math.max(0, Math.floor(sy));
    const y1 = Math.min(src.height - 1, y0 + 1);
    const fy = sy - y0;

    for (let x = 0; x < dstW; x++) {
      const sx = Math.min(src.width - 1, (x + 0.5) * sxScale - 0.5);
      const x0 = Math.max(0, Math.floor(sx));
      const x1 = Math.min(src.width - 1, x0 + 1);
      const fx = sx - x0;

      const i00 = (y0 * src.width + x0) * 4;
      const i10 = (y0 * src.width + x1) * 4;
      const i01 = (y1 * src.width + x0) * 4;
      const i11 = (y1 * src.width + x1) * 4;
      const di = (y * dstW + x) * 4;

      for (let c = 0; c < 3; c++) {
        const top = src.data[i00 + c] * (1 - fx) + src.data[i10 + c] * fx;
        const bot = src.data[i01 + c] * (1 - fx) + src.data[i11 + c] * fx;
        dst.data[di + c] = Math.round(top * (1 - fy) + bot * fy);
      }
      dst.data[di + 3] = 255;
    }
  }
  return dst;
}

function toGrayFloat(src: PixelBuffer): Float32Array {
  const n = src.width * src.height;
  const gray = new Float32Array(n);
  const d = src.data;
  for (let i = 0; i < n; i++) {
    const p = i * 4;
    gray[i] = luma(d[p], d[p + 1], d[p + 2]);
  }
  return gray;
}

/** Computes a 64-bit safe integral image of width (w+1) x (h+1). */
function buildIntegralImage(gray: Float32Array, w: number, h: number): Float64Array {
  const stride = w + 1;
  const int = new Float64Array(stride * (h + 1));
  for (let y = 0; y < h; y++) {
    let rowSum = 0;
    const rowOff = (y + 1) * stride;
    const prevOff = y * stride;
    const gOff = y * w;
    for (let x = 0; x < w; x++) {
      rowSum += gray[gOff + x];
      int[rowOff + x + 1] = int[prevOff + x + 1] + rowSum;
    }
  }
  return int;
}

function rectMean(
  int: Float64Array,
  stride: number,
  x0: number,
  y0: number,
  x1: number,
  y1: number
): number {
  const area = Math.max(1, (x1 - x0) * (y1 - y0));
  const sum =
    int[y1 * stride + x1] -
    int[y0 * stride + x1] -
    int[y1 * stride + x0] +
    int[y0 * stride + x0];
  return sum / area;
}

/** Evaluates low light, shadows, uneven backgrounds, contrast, and possible blur. */
export function analyzeScanLighting(src: PixelBuffer): LightingAnalysis {
  assertValidPixelBuffer(src);
  const small = resizePixelBuffer(src, 220);
  const gray = toGrayFloat(small);
  const w = small.width;
  const h = small.height;
  const n = w * h;

  const hist = new Uint32Array(256);
  let sum = 0;
  let darkCount = 0;

  for (let i = 0; i < n; i++) {
    const v = clampRange(Math.round(gray[i]), 0, 255);
    hist[v]++;
    sum += v;
    if (v < 70) darkCount++;
  }

  const meanLuminance = sum / Math.max(1, n);
  const shadowRatio = darkCount / Math.max(1, n);

  const percentile = (frac: number): number => {
    const target = n * frac;
    let acc = 0;
    for (let i = 0; i < 256; i++) {
      acc += hist[i];
      if (acc >= target) return i;
    }
    return 255;
  };
  const p5 = percentile(0.05);
  const p95 = percentile(0.95);
  const contrastSpread = p95 - p5;

  // Quadrant luminance spread detects uneven lamp lighting / shadows across page.
  const qSums = [0, 0, 0, 0];
  const qCounts = [0, 0, 0, 0];
  const halfW = Math.max(1, w >> 1);
  const halfH = Math.max(1, h >> 1);
  for (let y = 0; y < h; y++) {
    const qy = y < halfH ? 0 : 2;
    for (let x = 0; x < w; x++) {
      const q = qy + (x < halfW ? 0 : 1);
      qSums[q] += gray[y * w + x];
      qCounts[q]++;
    }
  }
  const qMeans = qSums.map((s, i) => s / Math.max(1, qCounts[i]));
  const unevenScale = Math.max(95, contrastSpread, p95);
  const unevennessScore = clampRange((Math.max(...qMeans) - Math.min(...qMeans)) / unevenScale, 0, 1);

  // Variance of discrete Laplacian for blur detection.
  let lapSum = 0;
  let lapSqSum = 0;
  let lapCount = 0;
  for (let y = 1; y < h - 1; y++) {
    for (let x = 1; x < w - 1; x++) {
      const idx = y * w + x;
      const lap =
        gray[idx - 1] +
        gray[idx + 1] +
        gray[idx - w] +
        gray[idx + w] -
        4 * gray[idx];
      lapSum += lap;
      lapSqSum += lap * lap;
      lapCount++;
    }
  }
  const lapMean = lapSum / Math.max(1, lapCount);
  const blurVariance = Math.max(0, lapSqSum / Math.max(1, lapCount) - lapMean * lapMean);

  const isLowLight = meanLuminance < 95;
  const hasHeavyShadows = shadowRatio > 0.28 && p95 > 80;
  const hasUnevenBackground = unevennessScore > 0.2;
  const isLowContrast = contrastSpread < 65;
  const isPossiblyBlurry = blurVariance < 28;

  const hints: string[] = [];
  if (isLowLight) hints.push('Low light detected — shadow removal and brightness boost recommended.');
  if (hasHeavyShadows) hints.push('Strong shadows detected — try Enhanced or B&W mode.');
  if (hasUnevenBackground) hints.push('Uneven lighting detected — background normalization enabled.');
  if (isLowContrast) hints.push('Low contrast — increase Contrast or switch to Receipt B&W mode.');
  if (isPossiblyBlurry) hints.push('Image looks soft — steady the camera or raise Sharpness.');

  return {
    meanLuminance,
    p5,
    p95,
    contrastSpread,
    shadowRatio,
    unevennessScore,
    blurVariance,
    isLowLight,
    hasHeavyShadows,
    hasUnevenBackground,
    isLowContrast,
    isPossiblyBlurry,
    hints,
  };
}

function boxBlur3x3(gray: Float32Array, w: number, h: number): Float32Array {
  const out = new Float32Array(w * h);
  for (let y = 0; y < h; y++) {
    const y0 = Math.max(0, y - 1);
    const y1 = Math.min(h - 1, y + 1);
    for (let x = 0; x < w; x++) {
      const x0 = Math.max(0, x - 1);
      const x1 = Math.min(w - 1, x + 1);
      let sum = 0;
      let cnt = 0;
      for (let yy = y0; yy <= y1; yy++) {
        for (let xx = x0; xx <= x1; xx++) {
          sum += gray[yy * w + xx];
          cnt++;
        }
      }
      out[y * w + x] = sum / cnt;
    }
  }
  return out;
}

/** Otsu optimal threshold on a [0..255] float array. */
function otsuThreshold(values: Float32Array): number {
  const hist = new Uint32Array(256);
  const n = values.length;
  for (let i = 0; i < n; i++) {
    hist[clampRange(Math.round(values[i]), 0, 255)]++;
  }
  let totalSum = 0;
  for (let i = 0; i < 256; i++) totalSum += i * hist[i];

  let wB = 0;
  let sumB = 0;
  let maxVar = -1;
  let threshold = 128;

  for (let t = 0; t < 256; t++) {
    wB += hist[t];
    if (wB === 0) continue;
    const wF = n - wB;
    if (wF === 0) break;
    sumB += t * hist[t];
    const mB = sumB / wB;
    const mF = (totalSum - sumB) / wF;
    const between = wB * wF * (mB - mF) * (mB - mF);
    if (between > maxVar) {
      maxVar = between;
      threshold = t;
    }
  }
  return threshold;
}

function findLargestComponentMask(binary: Uint8Array, w: number, h: number): {
  pixels: Array<{ x: number; y: number }>;
  area: number;
} {
  const visited = new Uint8Array(w * h);
  const queue = new Int32Array(w * h);
  let bestPixels: Array<{ x: number; y: number }> = [];

  for (let start = 0; start < w * h; start++) {
    if (!binary[start] || visited[start]) continue;
    let head = 0;
    let tail = 0;
    queue[tail++] = start;
    visited[start] = 1;
    const comp: Array<{ x: number; y: number }> = [];

    while (head < tail) {
      const idx = queue[head++];
      const x = idx % w;
      const y = (idx - x) / w;
      comp.push({ x, y });

      if (x > 0 && binary[idx - 1] && !visited[idx - 1]) {
        visited[idx - 1] = 1;
        queue[tail++] = idx - 1;
      }
      if (x < w - 1 && binary[idx + 1] && !visited[idx + 1]) {
        visited[idx + 1] = 1;
        queue[tail++] = idx + 1;
      }
      if (y > 0 && binary[idx - w] && !visited[idx - w]) {
        visited[idx - w] = 1;
        queue[tail++] = idx - w;
      }
      if (y < h - 1 && binary[idx + w] && !visited[idx + w]) {
        visited[idx + w] = 1;
        queue[tail++] = idx + w;
      }
    }

    if (comp.length > bestPixels.length) bestPixels = comp;
  }

  return { pixels: bestPixels, area: bestPixels.length };
}

function convexHull(points: readonly { x: number; y: number }[]): Array<{ x: number; y: number }> {
  if (points.length <= 3) return [...points];
  const pts = [...points].sort((a, b) => (a.x === b.x ? a.y - b.y : a.x - b.x));
  const cross2 = (o: { x: number; y: number }, a: { x: number; y: number }, b: { x: number; y: number }) =>
    (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x);

  const lower: Array<{ x: number; y: number }> = [];
  for (const p of pts) {
    while (lower.length >= 2 && cross2(lower[lower.length - 2], lower[lower.length - 1], p) <= 0) {
      lower.pop();
    }
    lower.push(p);
  }
  const upper: Array<{ x: number; y: number }> = [];
  for (let i = pts.length - 1; i >= 0; i--) {
    const p = pts[i];
    while (upper.length >= 2 && cross2(upper[upper.length - 2], upper[upper.length - 1], p) <= 0) {
      upper.pop();
    }
    upper.push(p);
  }
  lower.pop();
  upper.pop();
  return lower.concat(upper);
}

/**
 * Extracts the best 4-corner quadrilateral from a convex hull by greedily
 * keeping the 4 corners that maximize enclosed area.
 */
function hullToBestQuad(hull: readonly { x: number; y: number }[]): Array<{ x: number; y: number }> | null {
  if (hull.length < 4) return null;
  // Subsample hull to at most 24 evenly spaced vertices so O(n^4) search is tiny (<= 10k ops).
  let pts = [...hull];
  if (pts.length > 24) {
    const sampled: Array<{ x: number; y: number }> = [];
    const step = pts.length / 24;
    for (let i = 0; i < 24; i++) {
      sampled.push(pts[Math.floor(i * step)]);
    }
    pts = sampled;
  }

  const m = pts.length;
  let bestArea = -1;
  let bestQuad: Array<{ x: number; y: number }> | null = null;

  for (let a = 0; a < m - 3; a++) {
    for (let b = a + 1; b < m - 2; b++) {
      for (let c = b + 1; c < m - 1; c++) {
        for (let d = c + 1; d < m; d++) {
          const pa = pts[a];
          const pb = pts[b];
          const pc = pts[c];
          const pd = pts[d];
          const area =
            0.5 *
            Math.abs(
              pa.x * pb.y - pb.x * pa.y +
              pb.x * pc.y - pc.x * pb.y +
              pc.x * pd.y - pd.x * pc.y +
              pd.x * pa.y - pa.x * pd.y
            );
          if (area > bestArea) {
            bestArea = area;
            bestQuad = [pa, pb, pc, pd];
          }
        }
      }
    }
  }
  return bestQuad;
}

function quadEdgeStrength(
  quad: ScanQuad,
  gradMag: Float32Array,
  w: number,
  h: number
): number {
  const edges: Array<[NormalizedPoint, NormalizedPoint]> = [
    [quad.tl, quad.tr],
    [quad.tr, quad.br],
    [quad.br, quad.bl],
    [quad.bl, quad.tl],
  ];
  let sum = 0;
  let cnt = 0;
  for (const [a, b] of edges) {
    const steps = 20;
    for (let s = 1; s < steps; s++) {
      const t = s / steps;
      const px = Math.round((a.x + (b.x - a.x) * t) * (w - 1));
      const py = Math.round((a.y + (b.y - a.y) * t) * (h - 1));
      let bestLocal = 0;
      for (let dy = -2; dy <= 2; dy++) {
        const yy = clampRange(py + dy, 0, h - 1);
        for (let dx = -2; dx <= 2; dx++) {
          const xx = clampRange(px + dx, 0, w - 1);
          const v = gradMag[yy * w + xx];
          if (v > bestLocal) bestLocal = v;
        }
      }
      sum += bestLocal;
      cnt++;
    }
  }
  return sum / Math.max(1, cnt);
}

/**
 * Automatic document edge detector combining:
 * 1) Bright-paper segmentation (Otsu + morphological fill + largest component + max-area hull quad)
 * 2) Sobel edge strength scoring to pick the highest-confidence quad across bright-region & edge-contour candidates.
 */
export function detectDocumentEdges(src: PixelBuffer): EdgeDetectionResult {
  assertValidPixelBuffer(src);
  const warnings: string[] = [];
  const small = resizePixelBuffer(src, DETECT_MAX_DIM);
  const w = small.width;
  const h = small.height;
  const n = w * h;

  const blurred = boxBlur3x3(toGrayFloat(small), w, h);

  // Sobel gradient magnitude
  const grad = new Float32Array(n);
  let maxGrad = 1;
  for (let y = 1; y < h - 1; y++) {
    for (let x = 1; x < w - 1; x++) {
      const i = y * w + x;
      const gx =
        -blurred[i - w - 1] + blurred[i - w + 1] -
        2 * blurred[i - 1] + 2 * blurred[i + 1] -
        blurred[i + w - 1] + blurred[i + w + 1];
      const gy =
        -blurred[i - w - 1] - 2 * blurred[i - w] - blurred[i - w + 1] +
        blurred[i + w - 1] + 2 * blurred[i + w] + blurred[i + w + 1];
      const mag = Math.hypot(gx, gy);
      grad[i] = mag;
      if (mag > maxGrad) maxGrad = mag;
    }
  }

  // Candidate 1: Bright paper region vs darker desk/background (Otsu)
  const threshold = otsuThreshold(blurred);
  const brightMask = new Uint8Array(n);
  let brightCount = 0;
  for (let i = 0; i < n; i++) {
    if (blurred[i] >= threshold) {
      brightMask[i] = 1;
      brightCount++;
    }
  }

  let brightCandidate: { quad: ScanQuad; score: number; areaFrac: number } | null = null;
  if (brightCount > n * 0.08 && brightCount < n * 0.96) {
    const comp = findLargestComponentMask(brightMask, w, h);
    const areaFrac = comp.area / n;
    if (areaFrac >= 0.09 && areaFrac <= 0.95) {
      // Only take boundary pixels for fast convex hull
      const boundary: Array<{ x: number; y: number }> = [];
      for (const p of comp.pixels) {
        const idx = p.y * w + p.x;
        const onBorder =
          p.x === 0 || p.y === 0 || p.x === w - 1 || p.y === h - 1 ||
          !brightMask[idx - 1] || !brightMask[idx + 1] || !brightMask[idx - w] || !brightMask[idx + w];
        if (onBorder) boundary.push(p);
      }
      const hull = convexHull(boundary);
      const rawQuad = hullToBestQuad(hull);
      if (rawQuad) {
        const normQuad = orderQuadCorners(
          rawQuad.map((p) => ({ x: p.x / Math.max(1, w - 1), y: p.y / Math.max(1, h - 1) }))
        );
        if (isConvexQuad(normQuad, 0.08)) {
          const edgeScore = quadEdgeStrength(normQuad, grad, w, h) / maxGrad;
          brightCandidate = {
            quad: normQuad,
            score: clampRange(edgeScore * 1.4 + Math.min(0.45, areaFrac * 0.6), 0, 1),
            areaFrac,
          };
        }
      }
    }
  }

  // Candidate 2: High-gradient edge pixels (helps when paper tone is close to background)
  const edgeThreshold = Math.max(maxGrad * 0.24, 28);
  const edgePts: Array<{ x: number; y: number }> = [];
  for (let y = 2; y < h - 2; y++) {
    for (let x = 2; x < w - 2; x++) {
      if (grad[y * w + x] >= edgeThreshold) {
        edgePts.push({ x, y });
      }
    }
  }

  let edgeCandidate: { quad: ScanQuad; score: number } | null = null;
  if (edgePts.length >= 24) {
    const hull = convexHull(edgePts);
    const rawQuad = hullToBestQuad(hull);
    if (rawQuad) {
      const normQuad = orderQuadCorners(
        rawQuad.map((p) => ({ x: p.x / Math.max(1, w - 1), y: p.y / Math.max(1, h - 1) }))
      );
      const area = quadArea(normQuad);
      if (area >= 0.1 && area <= 0.96 && isConvexQuad(normQuad, 0.09)) {
        const edgeScore = quadEdgeStrength(normQuad, grad, w, h) / maxGrad;
        edgeCandidate = {
          quad: normQuad,
          score: clampRange(edgeScore * 1.35 + Math.min(0.35, area * 0.4), 0, 1),
        };
      }
    }
  }

  // Choose stronger candidate. Prefer brightCandidate when close because Otsu region handles text inside borders cleanly.
  if (brightCandidate && (!edgeCandidate || brightCandidate.score >= edgeCandidate.score * 0.92)) {
    const conf = clampRange(brightCandidate.score, 0.25, 0.99);
    return {
      quad: clampQuad(brightCandidate.quad),
      confidence: conf,
      method: 'bright-region',
      warnings,
    };
  }
  if (edgeCandidate && edgeCandidate.score >= 0.3) {
    return {
      quad: clampQuad(edgeCandidate.quad),
      confidence: clampRange(edgeCandidate.score, 0.25, 0.95),
      method: 'edge-contour',
      warnings,
    };
  }

  warnings.push('Document edges were unclear — adjust the crop handles manually if needed.');
  return {
    quad: clampQuad(DEFAULT_INSET_QUAD),
    confidence: 0.18,
    method: 'fallback',
    warnings,
  };
}

/**
 * Solves an 8x8 linear system A * x = b via Gaussian elimination with partial pivoting.
 * Returns null when the system is singular (degenerate/collinear quad).
 */
function solve8x8(A: number[][], b: number[]): number[] | null {
  const n = 8;
  const M = A.map((row, i) => [...row, b[i]]);

  for (let col = 0; col < n; col++) {
    let pivotRow = col;
    let maxVal = Math.abs(M[col][col]);
    for (let r = col + 1; r < n; r++) {
      const v = Math.abs(M[r][col]);
      if (v > maxVal) {
        maxVal = v;
        pivotRow = r;
      }
    }
    if (maxVal < 1e-10) return null;
    if (pivotRow !== col) {
      const tmp = M[col];
      M[col] = M[pivotRow];
      M[pivotRow] = tmp;
    }
    const pivot = M[col][col];
    for (let r = col + 1; r < n; r++) {
      const factor = M[r][col] / pivot;
      for (let c = col; c <= n; c++) {
        M[r][c] -= factor * M[col][c];
      }
    }
  }

  const x = new Array<number>(n).fill(0);
  for (let r = n - 1; r >= 0; r--) {
    let sum = M[r][n];
    for (let c = r + 1; c < n; c++) sum -= M[r][c] * x[c];
    x[r] = sum / M[r][r];
  }
  return x;
}

/** Computes homography matrix mapping dst rect (0..dstW-1, 0..dstH-1) -> src pixel coords. */
export function computeInverseHomography(
  dstW: number,
  dstH: number,
  srcQuadPx: readonly [
    { x: number; y: number },
    { x: number; y: number },
    { x: number; y: number },
    { x: number; y: number }
  ]
): number[] | null {
  const dstPts = [
    { x: 0, y: 0 },
    { x: Math.max(1, dstW - 1), y: 0 },
    { x: Math.max(1, dstW - 1), y: Math.max(1, dstH - 1) },
    { x: 0, y: Math.max(1, dstH - 1) },
  ];

  const A: number[][] = [];
  const b: number[] = [];

  for (let i = 0; i < 4; i++) {
    const u = dstPts[i].x;
    const v = dstPts[i].y;
    const x = srcQuadPx[i].x;
    const y = srcQuadPx[i].y;
    A.push([u, v, 1, 0, 0, 0, -u * x, -v * x]);
    b.push(x);
    A.push([0, 0, 0, u, v, 1, -u * y, -v * y]);
    b.push(y);
  }

  const h = solve8x8(A, b);
  return h ? [...h, 1] : null;
}

/** Exact planar perspective unwarping with bilinear sampling. */
export function warpPerspective(
  src: PixelBuffer,
  quad: ScanQuad,
  maxDim = MAX_SCAN_DIMENSION
): PixelBuffer {
  assertValidPixelBuffer(src);
  const q = clampQuad(quad);

  // Fast path for uncropped full frame.
  const isFull =
    Math.abs(q.tl.x) < 0.002 && Math.abs(q.tl.y) < 0.002 &&
    Math.abs(q.tr.x - 1) < 0.002 && Math.abs(q.tr.y) < 0.002 &&
    Math.abs(q.br.x - 1) < 0.002 && Math.abs(q.br.y - 1) < 0.002 &&
    Math.abs(q.bl.x) < 0.002 && Math.abs(q.bl.y - 1) < 0.002;
  if (isFull) return resizePixelBuffer(src, maxDim);

  const safeQuad = isConvexQuad(q, 0.005) ? q : DEFAULT_INSET_QUAD;
  const { width: dstW, height: dstH } = computeQuadOutputDimensions(
    src.width,
    src.height,
    safeQuad,
    maxDim
  );

  const sw1 = src.width - 1;
  const sh1 = src.height - 1;
  const H = computeInverseHomography(dstW, dstH, [
    { x: safeQuad.tl.x * sw1, y: safeQuad.tl.y * sh1 },
    { x: safeQuad.tr.x * sw1, y: safeQuad.tr.y * sh1 },
    { x: safeQuad.br.x * sw1, y: safeQuad.br.y * sh1 },
    { x: safeQuad.bl.x * sw1, y: safeQuad.bl.y * sh1 },
  ]);

  if (!H) return resizePixelBuffer(src, maxDim);

  const dst = createPixelBuffer(dstW, dstH);
  const sd = src.data;
  const dd = dst.data;
  const sw = src.width;
  const sh = src.height;

  for (let y = 0; y < dstH; y++) {
    const rowOff = y * dstW * 4;
    for (let x = 0; x < dstW; x++) {
      const denom = H[6] * x + H[7] * y + H[8];
      if (Math.abs(denom) < 1e-8) continue;
      const sx = (H[0] * x + H[1] * y + H[2]) / denom;
      const sy = (H[3] * x + H[4] * y + H[5]) / denom;

      const cx = clampRange(sx, 0, sw - 1);
      const cy = clampRange(sy, 0, sh - 1);
      const x0 = Math.floor(cx);
      const y0 = Math.floor(cy);
      const x1 = Math.min(sw - 1, x0 + 1);
      const y1 = Math.min(sh - 1, y0 + 1);
      const fx = cx - x0;
      const fy = cy - y0;

      const i00 = (y0 * sw + x0) * 4;
      const i10 = (y0 * sw + x1) * 4;
      const i01 = (y1 * sw + x0) * 4;
      const i11 = (y1 * sw + x1) * 4;
      const di = rowOff + x * 4;

      const w00 = (1 - fx) * (1 - fy);
      const w10 = fx * (1 - fy);
      const w01 = (1 - fx) * fy;
      const w11 = fx * fy;

      dd[di] = Math.round(sd[i00] * w00 + sd[i10] * w10 + sd[i01] * w01 + sd[i11] * w11);
      dd[di + 1] = Math.round(
        sd[i00 + 1] * w00 + sd[i10 + 1] * w10 + sd[i01 + 1] * w01 + sd[i11 + 1] * w11
      );
      dd[di + 2] = Math.round(
        sd[i00 + 2] * w00 + sd[i10 + 2] * w10 + sd[i01 + 2] * w01 + sd[i11 + 2] * w11
      );
      dd[di + 3] = 255;
    }
  }
  return dst;
}

/** Lossless 0 / 90 / 180 / 270 degree rotation. */
export function rotatePixelBuffer(src: PixelBuffer, rotation: ScanRotation): PixelBuffer {
  assertValidPixelBuffer(src);
  if (rotation === 0) return clonePixelBuffer(src);

  const w = src.width;
  const h = src.height;
  const sd = src.data;

  if (rotation === 180) {
    const dst = createPixelBuffer(w, h);
    const dd = dst.data;
    for (let y = 0; y < h; y++) {
      for (let x = 0; x < w; x++) {
        const si = (y * w + x) * 4;
        const di = ((h - 1 - y) * w + (w - 1 - x)) * 4;
        dd[di] = sd[si];
        dd[di + 1] = sd[si + 1];
        dd[di + 2] = sd[si + 2];
        dd[di + 3] = 255;
      }
    }
    return dst;
  }

  const dst = createPixelBuffer(h, w);
  const dd = dst.data;
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const si = (y * w + x) * 4;
      const dx = rotation === 90 ? h - 1 - y : y;
      const dy = rotation === 90 ? x : w - 1 - x;
      const di = (dy * h + dx) * 4;
      dd[di] = sd[si];
      dd[di + 1] = sd[si + 1];
      dd[di + 2] = sd[si + 2];
      dd[di + 3] = 255;
    }
  }
  return dst;
}

function applyUnsharpMask(buf: PixelBuffer, amount: number): void {
  if (amount <= 0.01) return;
  const w = buf.width;
  const h = buf.height;
  const src = new Uint8ClampedArray(buf.data);
  const dst = buf.data;

  for (let y = 1; y < h - 1; y++) {
    for (let x = 1; x < w - 1; x++) {
      const i = (y * w + x) * 4;
      for (let c = 0; c < 3; c++) {
        const center = src[i + c];
        const avg =
          (src[i - 4 + c] + src[i + 4 + c] + src[i - w * 4 + c] + src[i + w * 4 + c]) * 0.25;
        dst[i + c] = clampRange(Math.round(center + (center - avg) * amount), 0, 255);
      }
    }
  }
}

/**
 * Applies illumination normalization (shadow/uneven-bg removal), color mode
 * (`original` / `enhanced` / `grayscale` / `bw`), brightness/contrast, and sharpening.
 */
export function applyScanEnhancements(
  src: PixelBuffer,
  adjustments: Pick<
    ScanAdjustments,
    'mode' | 'contrast' | 'brightness' | 'shadowRemoval' | 'sharpness'
  >
): PixelBuffer {
  assertValidPixelBuffer(src);
  const out = clonePixelBuffer(src);
  const w = out.width;
  const h = out.height;
  const n = w * h;
  const d = out.data;

  const shadowStrength = clampRange(adjustments.shadowRemoval / 100, 0, 1);
  const contrastNorm = clampRange(adjustments.contrast / 100, -1, 1);
  const brightnessOffset = clampRange(adjustments.brightness, -100, 100) * 1.1;
  const contrastFactor = contrastNorm >= 0 ? 1 + contrastNorm * 1.45 : 1 + contrastNorm * 0.65;
  const sharpAmount = clampRange(adjustments.sharpness / 100, 0, 1) * 1.15;

  const needsLocalBg =
    adjustments.mode === 'bw' ||
    ((adjustments.mode === 'enhanced' || adjustments.mode === 'grayscale') && shadowStrength > 0.04);

  let gray: Float32Array | null = null;
  let intImg: Float64Array | null = null;
  const stride = w + 1;
  const radius = Math.max(10, Math.min(80, Math.round(Math.min(w, h) * 0.1)));

  if (needsLocalBg) {
    gray = toGrayFloat(out);
    intImg = buildIntegralImage(gray, w, h);
  }

  if (adjustments.mode === 'bw' && gray && intImg) {
    // Bradley-Roth integral-image adaptive threshold combined with shadow removal.
    // Higher contrast raises sensitivity so faint receipt ink stays crisp black.
    const tBias = 0.08 + (1 - clampRange((adjustments.contrast + 100) / 200, 0, 1)) * 0.14;
    const brightShift = adjustments.brightness * 0.35;
    const bwRadius = Math.max(8, Math.min(48, Math.round(Math.min(w, h) * 0.055)));

    for (let y = 0; y < h; y++) {
      const y0 = Math.max(0, y - bwRadius);
      const y1 = Math.min(h, y + bwRadius + 1);
      for (let x = 0; x < w; x++) {
        const x0 = Math.max(0, x - bwRadius);
        const x1 = Math.min(w, x + bwRadius + 1);
        const localMean = rectMean(intImg, stride, x0, y0, x1, y1);
        const gVal = gray[y * w + x] + brightShift;
        const threshold = localMean * (1 - tBias);
        // Gentle anti-aliased edge band for crisp, readable strokes
        const diff = gVal - threshold;
        const v = diff < -6 ? 0 : diff > 6 ? 255 : Math.round(((diff + 6) / 12) * 255);
        const di = (y * w + x) * 4;
        d[di] = v;
        d[di + 1] = v;
        d[di + 2] = v;
        d[di + 3] = 255;
      }
    }
    return out;
  }

  // Illumination flattening (preserves ink color for `enhanced` mode, flattens shadows & gradients).
  if (needsLocalBg && gray && intImg) {
    const targetWhite = 248;
    for (let y = 0; y < h; y++) {
      const y0 = Math.max(0, y - radius);
      const y1 = Math.min(h, y + radius + 1);
      for (let x = 0; x < w; x++) {
        const x0 = Math.max(0, x - radius);
        const x1 = Math.min(w, x + radius + 1);
        const localBg = Math.max(20, rectMean(intImg, stride, x0, y0, x1, y1));
        const di = (y * w + x) * 4;
        // Blend between original and illumination-flattened value based on shadowRemoval slider.
        const gain = clampRange((targetWhite / localBg) * shadowStrength + (1 - shadowStrength), 0.7, 3.6);
        d[di] = clampRange(Math.round(d[di] * gain), 0, 255);
        d[di + 1] = clampRange(Math.round(d[di + 1] * gain), 0, 255);
        d[di + 2] = clampRange(Math.round(d[di + 2] * gain), 0, 255);
      }
    }
  }

  // Auto white/black percentile stretch for Enhanced & Grayscale modes.
  let lo = 0;
  let hi = 255;
  if (adjustments.mode === 'enhanced' || adjustments.mode === 'grayscale') {
    const hist = new Uint32Array(256);
    for (let i = 0; i < n; i++) {
      const p = i * 4;
      hist[clampRange(Math.round(luma(d[p], d[p + 1], d[p + 2])), 0, 255)]++;
    }
    const lowTarget = n * 0.015;
    const highTarget = n * 0.96;
    let acc = 0;
    for (let i = 0; i < 256; i++) {
      acc += hist[i];
      if (acc >= lowTarget) {
        lo = i;
        break;
      }
    }
    acc = 0;
    for (let i = 0; i < 256; i++) {
      acc += hist[i];
      if (acc >= highTarget) {
        hi = i;
        break;
      }
    }
    if (hi - lo < 24) {
      lo = 0;
      hi = 255;
    }
  }
  const stretchScale = 255 / Math.max(1, hi - lo);

  for (let i = 0; i < n; i++) {
    const p = i * 4;
    if (adjustments.mode === 'grayscale') {
      let v = luma(d[p], d[p + 1], d[p + 2]);
      v = (v - lo) * stretchScale;
      v = (v - 128) * contrastFactor + 128 + brightnessOffset;
      const clamped = clampRange(Math.round(v), 0, 255);
      d[p] = clamped;
      d[p + 1] = clamped;
      d[p + 2] = clamped;
      d[p + 3] = 255;
    } else if (adjustments.mode === 'enhanced') {
      for (let c = 0; c < 3; c++) {
        let v = (d[p + c] - lo) * stretchScale;
        v = (v - 128) * contrastFactor + 128 + brightnessOffset;
        d[p + c] = clampRange(Math.round(v), 0, 255);
      }
      d[p + 3] = 255;
    } else {
      // original mode: only honor explicit brightness/contrast sliders
      for (let c = 0; c < 3; c++) {
        const v = (d[p + c] - 128) * contrastFactor + 128 + brightnessOffset;
        d[p + c] = clampRange(Math.round(v), 0, 255);
      }
      d[p + 3] = 255;
    }
  }

  if (sharpAmount > 0.01) {
    applyUnsharpMask(out, sharpAmount);
  }
  return out;
}

/** End-to-end pure pixel pipeline: perspective unwarp -> rotate -> enhance. */
export function processScanPage(
  src: PixelBuffer,
  quad: ScanQuad,
  adjustments: ScanAdjustments,
  maxDim = MAX_SCAN_DIMENSION
): PixelBuffer {
  const warped = warpPerspective(src, quad, maxDim);
  const rotated = rotatePixelBuffer(warped, adjustments.rotation);
  return applyScanEnhancements(rotated, adjustments);
}
