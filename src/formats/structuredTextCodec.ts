/**
 * Clean-room Structured Text Codecs: XML, JSON, and TSV (PC-018).
 *
 * Zero DOM / Vite / npm dependencies.
 * Security invariants:
 * - XML blocks DTD internal subsets, <!ENTITY>, SYSTEM/PUBLIC external DTDs, and caps depth/nodes
 * - JSON enforces nesting depth limit and ignores __proto__ keys when flattening to CSV
 * - TSV treats every cell as inert plain text (never evaluates formulas)
 */

import { PDFDocument, StandardFonts, rgb } from 'pdf-lib';

const decoder = new TextDecoder('utf-8', { fatal: false });
const MAX_NESTING_DEPTH = 64;
const MAX_XML_NODES = 50_000;
const MAX_XML_ATTRS_PER_ELEM = 256;

export interface XmlValidationResult {
  readonly wellFormed: boolean;
  readonly rootTag: string | null;
  readonly elementCount: number;
  readonly maxDepth: number;
  readonly error?: string;
  readonly securityBlocked?: boolean;
}

export interface JsonValidationResult {
  readonly valid: boolean;
  readonly kind: 'object' | 'array' | 'primitive' | 'invalid';
  readonly topLevelCount: number;
  readonly maxDepth: number;
  readonly error?: string;
}

function sanitizeWinAnsi(raw: string): string {
  return raw
    .replace(/\t/g, '  ')
    .replace(/\r/g, '')
    .replace(/[“”]/g, '"')
    .replace(/[‘’]/g, "'")
    .replace(/[–—]/g, '-')
    .replace(/…/g, '...')
    .replace(/•/g, '*')
    .replace(/[^\x20-\x7E\xA0-\xFF]/g, '?');
}

export function isXmlBytes(bytes: Uint8Array): boolean {
  const head = decoder.decode(bytes.subarray(0, 256)).trimStart().toLowerCase();
  return head.startsWith('<?xml') || (head.startsWith('<') && !head.startsWith('<!doctype html') && !head.startsWith('<html'));
}

/**
 * Strictly non-validating XML well-formedness & XXE safety validator.
 */
export function validateSafeXml(xml: string): XmlValidationResult {
  // Block entity declarations, DTD internal subsets, and external DTDs
  if (/<!\s*ENTITY\b/i.test(xml)) {
    return {
      wellFormed: false,
      rootTag: null,
      elementCount: 0,
      maxDepth: 0,
      securityBlocked: true,
      error: 'Blocked XML containing forbidden <!ENTITY> declaration (XXE protection).',
    };
  }
  if (/<!\s*DOCTYPE\b[^>]*(?:\[|\bSYSTEM\b|\bPUBLIC\b)/i.test(xml)) {
    return {
      wellFormed: false,
      rootTag: null,
      elementCount: 0,
      maxDepth: 0,
      securityBlocked: true,
      error: 'Blocked XML containing external or internal-subset <!DOCTYPE> declaration (XXE protection).',
    };
  }

  const stack: string[] = [];
  let rootTag: string | null = null;
  let elementCount = 0;
  let maxDepth = 0;

  let i = 0;
  while (i < xml.length) {
    const lt = xml.indexOf('<', i);
    if (lt === -1) break;
    if (xml.startsWith('<!--', lt)) {
      const end = xml.indexOf('-->', lt + 4);
      if (end === -1) {
        return { wellFormed: false, rootTag, elementCount, maxDepth, error: 'Unterminated XML comment.' };
      }
      i = end + 3;
      continue;
    }
    if (xml.startsWith('<![CDATA[', lt)) {
      const end = xml.indexOf(']]>', lt + 9);
      if (end === -1) {
        return { wellFormed: false, rootTag, elementCount, maxDepth, error: 'Unterminated CDATA section.' };
      }
      i = end + 3;
      continue;
    }
    if (xml.startsWith('<?', lt)) {
      const end = xml.indexOf('?>', lt + 2);
      if (end === -1) {
        return { wellFormed: false, rootTag, elementCount, maxDepth, error: 'Unterminated processing instruction.' };
      }
      i = end + 2;
      continue;
    }
    if (xml.startsWith('<!DOCTYPE', lt) || xml.startsWith('<!doctype', lt)) {
      const end = xml.indexOf('>', lt + 9);
      if (end === -1) {
        return { wellFormed: false, rootTag, elementCount, maxDepth, error: 'Unterminated DOCTYPE.' };
      }
      i = end + 1;
      continue;
    }

    const gt = xml.indexOf('>', lt + 1);
    if (gt === -1) {
      return { wellFormed: false, rootTag, elementCount, maxDepth, error: 'Unterminated XML tag.' };
    }
    const rawTag = xml.slice(lt + 1, gt).trim();
    if (!rawTag) {
      return { wellFormed: false, rootTag, elementCount, maxDepth, error: 'Empty XML tag "<>".' };
    }

    if (rawTag.startsWith('/')) {
      const closeName = rawTag.slice(1).trim();
      const expected = stack.pop();
      if (expected !== closeName) {
        return {
          wellFormed: false,
          rootTag,
          elementCount,
          maxDepth,
          error: `Mismatched closing tag "</${closeName}>" (expected "</${expected ?? 'none'}>").`,
        };
      }
    } else {
      const selfClosing = rawTag.endsWith('/');
      const body = selfClosing ? rawTag.slice(0, -1).trim() : rawTag;
      const nameMatch = /^([A-Za-z_][\w.:-]*)/.exec(body);
      if (!nameMatch) {
        return { wellFormed: false, rootTag, elementCount, maxDepth, error: `Invalid XML tag name in "<${rawTag}>".` };
      }
      const tagName = nameMatch[1]!;
      const attrMatches = body.slice(tagName.length).match(/[A-Za-z_][\w.:-]*\s*=/g);
      if (attrMatches && attrMatches.length > MAX_XML_ATTRS_PER_ELEM) {
        return {
          wellFormed: false,
          rootTag,
          elementCount,
          maxDepth,
          securityBlocked: true,
          error: `Element "<${tagName}>" exceeds max attribute limit (${MAX_XML_ATTRS_PER_ELEM}).`,
        };
      }

      if (!rootTag) rootTag = tagName;
      elementCount++;
      if (elementCount > MAX_XML_NODES) {
        return {
          wellFormed: false,
          rootTag,
          elementCount,
          maxDepth,
          securityBlocked: true,
          error: `XML exceeds max element count limit (${MAX_XML_NODES}).`,
        };
      }

      if (!selfClosing) {
        stack.push(tagName);
        if (stack.length > maxDepth) maxDepth = stack.length;
        if (stack.length > MAX_NESTING_DEPTH) {
          return {
            wellFormed: false,
            rootTag,
            elementCount,
            maxDepth,
            securityBlocked: true,
            error: `XML nesting exceeds safety limit (${MAX_NESTING_DEPTH}).`,
          };
        }
      }
    }
    i = gt + 1;
  }

  if (stack.length > 0) {
    return {
      wellFormed: false,
      rootTag,
      elementCount,
      maxDepth,
      error: `Unclosed XML element(s): ${stack.join(', ')}.`,
    };
  }
  if (!rootTag) {
    return {
      wellFormed: false,
      rootTag: null,
      elementCount: 0,
      maxDepth: 0,
      error: 'XML contains no root element.',
    };
  }
  return { wellFormed: true, rootTag, elementCount, maxDepth };
}

export function extractXmlPlainText(xml: string): string {
  const check = validateSafeXml(xml);
  if (!check.wellFormed && check.securityBlocked) {
    throw new Error(check.error ?? 'XML blocked for security.');
  }
  return xml
    .replace(/<\?[\s\S]*?\?>/g, ' ')
    .replace(/<!--[\s\S]*?-->/g, ' ')
    .replace(/<!\[CDATA\[([\s\S]*?)\]\]>/g, '$1')
    .replace(/<\/[^>]+>/g, '\n')
    .replace(/<[^>]+>/g, ' ')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'")
    .replace(/&amp;/g, '&')
    .split('\n')
    .map((line) => line.replace(/\s+/g, ' ').trim())
    .filter(Boolean)
    .join('\n');
}

function measureJsonDepth(value: unknown, current = 1): number {
  if (current > MAX_NESTING_DEPTH + 1) return current;
  if (value === null || typeof value !== 'object') return current;
  let max = current;
  if (Array.isArray(value)) {
    for (const item of value) {
      max = Math.max(max, measureJsonDepth(item, current + 1));
      if (max > MAX_NESTING_DEPTH) return max;
    }
  } else {
    for (const k of Object.keys(value as Record<string, unknown>)) {
      max = Math.max(max, measureJsonDepth((value as Record<string, unknown>)[k], current + 1));
      if (max > MAX_NESTING_DEPTH) return max;
    }
  }
  return max;
}

export function validateJsonText(text: string): JsonValidationResult {
  try {
    const parsed: unknown = JSON.parse(text);
    const maxDepth = measureJsonDepth(parsed);
    if (maxDepth > MAX_NESTING_DEPTH) {
      return {
        valid: false,
        kind: 'invalid',
        topLevelCount: 0,
        maxDepth,
        error: `JSON nesting exceeds safety limit (${MAX_NESTING_DEPTH}).`,
      };
    }
    if (Array.isArray(parsed)) {
      return { valid: true, kind: 'array', topLevelCount: parsed.length, maxDepth };
    }
    if (parsed !== null && typeof parsed === 'object') {
      return {
        valid: true,
        kind: 'object',
        topLevelCount: Object.keys(parsed as Record<string, unknown>).length,
        maxDepth,
      };
    }
    return { valid: true, kind: 'primitive', topLevelCount: 1, maxDepth };
  } catch (err) {
    return {
      valid: false,
      kind: 'invalid',
      topLevelCount: 0,
      maxDepth: 0,
      error: err instanceof Error ? err.message : 'Invalid JSON syntax.',
    };
  }
}

export function formatJsonPretty(text: string): string {
  const res = validateJsonText(text);
  if (!res.valid) throw new Error(res.error ?? 'Invalid JSON.');
  return JSON.stringify(JSON.parse(text), null, 2);
}

function escapeCsvCell(value: string): string {
  return /[",\r\n]/.test(value) ? `"${value.replace(/"/g, '""')}"` : value;
}

/**
 * Converts a top-level JSON array of plain objects to CSV.
 * Ignores prototype-pollution keys (`__proto__`, `constructor`, `prototype`).
 */
export function jsonArrayToCsv(text: string): string {
  const check = validateJsonText(text);
  if (!check.valid) throw new Error(check.error ?? 'Invalid JSON.');
  const parsed: unknown = JSON.parse(text);
  if (!Array.isArray(parsed) || parsed.length === 0) {
    throw new Error('JSON → CSV requires a non-empty top-level array of objects.');
  }
  const keySet = new Set<string>();
  const rowsObj: Array<Record<string, unknown>> = [];
  for (const item of parsed) {
    if (item === null || typeof item !== 'object' || Array.isArray(item)) {
      throw new Error('JSON → CSV requires every array element to be a JSON object.');
    }
    const rec = item as Record<string, unknown>;
    for (const k of Object.keys(rec)) {
      if (k === '__proto__' || k === 'constructor' || k === 'prototype') continue;
      keySet.add(k);
    }
    rowsObj.push(rec);
  }
  const headers = [...keySet];
  const lines = [headers.map(escapeCsvCell).join(',')];
  for (const row of rowsObj) {
    const cells = headers.map((h) => {
      const val = Object.prototype.hasOwnProperty.call(row, h) ? row[h] : '';
      if (val === null || val === undefined) return '';
      if (typeof val === 'object') return escapeCsvCell(JSON.stringify(val));
      return escapeCsvCell(String(val));
    });
    lines.push(cells.join(','));
  }
  return lines.join('\r\n');
}

export function parseTsvRows(tsv: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = '';
  let inQuotes = false;

  for (let i = 0; i < tsv.length; i++) {
    const ch = tsv[i]!;
    if (inQuotes) {
      if (ch === '"') {
        if (tsv[i + 1] === '"') {
          cell += '"';
          i++;
        } else {
          inQuotes = false;
        }
      } else {
        cell += ch;
      }
      continue;
    }
    if (ch === '"' && cell.length === 0) {
      inQuotes = true;
    } else if (ch === '\t') {
      row.push(cell);
      cell = '';
    } else if (ch === '\r') {
      if (tsv[i + 1] === '\n') i++;
      row.push(cell);
      rows.push(row);
      row = [];
      cell = '';
    } else if (ch === '\n') {
      row.push(cell);
      rows.push(row);
      row = [];
      cell = '';
    } else {
      cell += ch;
    }
  }
  if (cell.length > 0 || row.length > 0) {
    row.push(cell);
    rows.push(row);
  }
  return rows.filter((r) => !(r.length === 1 && r[0] === ''));
}

export function tsvToCsv(tsv: string): string {
  return parseTsvRows(tsv)
    .map((r) => r.map(escapeCsvCell).join(','))
    .join('\r\n');
}

export function csvRowsToTsv(rows: ReadonlyArray<readonly string[]>): string {
  return rows
    .map((r) =>
      r
        .map((c) => (/[\t"\r\n]/.test(c) ? `"${c.replace(/"/g, '""')}"` : c))
        .join('\t')
    )
    .join('\r\n');
}

export async function renderMonospaceTextToPdf(params: {
  title: string;
  text: string;
  width?: number;
  height?: number;
  margin?: number;
}): Promise<{ bytes: Uint8Array; pageCount: number }> {
  const width = params.width ?? 612;
  const height = params.height ?? 792;
  const margin = params.margin ?? 44;
  const contentW = Math.max(80, width - margin * 2);

  const pdf = await PDFDocument.create();
  pdf.setTitle(params.title);
  pdf.setCreator('PdfCraft Offline Converter');

  const font = await pdf.embedFont(StandardFonts.Courier);
  const bold = await pdf.embedFont(StandardFonts.HelveticaBold);

  let page = pdf.addPage([width, height]);
  let y = height - margin;

  page.drawText(sanitizeWinAnsi(params.title), {
    x: margin,
    y: y - 12,
    size: 11.5,
    font: bold,
    color: rgb(0.08, 0.1, 0.16),
  });
  y -= 24;

  const size = 8.5;
  const lineH = 11.5;
  const maxChars = Math.max(20, Math.floor(contentW / (size * 0.6)));
  const rawLines = params.text.replace(/\r\n/g, '\n').split('\n');

  for (const raw of rawLines.slice(0, 6000)) {
    const safe = sanitizeWinAnsi(raw);
    const chunks: string[] = [];
    if (safe.length === 0) {
      chunks.push('');
    } else {
      for (let pos = 0; pos < safe.length; pos += maxChars) {
        chunks.push(safe.slice(pos, pos + maxChars));
      }
    }
    for (const chunk of chunks) {
      if (y - lineH < margin) {
        page = pdf.addPage([width, height]);
        y = height - margin;
      }
      if (chunk) {
        page.drawText(chunk, {
          x: margin,
          y: y - size,
          size,
          font,
          color: rgb(0.14, 0.17, 0.22),
        });
      }
      y -= lineH;
    }
  }

  return { bytes: await pdf.save({ useObjectStreams: true }), pageCount: pdf.getPageCount() };
}
