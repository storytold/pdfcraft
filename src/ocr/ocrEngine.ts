/**
 * PC-020: Pure Offline OCR Engine & Background Job Queue.
 *
 * Operates purely on RGBA PixelBuffers with zero DOM dependencies and zero
 * network calls. Includes:
 * - Built-in clean-room 5x7 dot-matrix Latin (`eng`) template bank
 * - Adaptive B&W preprocessing (reusing PC-019 scanner pipeline)
 * - Horizontal projection line detection
 * - Vertical projection word & character segmentation
 * - 16x16 normalized cosine + IoU + aspect-ratio glyph matcher with confidence scores
 * - Cooperative cancellation & sequential low-memory background job runner
 */

import {
  applyScanEnhancements,
  assertValidPixelBuffer,
  resizePixelBuffer,
  type PixelBuffer,
} from '../scanner/imageProcessing.ts';
import {
  OCR_UNCERTAIN_THRESHOLD,
  type OcrBBox,
  type OcrGlyphTemplate,
  type OcrLine,
  type OcrPageResult,
  type OcrWord,
} from './ocrModel.ts';

/**
 * Clean-room 5x7 bitmap glyph definitions for basic printed English ASCII.
 * Original repository-authored pixel matrices (MIT OR Apache-2.0).
 */
const MATRIX_5X7: Record<string, string[]> = {
  A: ['.###.', '#...#', '#...#', '#####', '#...#', '#...#', '#...#'],
  B: ['####.', '#...#', '#...#', '####.', '#...#', '#...#', '####.'],
  C: ['.####', '#....', '#....', '#....', '#....', '#....', '.####'],
  D: ['####.', '#...#', '#...#', '#...#', '#...#', '#...#', '####.'],
  E: ['#####', '#....', '#....', '####.', '#....', '#....', '#####'],
  F: ['#####', '#....', '#....', '####.', '#....', '#....', '#....'],
  G: ['.####', '#....', '#....', '#..##', '#...#', '#...#', '.####'],
  H: ['#...#', '#...#', '#...#', '#####', '#...#', '#...#', '#...#'],
  I: ['#####', '..#..', '..#..', '..#..', '..#..', '..#..', '#####'],
  J: ['..###', '...#.', '...#.', '...#.', '#..#.', '#..#.', '.##..'],
  K: ['#...#', '#..#.', '#.#..', '##...', '#.#..', '#..#.', '#...#'],
  L: ['#....', '#....', '#....', '#....', '#....', '#....', '#####'],
  M: ['#...#', '##.##', '#.#.#', '#...#', '#...#', '#...#', '#...#'],
  N: ['#...#', '##..#', '#.#.#', '#..##', '#...#', '#...#', '#...#'],
  O: ['.###.', '#...#', '#...#', '#...#', '#...#', '#...#', '.###.'],
  P: ['####.', '#...#', '#...#', '####.', '#....', '#....', '#....'],
  Q: ['.###.', '#...#', '#...#', '#...#', '#.#.#', '#..#.', '.##.#'],
  R: ['####.', '#...#', '#...#', '####.', '#.#..', '#..#.', '#...#'],
  S: ['.####', '#....', '#....', '.###.', '....#', '....#', '####.'],
  T: ['#####', '..#..', '..#..', '..#..', '..#..', '..#..', '..#..'],
  U: ['#...#', '#...#', '#...#', '#...#', '#...#', '#...#', '.###.'],
  V: ['#...#', '#...#', '#...#', '#...#', '#...#', '.#.#.', '..#..'],
  W: ['#...#', '#...#', '#...#', '#...#', '#.#.#', '##.##', '#...#'],
  X: ['#...#', '#...#', '.#.#.', '..#..', '.#.#.', '#...#', '#...#'],
  Y: ['#...#', '#...#', '.#.#.', '..#..', '..#..', '..#..', '..#..'],
  Z: ['#####', '....#', '...#.', '..#..', '.#...', '#....', '#####'],
  '0': ['.###.', '#..##', '#.#.#', '#.#.#', '##..#', '#...#', '.###.'],
  '1': ['..#..', '.##..', '..#..', '..#..', '..#..', '..#..', '.###.'],
  '2': ['.###.', '#...#', '....#', '..##.', '.#...', '#....', '#####'],
  '3': ['####.', '....#', '....#', '.###.', '....#', '....#', '####.'],
  '4': ['...#.', '..##.', '.#.#.', '#..#.', '#####', '...#.', '...#.'],
  '5': ['#####', '#....', '####.', '....#', '....#', '#...#', '.###.'],
  '6': ['.###.', '#....', '####.', '#...#', '#...#', '#...#', '.###.'],
  '7': ['#####', '....#', '...#.', '..#..', '.#...', '.#...', '.#...'],
  '8': ['.###.', '#...#', '#...#', '.###.', '#...#', '#...#', '.###.'],
  '9': ['.###.', '#...#', '#...#', '.####', '....#', '....#', '.###.'],
  '.': ['.....', '.....', '.....', '.....', '.....', '.##..', '.##..'],
  ',': ['.....', '.....', '.....', '.....', '..#..', '..#..', '.#...'],
  ':': ['.....', '..#..', '..#..', '.....', '..#..', '..#..', '.....'],
  '-': ['.....', '.....', '.....', '#####', '.....', '.....', '.....'],
  '/': ['....#', '....#', '...#.', '..#..', '.#...', '#....', '#....'],
  '$': ['..#..', '.####', '#.#..', '.###.', '..#.#', '####.', '..#..'],
  '!': ['..#..', '..#..', '..#..', '..#..', '..#..', '.....', '..#..'],
  '?': ['.###.', '#...#', '....#', '..##.', '..#..', '.....', '..#..'],
  '%': ['##..#', '##.#.', '...#.', '..#..', '.#...', '.#.##', '#..##'],
  '(': ['...#.', '..#..', '.#...', '.#...', '.#...', '..#..', '...#.'],
  ')': ['.#...', '..#..', '...#.', '...#.', '...#.', '..#..', '.#...'],
};

const TEMPLATE_SIZE = 16;

function normalizeBinaryGridTo16x16(
  binary: Uint8Array,
  bufW: number,
  x0: number,
  y0: number,
  x1: number,
  y1: number
): { aspect: number; features: number[] } {
  const bw = Math.max(1, x1 - x0 + 1);
  const bh = Math.max(1, y1 - y0 + 1);
  const aspect = bw / bh;
  const features = new Array<number>(TEMPLATE_SIZE * TEMPLATE_SIZE).fill(0);

  // Fit inside 16x16 preserving center & slight margin for robustness.
  for (let ty = 0; ty < TEMPLATE_SIZE; ty++) {
    const syStart = y0 + (ty / TEMPLATE_SIZE) * bh;
    const syEnd = y0 + ((ty + 1) / TEMPLATE_SIZE) * bh;
    const ry0 = Math.floor(syStart);
    const ry1 = Math.max(ry0 + 1, Math.ceil(syEnd));
    for (let tx = 0; tx < TEMPLATE_SIZE; tx++) {
      const sxStart = x0 + (tx / TEMPLATE_SIZE) * bw;
      const sxEnd = x0 + ((tx + 1) / TEMPLATE_SIZE) * bw;
      const rx0 = Math.floor(sxStart);
      const rx1 = Math.max(rx0 + 1, Math.ceil(sxEnd));

      let sum = 0;
      let cnt = 0;
      for (let sy = ry0; sy < ry1; sy++) {
        for (let sx = rx0; sx < rx1; sx++) {
          sum += binary[sy * bufW + sx] ?? 0;
          cnt++;
        }
      }
      features[ty * TEMPLATE_SIZE + tx] = cnt > 0 ? sum / cnt : 0;
    }
  }
  return { aspect, features };
}

/** Converts a 5x7 matrix string array into a normalized 16x16 template vector. */
export function buildMatrixTemplate(char: string, rows: string[]): OcrGlyphTemplate {
  const h = rows.length;
  const w = rows[0]?.length ?? 5;
  // Trim empty outer columns & rows so normalization matches real tight glyph boxes.
  let minX = w;
  let maxX = -1;
  let minY = h;
  let maxY = -1;
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      if (rows[y][x] === '#') {
        if (x < minX) minX = x;
        if (x > maxX) maxX = x;
        if (y < minY) minY = y;
        if (y > maxY) maxY = y;
      }
    }
  }
  const binary = new Uint8Array(w * h);
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      binary[y * w + x] = rows[y][x] === '#' ? 1 : 0;
    }
  }
  const { aspect, features } =
    maxX >= minX && maxY >= minY
      ? normalizeBinaryGridTo16x16(binary, w, minX, minY, maxX, maxY)
      : { aspect: 0.7, features: new Array<number>(256).fill(0) };
  return { char, aspect, features };
}

let cachedBuiltinTemplates: OcrGlyphTemplate[] | null = null;

export function getBuiltinEnglishTemplates(): readonly OcrGlyphTemplate[] {
  if (!cachedBuiltinTemplates) {
    cachedBuiltinTemplates = Object.entries(MATRIX_5X7).map(([ch, rows]) =>
      buildMatrixTemplate(ch, rows)
    );
  }
  return cachedBuiltinTemplates;
}

/** Renders crisp text into a PixelBuffer using the built-in 5x7 bitmap glyphs (used in offline corpus tests). */
export function renderBitmapTextScene(
  lines: readonly string[],
  options?: {
    scale?: number;
    padding?: number;
    lineGap?: number;
    shadow?: boolean;
    lowLight?: boolean;
  }
): PixelBuffer {
  const scale = Math.max(2, Math.round(options?.scale ?? 4));
  const padding = Math.max(12, Math.round(options?.padding ?? 24));
  const lineGap = Math.max(8, Math.round(options?.lineGap ?? 14));
  const maxCols = Math.max(1, ...lines.map((l) => l.length));
  const charAdv = 6 * scale;
  const lineH = 7 * scale;

  const width = padding * 2 + maxCols * charAdv;
  const height = padding * 2 + lines.length * lineH + Math.max(0, lines.length - 1) * lineGap;
  const data = new Uint8ClampedArray(width * height * 4);

  const paperBase = options?.lowLight ? 150 : 250;
  const inkBase = options?.lowLight ? 35 : 18;

  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const shade = options?.shadow ? 0.52 + 0.48 * (x / width) : 1;
      const v = Math.round(paperBase * shade);
      const i = (y * width + x) * 4;
      data[i] = v;
      data[i + 1] = v;
      data[i + 2] = v;
      data[i + 3] = 255;
    }
  }

  for (let li = 0; li < lines.length; li++) {
    const line = lines[li].toUpperCase();
    const baseY = padding + li * (lineH + lineGap);
    for (let ci = 0; ci < line.length; ci++) {
      const ch = line[ci];
      if (ch === ' ') continue;
      const mat = MATRIX_5X7[ch];
      if (!mat) continue;
      const baseX = padding + ci * charAdv;
      for (let gy = 0; gy < 7; gy++) {
        for (let gx = 0; gx < 5; gx++) {
          if (mat[gy][gx] !== '#') continue;
          for (let sy = 0; sy < scale; sy++) {
            for (let sx = 0; sx < scale; sx++) {
              const px = baseX + gx * scale + sx;
              const py = baseY + gy * scale + sy;
              if (px < 0 || py < 0 || px >= width || py >= height) continue;
              const shade = options?.shadow ? 0.52 + 0.48 * (px / width) : 1;
              const v = Math.round(inkBase * shade);
              const idx = (py * width + px) * 4;
              data[idx] = v;
              data[idx + 1] = v;
              data[idx + 2] = v;
              data[idx + 3] = 255;
            }
          }
        }
      }
    }
  }

  return { data, width, height };
}

function scoreTemplateMatch(
  feat: readonly number[],
  aspect: number,
  tmpl: OcrGlyphTemplate
): number {
  let dot = 0;
  let normA = 0;
  let normB = 0;
  let inter = 0;
  let union = 0;

  for (let i = 0; i < 256; i++) {
    const a = feat[i];
    const b = tmpl.features[i];
    dot += a * b;
    normA += a * a;
    normB += b * b;
    inter += Math.min(a, b);
    union += Math.max(a, b);
  }

  const cosine = normA > 1e-6 && normB > 1e-6 ? dot / Math.sqrt(normA * normB) : 0;
  const iou = union > 1e-6 ? inter / union : 0;
  const aspectRatio = Math.min(aspect, tmpl.aspect) / Math.max(0.05, Math.max(aspect, tmpl.aspect));
  // Combined similarity weighted toward cosine + IoU with gentle aspect-ratio penalty.
  return cosine * 0.55 + iou * 0.35 + aspectRatio * 0.1;
}

export interface RecognizePageOptions {
  pageNumber: number;
  language: string;
  templates?: readonly OcrGlyphTemplate[];
  engineId?: string;
  maxDimensionPx?: number;
  skipPreprocess?: boolean;
  isCancelled?: () => boolean;
}

export class OcrCancelledError extends Error {
  constructor(message = 'OCR job was cancelled.') {
    super(message);
    this.name = 'OcrCancelledError';
  }
}

/**
 * Recognizes text lines, words, bounding boxes, and confidence scores on a single page buffer.
 */
export function recognizePixelBuffer(
  rawBuf: PixelBuffer,
  options: RecognizePageOptions
): OcrPageResult {
  const startedAt = typeof performance !== 'undefined' ? performance.now() : Date.now();
  assertValidPixelBuffer(rawBuf);
  if (options.isCancelled?.()) throw new OcrCancelledError();

  const warnings: string[] = [];
  const maxDim = Math.max(200, options.maxDimensionPx ?? 2000);
  const working = resizePixelBuffer(rawBuf, maxDim);

  // Reuse PC-019 adaptive B&W preprocessing to eliminate uneven lighting and shadows.
  const prepped = options.skipPreprocess
    ? working
    : applyScanEnhancements(working, {
        mode: 'bw',
        contrast: 30,
        brightness: 4,
        shadowRemoval: 85,
        sharpness: 30,
      });

  if (options.isCancelled?.()) throw new OcrCancelledError();

  const w = prepped.width;
  const h = prepped.height;
  const binary = new Uint8Array(w * h);
  for (let i = 0; i < w * h; i++) {
    binary[i] = prepped.data[i * 4] < 140 ? 1 : 0;
  }

  // Horizontal projection profile -> find non-empty text lines
  const rowCounts = new Int32Array(h);
  for (let y = 0; y < h; y++) {
    let cnt = 0;
    const off = y * w;
    for (let x = 0; x < w; x++) cnt += binary[off + x];
    rowCounts[y] = cnt;
  }

  const lineSpans: Array<{ y0: number; y1: number }> = [];
  let inLine = false;
  let lineStart = 0;
  const minRowInk = Math.max(2, Math.floor(w * 0.002));
  for (let y = 0; y < h; y++) {
    if (rowCounts[y] >= minRowInk && !inLine) {
      inLine = true;
      lineStart = y;
    } else if (rowCounts[y] < minRowInk && inLine) {
      inLine = false;
      if (y - lineStart >= 4) lineSpans.push({ y0: lineStart, y1: y - 1 });
    }
  }
  if (inLine && h - lineStart >= 4) lineSpans.push({ y0: lineStart, y1: h - 1 });

  const templates =
    options.templates && options.templates.length > 0
      ? options.templates
      : getBuiltinEnglishTemplates();

  const lines: OcrLine[] = [];
  let confSum = 0;
  let confCount = 0;
  let uncertainWordCount = 0;

  for (const span of lineSpans) {
    if (options.isCancelled?.()) throw new OcrCancelledError();

    // Vertical projection inside the line -> split glyphs
    const colCounts = new Int32Array(w);
    for (let y = span.y0; y <= span.y1; y++) {
      const off = y * w;
      for (let x = 0; x < w; x++) colCounts[x] += binary[off + x];
    }

    const glyphCols: Array<{ x0: number; x1: number }> = [];
    let inGlyph = false;
    let gx0 = 0;
    for (let x = 0; x < w; x++) {
      if (colCounts[x] > 0 && !inGlyph) {
        inGlyph = true;
        gx0 = x;
      } else if (colCounts[x] === 0 && inGlyph) {
        inGlyph = false;
        glyphCols.push({ x0: gx0, x1: x - 1 });
      }
    }
    if (inGlyph) glyphCols.push({ x0: gx0, x1: w - 1 });
    if (glyphCols.length === 0) continue;

    // Adaptive word-space threshold from line height and median glyph gap
    const lineHeight = span.y1 - span.y0 + 1;
    const gaps: number[] = [];
    for (let i = 1; i < glyphCols.length; i++) {
      gaps.push(glyphCols[i].x0 - glyphCols[i - 1].x1 - 1);
    }
    const sortedGaps = [...gaps].sort((a, b) => a - b);
    const medianGap = sortedGaps.length > 0 ? sortedGaps[Math.floor(sortedGaps.length * 0.4)] : 2;
    const wordGapThreshold = Math.max(lineHeight * 0.48, medianGap * 2.4, 5);

    // Group glyph boxes into words and classify each glyph
    const words: OcrWord[] = [];
    let curChars = '';
    let curConfSum = 0;
    let curCharCount = 0;
    let wx0 = glyphCols[0].x0;
    let wx1 = glyphCols[0].x1;
    let wy0 = span.y1;
    let wy1 = span.y0;

    const flushWord = () => {
      if (!curChars) return;
      const conf = Math.round(Math.max(0, Math.min(100, curConfSum / Math.max(1, curCharCount))));
      const uncertain = conf < OCR_UNCERTAIN_THRESHOLD;
      if (uncertain) uncertainWordCount++;
      words.push({
        text: curChars,
        bbox: {
          x: wx0,
          y: wy0,
          w: Math.max(1, wx1 - wx0 + 1),
          h: Math.max(1, wy1 - wy0 + 1),
        },
        confidence: conf,
        uncertain,
      });
      curChars = '';
      curConfSum = 0;
      curCharCount = 0;
    };

    for (let gi = 0; gi < glyphCols.length; gi++) {
      const g = glyphCols[gi];
      if (gi > 0 && g.x0 - glyphCols[gi - 1].x1 - 1 >= wordGapThreshold) {
        flushWord();
        wx0 = g.x0;
        wy0 = span.y1;
        wy1 = span.y0;
      }

      // Tight vertical trim for this single glyph
      let gy0 = span.y1;
      let gy1 = span.y0;
      for (let y = span.y0; y <= span.y1; y++) {
        let hit = false;
        const off = y * w;
        for (let x = g.x0; x <= g.x1; x++) {
          if (binary[off + x]) {
            hit = true;
            break;
          }
        }
        if (hit) {
          if (y < gy0) gy0 = y;
          if (y > gy1) gy1 = y;
        }
      }
      if (gy1 < gy0) continue;

      const { aspect, features } = normalizeBinaryGridTo16x16(binary, w, g.x0, gy0, g.x1, gy1);
      let bestChar = '?';
      let bestScore = -1;
      for (const tmpl of templates) {
        const s = scoreTemplateMatch(features, aspect, tmpl);
        if (s > bestScore) {
          bestScore = s;
          bestChar = tmpl.char;
        }
      }

      const glyphConf = Math.max(0, Math.min(100, bestScore * 100));
      curChars += bestChar;
      curConfSum += glyphConf;
      curCharCount++;
      confSum += glyphConf;
      confCount++;

      if (g.x0 < wx0) wx0 = g.x0;
      if (g.x1 > wx1) wx1 = g.x1;
      if (gy0 < wy0) wy0 = gy0;
      if (gy1 > wy1) wy1 = gy1;
    }
    flushWord();

    if (words.length === 0) continue;
    const lineText = words.map((wd) => wd.text).join(' ');
    const lx0 = Math.min(...words.map((wd) => wd.bbox.x));
    const ly0 = Math.min(...words.map((wd) => wd.bbox.y));
    const lx1 = Math.max(...words.map((wd) => wd.bbox.x + wd.bbox.w));
    const ly1 = Math.max(...words.map((wd) => wd.bbox.y + wd.bbox.h));
    const lineConf = Math.round(
      words.reduce((s, wd) => s + wd.confidence, 0) / Math.max(1, words.length)
    );
    const bbox: OcrBBox = { x: lx0, y: ly0, w: Math.max(1, lx1 - lx0), h: Math.max(1, ly1 - ly0) };
    lines.push({ text: lineText, bbox, confidence: lineConf, words });
  }

  const averageConfidence = confCount > 0 ? Math.round(confSum / confCount) : 0;
  if (lines.length === 0) {
    warnings.push('No readable text regions detected on this page.');
  } else if (averageConfidence < 65) {
    warnings.push(
      'Low OCR confidence — stylized fonts, skew, or complex layouts may require editing or a native .traineddata pack.'
    );
  }

  const endedAt = typeof performance !== 'undefined' ? performance.now() : Date.now();
  return {
    pageNumber: options.pageNumber,
    width: w,
    height: h,
    language: options.language,
    engineId: options.engineId ?? 'pdfcraft-glyph-eng-v1',
    text: lines.map((l) => l.text).join('\n'),
    lines,
    averageConfidence,
    uncertainWordCount,
    processingMs: Math.max(0, Math.round((endedAt - startedAt) * 10) / 10),
    warnings,
  };
}

export type OcrJobStatus = 'queued' | 'running' | 'completed' | 'cancelled' | 'failed';

export interface OcrJobProgress {
  status: OcrJobStatus;
  completedPages: number;
  totalPages: number;
  currentPage: number | null;
  phase: string;
  results: OcrPageResult[];
  error?: string;
}

export interface OcrCancellationToken {
  cancelled: boolean;
  cancel: () => void;
}

export function createOcrCancellationToken(): OcrCancellationToken {
  return {
    cancelled: false,
    cancel() {
      this.cancelled = true;
    },
  };
}

/**
 * Sequential low-memory multi-page background OCR runner.
 * Processes strictly ONE page at a time and yields to the event loop between
 * pages so the UI stays responsive and intermediate buffers are garbage-collected.
 */
export async function runOcrBatchJob(params: {
  pageNumbers: readonly number[];
  language: string;
  templates?: readonly OcrGlyphTemplate[];
  engineId?: string;
  maxDimensionPx?: number;
  token: OcrCancellationToken;
  loadPageBuffer: (pageNumber: number) => Promise<PixelBuffer>;
  onReleasePage?: (pageNumber: number) => void;
  onProgress: (progress: OcrJobProgress) => void;
}): Promise<OcrJobProgress> {
  const results: OcrPageResult[] = [];
  const totalPages = params.pageNumbers.length;

  params.onProgress({
    status: 'running',
    completedPages: 0,
    totalPages,
    currentPage: params.pageNumbers[0] ?? null,
    phase: 'Starting offline OCR…',
    results: [],
  });

  try {
    for (let i = 0; i < totalPages; i++) {
      if (params.token.cancelled) {
        const cancelled: OcrJobProgress = {
          status: 'cancelled',
          completedPages: results.length,
          totalPages,
          currentPage: null,
          phase: 'OCR cancelled.',
          results: [...results],
        };
        params.onProgress(cancelled);
        return cancelled;
      }

      const pageNumber = params.pageNumbers[i];
      params.onProgress({
        status: 'running',
        completedPages: results.length,
        totalPages,
        currentPage: pageNumber,
        phase: `Loading page ${pageNumber}…`,
        results: [...results],
      });

      const buffer = await params.loadPageBuffer(pageNumber);

      if (params.token.cancelled) {
        params.onReleasePage?.(pageNumber);
        const cancelled: OcrJobProgress = {
          status: 'cancelled',
          completedPages: results.length,
          totalPages,
          currentPage: null,
          phase: 'OCR cancelled.',
          results: [...results],
        };
        params.onProgress(cancelled);
        return cancelled;
      }

      params.onProgress({
        status: 'running',
        completedPages: results.length,
        totalPages,
        currentPage: pageNumber,
        phase: `Recognizing text on page ${pageNumber} (${params.language})…`,
        results: [...results],
      });

      const pageResult = recognizePixelBuffer(buffer, {
        pageNumber,
        language: params.language,
        templates: params.templates,
        engineId: params.engineId,
        maxDimensionPx: params.maxDimensionPx,
        isCancelled: () => params.token.cancelled,
      });

      // Immediately notify caller to drop canvas/page buffers (low-memory guarantee).
      params.onReleasePage?.(pageNumber);
      results.push(pageResult);

      // Yield briefly to keep UI animations, scrolling, and Cancel button responsive.
      await new Promise((r) => setTimeout(r, 0));
    }

    const done: OcrJobProgress = {
      status: 'completed',
      completedPages: results.length,
      totalPages,
      currentPage: null,
      phase: `Completed ${results.length} ${results.length === 1 ? 'page' : 'pages'}.`,
      results,
    };
    params.onProgress(done);
    return done;
  } catch (err) {
    if (err instanceof OcrCancelledError || params.token.cancelled) {
      const cancelled: OcrJobProgress = {
        status: 'cancelled',
        completedPages: results.length,
        totalPages,
        currentPage: null,
        phase: 'OCR cancelled.',
        results: [...results],
      };
      params.onProgress(cancelled);
      return cancelled;
    }
    const failed: OcrJobProgress = {
      status: 'failed',
      completedPages: results.length,
      totalPages,
      currentPage: null,
      phase: 'OCR failed.',
      results: [...results],
      error: err instanceof Error ? err.message : String(err),
    };
    params.onProgress(failed);
    return failed;
  }
}
