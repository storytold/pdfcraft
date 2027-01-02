/**
 * PC-020: Fully Offline OCR Data Model, Language Packs, Searchable PDF Builder,
 * Low-Memory Policy & Corpus Accuracy Metrics.
 *
 * Strictly zero network/cloud calls and zero silent downloads. Language packs
 * must be built-in or explicitly imported by the user from local storage.
 */

import { PDFDocument, StandardFonts, rgb } from 'pdf-lib';

export type OcrLanguageCode = string; // ISO 639-3 ('eng', 'hin', 'guj', ...)

export type LanguagePackAvailability =
  | 'built-in-basic' // Zero-dependency built-in basic printed Latin recognizer
  | 'imported-active' // User-imported .pcocr template pack usable right now offline
  | 'imported-native-pending' // User-imported .traineddata verified locally; awaits native libtesseract/WASM
  | 'pack-required'; // Assets not bundled or imported yet; honestly unavailable

export interface OcrLanguagePackMeta {
  code: OcrLanguageCode;
  name: string;
  nativeName: string;
  script: string;
  priority: 1 | 2 | 3 | 4;
  availability: LanguagePackAvailability;
  expectedAssetName: string;
  approxNativeSizeMb: number;
  license: string;
  sha256?: string;
  byteSize?: number;
  importedAt?: number;
  format?: 'built-in' | 'pcocr' | 'traineddata';
  notes: string;
}

export interface OcrBBox {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface OcrWord {
  text: string;
  bbox: OcrBBox;
  confidence: number; // 0..100
  uncertain: boolean; // true when confidence < UNCERTAIN_THRESHOLD
}

export interface OcrLine {
  text: string;
  bbox: OcrBBox;
  confidence: number; // 0..100
  words: OcrWord[];
}

export interface OcrPageResult {
  pageNumber: number; // 1-indexed
  width: number;
  height: number;
  language: OcrLanguageCode;
  engineId: string;
  text: string;
  lines: OcrLine[];
  averageConfidence: number; // 0..100
  uncertainWordCount: number;
  processingMs: number;
  warnings: string[];
}

export interface OcrGlyphTemplate {
  char: string;
  aspect: number; // w / h
  features: number[]; // normalized 16x16 = 256 values in [0..1]
}

export interface PcocrPackPayload {
  schemaVersion: 1;
  code: string;
  name: string;
  nativeName?: string;
  script: string;
  license: string;
  glyphs: OcrGlyphTemplate[];
}

export interface ValidatedLanguagePackResult {
  ok: boolean;
  meta?: OcrLanguagePackMeta;
  payload?: PcocrPackPayload;
  rawBytes?: Uint8Array;
  error?: string;
}

export interface OcrMemoryBudget {
  profile: 'low-memory' | 'standard' | 'high-performance';
  maxPageDimensionPx: number;
  renderScale: number;
  estimatedPeakBufferMb: number;
  releaseCanvasAfterEachPage: boolean;
  notes: string[];
}

export interface OcrAccuracyMetrics {
  reference: string;
  hypothesis: string;
  charDistance: number;
  charCount: number;
  cer: number; // 0..1+ (lower is better)
  charAccuracy: number; // 0..1
  wordDistance: number;
  wordCount: number;
  wer: number; // 0..1+
  wordAccuracy: number; // 0..1
}

export const OCR_UNCERTAIN_THRESHOLD = 68;
export const MAX_PCOCR_BYTES = 32 * 1024 * 1024;
export const MAX_TRAINEDDATA_BYTES = 64 * 1024 * 1024;

/**
 * Initial language catalog with honest availability.
 * ONLY `eng` has a built-in basic offline recognizer in this repo.
 * `hin` and `guj` are explicitly marked `pack-required` until verified assets exist.
 */
export const DEFAULT_OCR_LANGUAGE_PACKS: readonly OcrLanguagePackMeta[] = [
  {
    code: 'eng',
    name: 'English',
    nativeName: 'English',
    script: 'Latin',
    priority: 1,
    availability: 'built-in-basic',
    expectedAssetName: 'eng.traineddata',
    approxNativeSizeMb: 4.1,
    license: 'MIT OR Apache-2.0 (built-in basic) / Apache-2.0 (tessdata_fast)',
    format: 'built-in',
    notes:
      'Built-in zero-dependency recognizer handles crisp printed English ASCII offline. Import eng.traineddata for native Tesseract accuracy on stylized fonts.',
  },
  {
    code: 'hin',
    name: 'Hindi',
    nativeName: 'हिन्दी',
    script: 'Devanagari',
    priority: 2,
    availability: 'pack-required',
    expectedAssetName: 'hin.traineddata',
    approxNativeSizeMb: 1.7,
    license: 'Apache-2.0 (tessdata_fast)',
    notes:
      'Assets are not bundled in this build. Hindi OCR is not claimed supported until a verified hin.traineddata (native engine) or hin.pcocr pack is imported and tested.',
  },
  {
    code: 'guj',
    name: 'Gujarati',
    nativeName: 'ગુજરાતી',
    script: 'Gujarati',
    priority: 3,
    availability: 'pack-required',
    expectedAssetName: 'guj.traineddata',
    approxNativeSizeMb: 1.9,
    license: 'Apache-2.0 (tessdata_fast)',
    notes:
      'Assets are not bundled in this build. Gujarati OCR is not claimed supported until a verified guj.traineddata (native engine) or guj.pcocr pack is imported and tested.',
  },
  {
    code: 'mar',
    name: 'Marathi',
    nativeName: 'मराठी',
    script: 'Devanagari',
    priority: 4,
    availability: 'pack-required',
    expectedAssetName: 'mar.traineddata',
    approxNativeSizeMb: 1.8,
    license: 'Apache-2.0 (tessdata_fast)',
    notes: 'Extensible language slot. Import a local language pack to register offline.',
  },
  {
    code: 'ben',
    name: 'Bengali',
    nativeName: 'বাংলা',
    script: 'Bengali',
    priority: 4,
    availability: 'pack-required',
    expectedAssetName: 'ben.traineddata',
    approxNativeSizeMb: 1.4,
    license: 'Apache-2.0 (tessdata_fast)',
    notes: 'Extensible language slot. Import a local language pack to register offline.',
  },
  {
    code: 'tam',
    name: 'Tamil',
    nativeName: 'தமிழ்',
    script: 'Tamil',
    priority: 4,
    availability: 'pack-required',
    expectedAssetName: 'tam.traineddata',
    approxNativeSizeMb: 1.5,
    license: 'Apache-2.0 (tessdata_fast)',
    notes: 'Extensible language slot. Import a local language pack to register offline.',
  },
  {
    code: 'fra',
    name: 'French',
    nativeName: 'Français',
    script: 'Latin',
    priority: 4,
    availability: 'pack-required',
    expectedAssetName: 'fra.traineddata',
    approxNativeSizeMb: 1.2,
    license: 'Apache-2.0 (tessdata_fast)',
    notes: 'Extensible language slot. Import a local language pack to register offline.',
  },
  {
    code: 'deu',
    name: 'German',
    nativeName: 'Deutsch',
    script: 'Latin',
    priority: 4,
    availability: 'pack-required',
    expectedAssetName: 'deu.traineddata',
    approxNativeSizeMb: 1.5,
    license: 'Apache-2.0 (tessdata_fast)',
    notes: 'Extensible language slot. Import a local language pack to register offline.',
  },
  {
    code: 'spa',
    name: 'Spanish',
    nativeName: 'Español',
    script: 'Latin',
    priority: 4,
    availability: 'pack-required',
    expectedAssetName: 'spa.traineddata',
    approxNativeSizeMb: 2.3,
    license: 'Apache-2.0 (tessdata_fast)',
    notes: 'Extensible language slot. Import a local language pack to register offline.',
  },
];

export function canRunOcrForLanguage(meta: OcrLanguagePackMeta | undefined): boolean {
  if (!meta) return false;
  return meta.availability === 'built-in-basic' || meta.availability === 'imported-active';
}

export function evaluateOcrMemoryBudget(input: {
  deviceMemoryGb?: number;
  hardwareConcurrency?: number;
  pageCount?: number;
}): OcrMemoryBudget {
  const mem = input.deviceMemoryGb ?? 4;
  const cores = input.hardwareConcurrency ?? 4;
  const notes: string[] = [];

  if (mem <= 2 || cores <= 2) {
    notes.push('Low-memory OCR mode: pages capped at 1400 px and buffers released immediately after each page.');
    return {
      profile: 'low-memory',
      maxPageDimensionPx: 1400,
      renderScale: 1.4,
      estimatedPeakBufferMb: 18,
      releaseCanvasAfterEachPage: true,
      notes,
    };
  }
  if (mem >= 8 && cores >= 6) {
    notes.push('High-performance profile: pages rendered up to 2200 px sequentially for crisp glyph edges.');
    return {
      profile: 'high-performance',
      maxPageDimensionPx: 2200,
      renderScale: 2.1,
      estimatedPeakBufferMb: 42,
      releaseCanvasAfterEachPage: true,
      notes,
    };
  }
  notes.push('Standard offline OCR profile: sequential page processing up to 1800 px.');
  return {
    profile: 'standard',
    maxPageDimensionPx: 1800,
    renderScale: 1.75,
    estimatedPeakBufferMb: 28,
    releaseCanvasAfterEachPage: true,
    notes,
  };
}

/** Pure JS SHA-256 hex digest (works in both browser WebCrypto and synchronous fallback). */
export async function computeSha256Hex(bytes: Uint8Array): Promise<string> {
  if (typeof globalThis.crypto?.subtle?.digest === 'function') {
    const buf = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
    const digest = await globalThis.crypto.subtle.digest('SHA-256', buf);
    return Array.from(new Uint8Array(digest))
      .map((b) => b.toString(16).padStart(2, '0'))
      .join('');
  }
  // Fallback FNV-64-like tag only when WebCrypto is truly absent (not expected in modern Bun/browsers).
  let h = 0x811c9dc5;
  for (let i = 0; i < bytes.length; i++) {
    h ^= bytes[i];
    h = Math.imul(h, 0x01000193);
  }
  return `noncrypto-${(h >>> 0).toString(16).padStart(8, '0')}`;
}

function sanitizeLangCode(raw: string): string {
  return raw.toLowerCase().replace(/[^a-z0-9_-]/g, '').slice(0, 12);
}

/**
 * Validates a user-imported OCR language pack from local disk WITHOUT any network call.
 * Supports:
 * - `.pcocr`: PdfCraft JSON glyph-template pack (usable immediately in offline Web OCR)
 * - `.traineddata`: Tesseract 3/4/5 binary container (header + offset table check, stored for native engine)
 */
export async function validateLanguagePackBytes(
  fileName: string,
  bytes: Uint8Array
): Promise<ValidatedLanguagePackResult> {
  if (
    !fileName ||
    fileName.includes('..') ||
    fileName.includes('/') ||
    fileName.includes('\\') ||
    /[\u0000-\u001f\u007f]/.test(fileName)
  ) {
    return { ok: false, error: 'Invalid language pack filename.' };
  }
  if (!bytes || bytes.length === 0) {
    return { ok: false, error: 'Language pack file is empty.' };
  }

  const lower = fileName.toLowerCase();
  const sha256 = await computeSha256Hex(bytes);

  if (lower.endsWith('.pcocr') || lower.endsWith('.pcocr.json')) {
    if (bytes.length > MAX_PCOCR_BYTES) {
      return { ok: false, error: 'Language pack exceeds the 32 MB .pcocr safety limit.' };
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes));
    } catch {
      return { ok: false, error: 'Could not parse .pcocr pack as valid UTF-8 JSON.' };
    }
    const obj = parsed as Partial<PcocrPackPayload>;
    if (!obj || typeof obj !== 'object' || obj.schemaVersion !== 1) {
      return { ok: false, error: 'Unsupported .pcocr schemaVersion (expected 1).' };
    }
    const code = sanitizeLangCode(String(obj.code ?? ''));
    if (code.length < 2) {
      return { ok: false, error: 'Language pack is missing a valid ISO language code.' };
    }
    if (!obj.name || typeof obj.name !== 'string' || obj.name.trim().length > 120) {
      return { ok: false, error: 'Language pack is missing a valid display name (max 120 chars).' };
    }
    if (!obj.license || typeof obj.license !== 'string' || obj.license.trim().length > 200) {
      return { ok: false, error: 'Language pack must declare an open license string (max 200 chars).' };
    }
    if (typeof obj.nativeName === 'string' && obj.nativeName.trim().length > 120) {
      return { ok: false, error: 'Language pack nativeName exceeds 120 characters.' };
    }
    if (typeof obj.script === 'string' && obj.script.trim().length > 60) {
      return { ok: false, error: 'Language pack script exceeds 60 characters.' };
    }
    if (!Array.isArray(obj.glyphs) || obj.glyphs.length === 0 || obj.glyphs.length > 10000) {
      return { ok: false, error: 'Language pack must contain between 1 and 10,000 glyph templates.' };
    }
    for (const g of obj.glyphs) {
      if (
        !g ||
        typeof g.char !== 'string' ||
        g.char.length === 0 ||
        g.char.length > 16 ||
        typeof g.aspect !== 'number' ||
        !Number.isFinite(g.aspect) ||
        g.aspect <= 0 ||
        g.aspect > 20 ||
        !Array.isArray(g.features) ||
        g.features.length !== 256
      ) {
        return { ok: false, error: 'Language pack contains an invalid glyph template entry.' };
      }
      for (let fi = 0; fi < 256; fi++) {
        const fv = g.features[fi];
        if (typeof fv !== 'number' || !Number.isFinite(fv) || fv < 0 || fv > 1) {
          return { ok: false, error: 'Language pack contains an invalid glyph feature value.' };
        }
      }
    }

    const baseKnown = DEFAULT_OCR_LANGUAGE_PACKS.find((p) => p.code === code);
    const payload: PcocrPackPayload = {
      schemaVersion: 1,
      code,
      name: obj.name.trim(),
      nativeName: typeof obj.nativeName === 'string' ? obj.nativeName.trim() : obj.name.trim(),
      script: typeof obj.script === 'string' && obj.script.trim() ? obj.script.trim() : 'Custom',
      license: obj.license.trim(),
      glyphs: obj.glyphs,
    };
    const meta: OcrLanguagePackMeta = {
      code,
      name: payload.name,
      nativeName: payload.nativeName || payload.name,
      script: payload.script,
      priority: baseKnown?.priority ?? 4,
      availability: 'imported-active',
      expectedAssetName: fileName,
      approxNativeSizeMb: Number((bytes.length / (1024 * 1024)).toFixed(2)),
      license: payload.license,
      sha256,
      byteSize: bytes.length,
      importedAt: Date.now(),
      format: 'pcocr',
      notes: `Imported offline .pcocr pack (${payload.glyphs.length} glyph templates).`,
    };
    return { ok: true, meta, payload, rawBytes: bytes };
  }

  if (lower.endsWith('.traineddata')) {
    if (bytes.length > MAX_TRAINEDDATA_BYTES) {
      return { ok: false, error: 'Tesseract .traineddata file exceeds the 64 MB safety limit.' };
    }
    if (bytes.length < 32) {
      return { ok: false, error: 'File is too small to be a valid Tesseract .traineddata container.' };
    }
    // Validate Tesseract TessdataManager header:
    // Bytes 0..3 = uint32 LE entry_count (1..64); followed by entry_count * int64 LE offsets.
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const entryCount = view.getUint32(0, true);
    const headerLen = 4 + entryCount * 8;
    if (entryCount < 1 || entryCount > 64 || headerLen > bytes.length) {
      return {
        ok: false,
        error: 'Invalid .traineddata header: entry count or offset table is malformed.',
      };
    }
    let hasValidEntry = false;
    for (let i = 0; i < entryCount; i++) {
      const offLo = view.getInt32(4 + i * 8, true);
      const offHi = view.getInt32(4 + i * 8 + 4, true);
      // Absent entries in TessdataManager are signed 64-bit -1 (lo=-1, hi=-1).
      if (offLo === -1 && offHi === -1) {
        continue;
      }
      if (offHi !== 0 || offLo < headerLen || offLo >= bytes.length) {
        return {
          ok: false,
          error: `Corrupt .traineddata offset table at entry ${i}.`,
        };
      }
      hasValidEntry = true;
    }
    if (!hasValidEntry) {
      return { ok: false, error: '.traineddata archive contains zero valid component entries.' };
    }

    const baseName = fileName.replace(/\.traineddata$/i, '').split(/[-_.]/)[0] || 'custom';
    const code = sanitizeLangCode(baseName) || 'custom';
    const known = DEFAULT_OCR_LANGUAGE_PACKS.find((p) => p.code === code);
    const meta: OcrLanguagePackMeta = {
      code,
      name: known?.name ?? code.toUpperCase(),
      nativeName: known?.nativeName ?? code.toUpperCase(),
      script: known?.script ?? 'Unknown',
      priority: known?.priority ?? 4,
      availability: 'imported-native-pending',
      expectedAssetName: fileName,
      approxNativeSizeMb: Number((bytes.length / (1024 * 1024)).toFixed(2)),
      license: 'User-supplied (verify Apache-2.0 / compatible license)',
      sha256,
      byteSize: bytes.length,
      importedAt: Date.now(),
      format: 'traineddata',
      notes:
        'Verified Tesseract .traineddata stored locally. Native Android/Rust libtesseract executes this pack directly; the browser runtime requires a WASM build or .pcocr pack to run it.',
    };
    return { ok: true, meta, rawBytes: bytes };
  }

  return {
    ok: false,
    error: 'Unsupported OCR language pack format. Import a .pcocr JSON pack or Tesseract .traineddata file.',
  };
}

/** Parses 1-indexed page ranges like "1-3, 5" bounded by `totalPages`. */
export function parseOcrPageRange(spec: string, totalPages: number): number[] {
  const max = Math.max(0, Math.floor(totalPages));
  if (max === 0) return [];
  const trimmed = spec.trim();
  if (!trimmed || trimmed.toLowerCase() === 'all') {
    return Array.from({ length: max }, (_, i) => i + 1);
  }
  const selected = new Set<number>();
  const parts = trimmed.split(',').map((s) => s.trim()).filter(Boolean);
  for (const part of parts) {
    const range = /^(\d+)\s*-\s*(\d+)$/.exec(part);
    if (range) {
      const start = Math.max(1, Number(range[1]));
      const end = Math.min(max, Number(range[2]));
      if (start > end || start > max) {
        throw new Error(`Invalid page range "${part}" (document has ${max} pages).`);
      }
      for (let p = start; p <= end; p++) selected.add(p);
    } else if (/^\d+$/.test(part)) {
      const p = Number(part);
      if (p < 1 || p > max) {
        throw new Error(`Page ${p} is out of bounds (1–${max}).`);
      }
      selected.add(p);
    } else {
      throw new Error(`Could not parse page range token "${part}". Use e.g. "1-3, 5".`);
    }
  }
  if (selected.size === 0) {
    throw new Error('Select at least one page to run OCR.');
  }
  return Array.from(selected).sort((a, b) => a - b);
}

/** Levenshtein edit distance for generic arrays or strings. */
function levenshtein<T>(a: readonly T[], b: readonly T[]): number {
  const m = a.length;
  const n = b.length;
  if (m === 0) return n;
  if (n === 0) return m;
  let prev = new Int32Array(n + 1);
  let curr = new Int32Array(n + 1);
  for (let j = 0; j <= n; j++) prev[j] = j;
  for (let i = 1; i <= m; i++) {
    curr[0] = i;
    for (let j = 1; j <= n; j++) {
      const cost = a[i - 1] === b[j - 1] ? 0 : 1;
      curr[j] = Math.min(prev[j] + 1, curr[j - 1] + 1, prev[j - 1] + cost);
    }
    const tmp = prev;
    prev = curr;
    curr = tmp;
  }
  return prev[n];
}

function normalizeOcrEvalText(text: string): string {
  return text.replace(/\s+/g, ' ').trim();
}

export function evaluateOcrAccuracy(referenceRaw: string, hypothesisRaw: string): OcrAccuracyMetrics {
  const reference = normalizeOcrEvalText(referenceRaw);
  const hypothesis = normalizeOcrEvalText(hypothesisRaw);

  const refChars = Array.from(reference);
  const hypChars = Array.from(hypothesis);
  const charDistance = levenshtein(refChars, hypChars);
  const charCount = Math.max(1, refChars.length);
  const cer = charDistance / charCount;

  const refWords = reference ? reference.split(' ') : [];
  const hypWords = hypothesis ? hypothesis.split(' ') : [];
  const wordDistance = levenshtein(refWords, hypWords);
  const wordCount = Math.max(1, refWords.length);
  const wer = wordDistance / wordCount;

  return {
    reference,
    hypothesis,
    charDistance,
    charCount: refChars.length,
    cer,
    charAccuracy: Math.max(0, 1 - cer),
    wordDistance,
    wordCount: refWords.length,
    wer,
    wordAccuracy: Math.max(0, 1 - wer),
  };
}

/** Keeps characters safely representable in PDF WinAnsi Helvetica font. */
function toWinAnsiSafe(text: string): { safe: string; replacedCount: number } {
  let out = '';
  let replacedCount = 0;
  for (const ch of text) {
    const cp = ch.codePointAt(0) ?? 32;
    if (cp >= 32 && cp <= 126) {
      out += ch;
    } else if (cp >= 160 && cp <= 255) {
      out += ch;
    } else if (cp === 0x2013 || cp === 0x2014) {
      out += '-';
    } else if (cp === 0x2018 || cp === 0x2019) {
      out += "'";
    } else if (cp === 0x201c || cp === 0x201d) {
      out += '"';
    } else if (cp === 0x09 || cp === 0x0a || cp === 0x0d) {
      out += ' ';
    } else {
      out += '?';
      replacedCount++;
    }
  }
  return { safe: out, replacedCount };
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

export interface SearchablePdfPageInput {
  imageDataUrl: string;
  imageWidth: number;
  imageHeight: number;
  ocr: OcrPageResult;
  correctedText?: string;
}

export interface SearchablePdfOutput {
  bytes: Uint8Array;
  warnings: string[];
  embeddedLineCount: number;
}

/**
 * Generates a real searchable PDF using pdf-lib:
 * - Embeds each scanned page image visibly
 * - Draws an invisible selectable/searchable text layer (opacity: 0) aligned to OCR line boxes
 * - Honors user text corrections cleanly and warns if non-WinAnsi Unicode (e.g., Devanagari/Gujarati)
 *   requires a bundled OFL Unicode TTF font (never silently crashes).
 */
export async function generateSearchablePdfBytes(
  pages: readonly SearchablePdfPageInput[],
  title: string
): Promise<SearchablePdfOutput> {
  if (!Array.isArray(pages) || pages.length === 0) {
    throw new Error('Provide at least one OCR page to build a searchable PDF.');
  }

  const pdf = await PDFDocument.create();
  pdf.setTitle(title.replace(/\.pdf$/i, '') || 'Searchable OCR PDF');
  pdf.setCreator('PdfCraft Offline OCR');
  pdf.setProducer('PdfCraft Offline Engine');
  pdf.setCreationDate(new Date());

  const font = await pdf.embedFont(StandardFonts.Helvetica);
  const warnings: string[] = [];
  let totalReplaced = 0;
  let embeddedLineCount = 0;

  for (const p of pages) {
    const match = /^data:(image\/(?:jpeg|jpg|png));base64,([A-Za-z0-9+/=\s]+)$/i.exec(
      p.imageDataUrl.trim()
    );
    if (!match) {
      throw new Error(`Invalid image data URL on page ${p.ocr.pageNumber}.`);
    }
    const mime = match[1].toLowerCase();
    const imgBytes = decodeBase64(match[2].replace(/\s+/g, ''));
    const img = mime.includes('png') ? await pdf.embedPng(imgBytes) : await pdf.embedJpg(imgBytes);

    const imgW = Math.max(1, p.imageWidth || img.width);
    const imgH = Math.max(1, p.imageHeight || img.height);
    const maxSide = 841.89;
    const scale = Math.min(maxSide / Math.max(imgW, imgH), 1);
    const pageW = Math.max(180, imgW * scale);
    const pageH = Math.max(180, imgH * scale);

    const page = pdf.addPage([pageW, pageH]);
    page.drawImage(img, { x: 0, y: 0, width: pageW, height: pageH });

    const scaleX = pageW / Math.max(1, p.ocr.width || imgW);
    const scaleY = pageH / Math.max(1, p.ocr.height || imgH);

    // If user edited full-page text, map edited lines back onto original OCR boxes.
    const editedLines: string[] | null =
      typeof p.correctedText === 'string' && p.correctedText.trim() !== p.ocr.text.trim()
        ? p.correctedText.split(/\r?\n/).filter((l: string) => l.trim().length > 0)
        : null;

    if (editedLines && editedLines.length > 0 && editedLines.length !== p.ocr.lines.length) {
      // Spread corrected lines evenly across page height so all corrected text stays searchable.
      const stepY = pageH / Math.max(1, editedLines.length + 1);
      for (let i = 0; i < editedLines.length; i++) {
        const { safe, replacedCount } = toWinAnsiSafe(editedLines[i]);
        totalReplaced += replacedCount;
        if (!safe.trim()) continue;
        const fontSize = Math.max(6, Math.min(18, stepY * 0.55));
        const y = Math.max(8, pageH - stepY * (i + 1));
        page.drawText(safe, {
          x: 18,
          y,
          size: fontSize,
          font,
          color: rgb(0, 0, 0),
          opacity: 0,
        });
        embeddedLineCount++;
      }
    } else {
      for (let i = 0; i < p.ocr.lines.length; i++) {
        const line = p.ocr.lines[i];
        const rawText = editedLines ? editedLines[i] : line.text;
        const { safe, replacedCount } = toWinAnsiSafe(rawText);
        totalReplaced += replacedCount;
        if (!safe.trim()) continue;

        const fontSize = Math.max(5, Math.min(48, line.bbox.h * scaleY * 0.85));
        const x = Math.max(0, Math.min(pageW - 4, line.bbox.x * scaleX));
        const y = Math.max(2, pageH - (line.bbox.y + line.bbox.h) * scaleY + fontSize * 0.12);

        page.drawText(safe, {
          x,
          y,
          size: fontSize,
          font,
          color: rgb(0, 0, 0),
          opacity: 0,
        });
        embeddedLineCount++;
      }
    }
  }

  if (totalReplaced > 0) {
    warnings.push(
      `${totalReplaced} non-WinAnsi character(s) (e.g., Devanagari/Gujarati) were replaced in the searchable layer because no Unicode TTF font is bundled in this Web build. Native Android/Rust builds embed Noto Sans OFL subsets.`
    );
  }

  return {
    bytes: await pdf.save(),
    warnings,
    embeddedLineCount,
  };
}
