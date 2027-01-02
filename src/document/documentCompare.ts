/**
 * Shared Document Comparison Engine (PC-016).
 *
 * Provides honest, offline comparisons across PDF, DOCX, XLSX, and PPTX:
 * - XLSX <-> XLSX: structured worksheet, cell value, and formula diff.
 * - PPTX <-> PPTX: structured slide count, layout, object text, and speaker notes diff.
 * - DOCX <-> DOCX, PDF <-> PDF, and cross-format (e.g. DOCX vs PDF): line/block text diff.
 * Never claims pixel-perfect visual diffing when comparing layout or binary styling.
 */

import { parseDocxBytes } from '../docx/docxCodec.ts';
import { extractDocxPlainText } from '../docx/docxModel.ts';
import { parseXlsxBytes } from '../xlsx/xlsxCodec.ts';
import { formatCellDisplay, parseCellKey } from '../xlsx/xlsxModel.ts';
import { parsePptxBytes } from '../pptx/pptxCodec.ts';
import { getObjectPlainText } from '../pptx/pptxModel.ts';
import type { DocumentFormat } from './types.ts';

export interface CompareDocumentsOptions {
  /** Optional browser-grade PDF text extractor (e.g. pdf.js). Falls back to lightweight stream scanning when omitted. */
  readonly pdfTextExtractor?: (bytes: Uint8Array) => Promise<string[]>;
}

export type DiffLineKind = 'equal' | 'added' | 'removed' | 'modified';

export interface ComparisonItem {
  readonly kind: DiffLineKind;
  readonly location: string;
  readonly before?: string;
  readonly after?: string;
}

export interface DocumentComparisonReport {
  readonly mode: 'xlsx-structured' | 'pptx-structured' | 'text-diff';
  readonly leftName: string;
  readonly rightName: string;
  readonly leftFormat: DocumentFormat;
  readonly rightFormat: DocumentFormat;
  readonly summary: {
    readonly identical: boolean;
    readonly added: number;
    readonly removed: number;
    readonly modified: number;
    readonly unchanged: number;
    readonly totalChecked: number;
  };
  readonly items: readonly ComparisonItem[];
  readonly truncated: boolean;
  readonly limitations: readonly string[];
}

export interface ComparableDocumentInput {
  readonly name: string;
  readonly format: DocumentFormat;
  readonly bytes: Uint8Array;
}

const MAX_DIFF_ITEMS = 250;
const MAX_LCS_LINES = 600;

function normalizeLines(text: string): string[] {
  return text
    .replace(/\r\n/g, '\n')
    .split('\n')
    .map((line) => line.replace(/\s+/g, ' ').trim())
    .filter((line) => line.length > 0);
}

function diffLines(leftLines: string[], rightLines: string[]): {
  items: ComparisonItem[];
  added: number;
  removed: number;
  unchanged: number;
  truncated: boolean;
} {
  const a = leftLines.slice(0, MAX_LCS_LINES);
  const b = rightLines.slice(0, MAX_LCS_LINES);
  const truncated = leftLines.length > MAX_LCS_LINES || rightLines.length > MAX_LCS_LINES;

  const n = a.length;
  const m = b.length;

  // Bounded LCS table (600x600 max Int32Array ~1.4 MB)
  const stride = m + 1;
  const dp = new Int32Array((n + 1) * stride);
  for (let i = n - 1; i >= 0; i--) {
    for (let j = m - 1; j >= 0; j--) {
      if (a[i] === b[j]) {
        dp[i * stride + j] = dp[(i + 1) * stride + (j + 1)]! + 1;
      } else {
        const down = dp[(i + 1) * stride + j]!;
        const right = dp[i * stride + (j + 1)]!;
        dp[i * stride + j] = down >= right ? down : right;
      }
    }
  }

  const items: ComparisonItem[] = [];
  let added = 0;
  let removed = 0;
  let unchanged = 0;
  let i = 0;
  let j = 0;

  while (i < n && j < m) {
    if (a[i] === b[j]) {
      unchanged++;
      if (items.length < MAX_DIFF_ITEMS) {
        items.push({ kind: 'equal', location: `Line ${i + 1}`, before: a[i], after: b[j] });
      }
      i++;
      j++;
    } else if (dp[(i + 1) * stride + j]! >= dp[i * stride + (j + 1)]!) {
      removed++;
      if (items.length < MAX_DIFF_ITEMS) {
        items.push({ kind: 'removed', location: `Left line ${i + 1}`, before: a[i] });
      }
      i++;
    } else {
      added++;
      if (items.length < MAX_DIFF_ITEMS) {
        items.push({ kind: 'added', location: `Right line ${j + 1}`, after: b[j] });
      }
      j++;
    }
  }
  while (i < n) {
    removed++;
    if (items.length < MAX_DIFF_ITEMS) {
      items.push({ kind: 'removed', location: `Left line ${i + 1}`, before: a[i] });
    }
    i++;
  }
  while (j < m) {
    added++;
    if (items.length < MAX_DIFF_ITEMS) {
      items.push({ kind: 'added', location: `Right line ${j + 1}`, after: b[j] });
    }
    j++;
  }

  return { items, added, removed, unchanged, truncated };
}

function colIndexToLetters(col: number): string {
  let n = col + 1;
  let s = '';
  while (n > 0) {
    const rem = (n - 1) % 26;
    s = String.fromCharCode(65 + rem) + s;
    n = Math.floor((n - 1) / 26);
  }
  return s;
}

async function compareXlsxStructured(
  left: ComparableDocumentInput,
  right: ComparableDocumentInput
): Promise<DocumentComparisonReport> {
  const [wbA, wbB] = await Promise.all([parseXlsxBytes(left.bytes), parseXlsxBytes(right.bytes)]);
  const sheetsA = new Map(wbA.sheets.map((s) => [s.name, s]));
  const sheetsB = new Map(wbB.sheets.map((s) => [s.name, s]));
  const allNames = Array.from(new Set([...sheetsA.keys(), ...sheetsB.keys()]));

  const items: ComparisonItem[] = [];
  let added = 0;
  let removed = 0;
  let modified = 0;
  let unchanged = 0;
  let truncated = false;

  const pushItem = (item: ComparisonItem) => {
    if (items.length < MAX_DIFF_ITEMS) items.push(item);
    else truncated = true;
  };

  for (const sheetName of allNames) {
    const sA = sheetsA.get(sheetName);
    const sB = sheetsB.get(sheetName);
    if (!sA && sB) {
      added++;
      pushItem({ kind: 'added', location: `Sheet "${sheetName}"`, after: `${sB.cells.size} populated cell(s)` });
      continue;
    }
    if (sA && !sB) {
      removed++;
      pushItem({ kind: 'removed', location: `Sheet "${sheetName}"`, before: `${sA.cells.size} populated cell(s)` });
      continue;
    }
    if (!sA || !sB) continue;

    const allKeys = Array.from(new Set([...sA.cells.keys(), ...sB.cells.keys()])).sort();
    for (const key of allKeys) {
      const cA = sA.cells.get(key);
      const cB = sB.cells.get(key);
      const coord = parseCellKey(key);
      const ref = `${sheetName}!${colIndexToLetters(coord.col)}${coord.row + 1}`;
      const reprA = cA ? (cA.formula ? `=${cA.formula}` : formatCellDisplay(cA)) : undefined;
      const reprB = cB ? (cB.formula ? `=${cB.formula}` : formatCellDisplay(cB)) : undefined;

      if (cA && !cB) {
        removed++;
        pushItem({ kind: 'removed', location: ref, before: reprA });
      } else if (!cA && cB) {
        added++;
        pushItem({ kind: 'added', location: ref, after: reprB });
      } else if (reprA !== reprB) {
        modified++;
        pushItem({ kind: 'modified', location: ref, before: reprA, after: reprB });
      } else {
        unchanged++;
      }
    }
  }

  return {
    mode: 'xlsx-structured',
    leftName: left.name,
    rightName: right.name,
    leftFormat: left.format,
    rightFormat: right.format,
    summary: {
      identical: added === 0 && removed === 0 && modified === 0,
      added,
      removed,
      modified,
      unchanged,
      totalChecked: added + removed + modified + unchanged,
    },
    items,
    truncated,
    limitations: [
      'Compares worksheet names, populated cell values, and formula text.',
      'Visual styling differences (colors, column widths, chart positions) are not diffed pixel-by-pixel.',
    ],
  };
}

async function comparePptxStructured(
  left: ComparableDocumentInput,
  right: ComparableDocumentInput
): Promise<DocumentComparisonReport> {
  const [pA, pB] = await Promise.all([parsePptxBytes(left.bytes), parsePptxBytes(right.bytes)]);
  const maxSlides = Math.max(pA.slides.length, pB.slides.length);

  const items: ComparisonItem[] = [];
  let added = 0;
  let removed = 0;
  let modified = 0;
  let unchanged = 0;
  let truncated = false;

  const pushItem = (item: ComparisonItem) => {
    if (items.length < MAX_DIFF_ITEMS) items.push(item);
    else truncated = true;
  };

  for (let i = 0; i < maxSlides; i++) {
    const sA = pA.slides[i];
    const sB = pB.slides[i];
    const label = `Slide ${i + 1}`;
    if (!sA && sB) {
      added++;
      pushItem({ kind: 'added', location: label, after: `${sB.layout} (${sB.objects.length} objects)` });
      continue;
    }
    if (sA && !sB) {
      removed++;
      pushItem({ kind: 'removed', location: label, before: `${sA.layout} (${sA.objects.length} objects)` });
      continue;
    }
    if (!sA || !sB) continue;

    const textA = sA.objects
      .map((o) => (o.kind === 'table' ? o.rows.map((r) => r.map((c) => c.text).join(' | ')).join(' / ') : getObjectPlainText(o)))
      .filter((t) => t.trim().length > 0)
      .join(' · ');
    const textB = sB.objects
      .map((o) => (o.kind === 'table' ? o.rows.map((r) => r.map((c) => c.text).join(' | ')).join(' / ') : getObjectPlainText(o)))
      .filter((t) => t.trim().length > 0)
      .join(' · ');

    let slideChanged = false;
    if (sA.layout !== sB.layout) {
      slideChanged = true;
      modified++;
      pushItem({ kind: 'modified', location: `${label} layout`, before: sA.layout, after: sB.layout });
    }
    if (sA.objects.length !== sB.objects.length) {
      slideChanged = true;
      modified++;
      pushItem({
        kind: 'modified',
        location: `${label} objects`,
        before: `${sA.objects.length} item(s)`,
        after: `${sB.objects.length} item(s)`,
      });
    }
    if (textA !== textB) {
      slideChanged = true;
      modified++;
      pushItem({ kind: 'modified', location: `${label} text`, before: textA || '(empty)', after: textB || '(empty)' });
    }
    if (sA.notes.trim() !== sB.notes.trim()) {
      slideChanged = true;
      modified++;
      pushItem({
        kind: 'modified',
        location: `${label} speaker notes`,
        before: sA.notes.trim() || '(none)',
        after: sB.notes.trim() || '(none)',
      });
    }
    if (!slideChanged) {
      unchanged++;
    }
  }

  return {
    mode: 'pptx-structured',
    leftName: left.name,
    rightName: right.name,
    leftFormat: left.format,
    rightFormat: right.format,
    summary: {
      identical: added === 0 && removed === 0 && modified === 0,
      added,
      removed,
      modified,
      unchanged,
      totalChecked: added + removed + modified + unchanged,
    },
    items,
    truncated,
    limitations: [
      'Compares slide count, layout type, object count, text/table content, and speaker notes.',
      'Does not perform pixel-level rendering diff for animations, custom shapes, or images.',
    ],
  };
}

const MAX_STREAM_INFLATE_BYTES = 2 * 1024 * 1024; // 2 MiB per PDF content stream
const MAX_TOTAL_INFLATE_BYTES = 8 * 1024 * 1024; // 8 MiB per PDF document

async function tryInflateFlate(
  slice: Uint8Array,
  maxBytes: number
): Promise<Uint8Array | null> {
  if (typeof DecompressionStream === 'undefined' || maxBytes <= 0 || slice.byteLength > maxBytes) {
    return null;
  }
  let reader: ReadableStreamDefaultReader<Uint8Array> | null = null;
  try {
    const ds = new DecompressionStream('deflate');
    const copy = new Uint8Array(slice.byteLength);
    copy.set(slice);
    const stream = new Blob([copy]).stream().pipeThrough(ds);
    reader = stream.getReader();
    const chunks: Uint8Array[] = [];
    let total = 0;

    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      if (!value) continue;
      if (total + value.byteLength > maxBytes) {
        await reader.cancel('FlateDecode output cap exceeded');
        return null;
      }
      chunks.push(value);
      total += value.byteLength;
    }

    const out = new Uint8Array(total);
    let offset = 0;
    for (const chunk of chunks) {
      out.set(chunk, offset);
      offset += chunk.byteLength;
    }
    return out;
  } catch {
    try {
      await reader?.cancel();
    } catch {
      // Ignore secondary cancel errors
    }
    return null;
  }
}

function unescapePdfLiteral(raw: string): string {
  return raw
    .replace(/\\n/g, '\n')
    .replace(/\\r/g, '\r')
    .replace(/\\t/g, '\t')
    .replace(/\\([()\\])/g, '$1');
}

function decodePdfHexString(hex: string): string {
  const clean = hex.replace(/\s+/g, '');
  let out = '';
  for (let i = 0; i + 1 < clean.length; i += 2) {
    const byte = Number.parseInt(clean.slice(i, i + 2), 16);
    if (Number.isFinite(byte) && byte >= 0x20 && byte !== 0x7f) {
      out += String.fromCharCode(byte);
    }
  }
  return out;
}

function extractTextTokensFromContentStream(streamText: string): string[] {
  const out: string[] = [];
  const tjMatches = streamText.matchAll(/\(([^()\\]*(?:\\.[^()\\]*)*)\)\s*Tj/g);
  for (const m of tjMatches) {
    if (m[1]) out.push(unescapePdfLiteral(m[1]));
  }
  const hexTjMatches = streamText.matchAll(/<([0-9A-Fa-f\s]+)>\s*Tj/g);
  for (const m of hexTjMatches) {
    if (m[1]) {
      const decoded = decodePdfHexString(m[1]);
      if (decoded.trim()) out.push(decoded);
    }
  }
  const arrayMatches = streamText.matchAll(/\[([\s\S]*?)\]\s*TJ/g);
  for (const arr of arrayMatches) {
    const body = arr[1] ?? '';
    const parts: string[] = [];
    for (const token of body.matchAll(/\(([^()\\]*(?:\\.[^()\\]*)*)\)|<([0-9A-Fa-f\s]+)>/g)) {
      if (token[1]) parts.push(unescapePdfLiteral(token[1]));
      else if (token[2]) parts.push(decodePdfHexString(token[2]));
    }
    const joined = parts.join('');
    if (joined.trim()) out.push(joined);
  }
  return out;
}

async function extractPdfTextFallback(bytes: Uint8Array): Promise<string> {
  const latin1 = new TextDecoder('latin1');
  const full = latin1.decode(bytes);
  const collected: string[] = [];
  const streamToken = 'stream';
  const endStreamToken = 'endstream';
  let cursor = 0;
  let totalInflated = 0;

  while (cursor < full.length && collected.length < 500 && totalInflated < MAX_TOTAL_INFLATE_BYTES) {
    const startIdx = full.indexOf(streamToken, cursor);
    if (startIdx < 0) break;
    let dataStart = startIdx + streamToken.length;
    if (full[dataStart] === '\r' && full[dataStart + 1] === '\n') dataStart += 2;
    else if (full[dataStart] === '\n' || full[dataStart] === '\r') dataStart += 1;
    const endIdx = full.indexOf(endStreamToken, dataStart);
    if (endIdx < 0) break;
    let dataEnd = endIdx;
    while (dataEnd > dataStart && (full[dataEnd - 1] === '\n' || full[dataEnd - 1] === '\r')) {
      dataEnd--;
    }

    const dictHeader = full.slice(Math.max(0, startIdx - 240), startIdx);
    const rawSlice = bytes.subarray(dataStart, dataEnd);
    let contentText: string | null = null;
    if (dictHeader.includes('/FlateDecode')) {
      const remainingBudget = Math.min(MAX_STREAM_INFLATE_BYTES, MAX_TOTAL_INFLATE_BYTES - totalInflated);
      const inflated = await tryInflateFlate(rawSlice, remainingBudget);
      if (inflated) {
        totalInflated += inflated.byteLength;
        contentText = latin1.decode(inflated);
      }
    } else if (rawSlice.length > 0 && rawSlice.length < MAX_STREAM_INFLATE_BYTES) {
      contentText = latin1.decode(rawSlice);
    }
    if (contentText && (contentText.includes('Tj') || contentText.includes('TJ'))) {
      collected.push(...extractTextTokensFromContentStream(contentText));
    }
    cursor = endIdx + endStreamToken.length;
  }

  return collected.join('\n');
}

export async function extractComparableText(
  doc: ComparableDocumentInput,
  options?: CompareDocumentsOptions
): Promise<string> {
  if (doc.format === 'docx') {
    const parsed = await parseDocxBytes(doc.bytes);
    return extractDocxPlainText(parsed);
  }
  if (doc.format === 'xlsx') {
    const parsed = await parseXlsxBytes(doc.bytes);
    return parsed.sheets
      .map((s) => {
        const lines: string[] = [`Sheet: ${s.name}`];
        const keys = Array.from(s.cells.keys()).sort();
        for (const k of keys) {
          const c = s.cells.get(k)!;
          lines.push(c.formula ? `${formatCellDisplay(c)} [=${c.formula}]` : formatCellDisplay(c));
        }
        return lines.join('\n');
      })
      .join('\n');
  }
  if (doc.format === 'pptx') {
    const parsed = await parsePptxBytes(doc.bytes);
    return parsed.slides
      .map((s) => {
        const parts: string[] = [`Slide ${s.slideNumber}`];
        for (const o of s.objects) {
          if (o.kind === 'table') {
            for (const row of o.rows) parts.push(row.map((c) => c.text).join(' | '));
          } else {
            const t = getObjectPlainText(o);
            if (t.trim()) parts.push(t);
          }
        }
        if (s.notes.trim()) parts.push(`Notes: ${s.notes.trim()}`);
        return parts.join('\n');
      })
      .join('\n');
  }
  if (doc.format === 'pdf') {
    if (options?.pdfTextExtractor) {
      const pages = await options.pdfTextExtractor(doc.bytes);
      return pages.join('\n');
    }
    return extractPdfTextFallback(doc.bytes);
  }
  return new TextDecoder('utf-8', { fatal: false }).decode(doc.bytes);
}

export async function compareDocuments(
  left: ComparableDocumentInput,
  right: ComparableDocumentInput,
  options?: CompareDocumentsOptions
): Promise<DocumentComparisonReport> {
  if (left.format === 'xlsx' && right.format === 'xlsx') {
    return compareXlsxStructured(left, right);
  }
  if (left.format === 'pptx' && right.format === 'pptx') {
    return comparePptxStructured(left, right);
  }

  const [leftText, rightText] = await Promise.all([
    extractComparableText(left, options),
    extractComparableText(right, options),
  ]);
  const diff = diffLines(normalizeLines(leftText), normalizeLines(rightText));

  const limitations: string[] = [
    'Compares extracted text lines in reading order; formatting, fonts, and embedded image pixels are not compared.',
  ];
  if (left.format !== right.format) {
    limitations.push(
      `Cross-format comparison (${left.format.toUpperCase()} vs ${right.format.toUpperCase()}) normalizes whitespace and reading order.`
    );
  }

  return {
    mode: 'text-diff',
    leftName: left.name,
    rightName: right.name,
    leftFormat: left.format,
    rightFormat: right.format,
    summary: {
      identical: diff.added === 0 && diff.removed === 0,
      added: diff.added,
      removed: diff.removed,
      modified: 0,
      unchanged: diff.unchanged,
      totalChecked: diff.added + diff.removed + diff.unchanged,
    },
    items: diff.items,
    truncated: diff.truncated,
    limitations,
  };
}
