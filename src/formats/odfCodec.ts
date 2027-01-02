/**
 * Clean-room OpenDocument Format (ODF 1.2/1.3 — ISO/IEC 26300) codecs (PC-018).
 *
 * Covers ODT (text), ODS (spreadsheet), and ODP (presentation) reusing the
 * hardened `src/docx/opcZip.ts` archive engine (zero new dependencies).
 *
 * Security invariants:
 * - Bounded ZIP entry count, per-entry size, total size, ratio, streaming inflate & CRC-32
 * - Rejects DTD/ENTITY/XXE inside every XML part
 * - Detects & rejects encrypted ODF packages (`manifest:encryption-data`)
 * - Flags & strips macro directories (`Basic/`, `Dialogs/`, `Scripts/`) on safe re-save
 * - Caps ODS `table:number-columns-repeated` (256) and `table:number-rows-repeated` (5,000)
 * - Preserves `table:formula` verbatim without silently replacing formulas with cached values
 */

import { PDFDocument, StandardFonts, rgb } from 'pdf-lib';
import {
  crc32,
  decodeUtf8,
  encodeUtf8,
  escapeXml,
  extractBalancedElements,
  getXmlAttr,
  readOpcZip,
  unescapeXml,
  validateOpcEntryPath,
} from '../docx/opcZip.ts';

export type OdfFormat = 'odt' | 'ods' | 'odp';

export const ODF_MIME_TYPES: Record<OdfFormat, string> = {
  odt: 'application/vnd.oasis.opendocument.text',
  ods: 'application/vnd.oasis.opendocument.spreadsheet',
  odp: 'application/vnd.oasis.opendocument.presentation',
};

const MAX_ODS_COL_REPEAT = 256;
const MAX_ODS_ROW_REPEAT = 5_000;
const MAX_ODS_COLS = 256;
const MAX_ODS_ROWS = 5_000;

export interface OdfMetadata {
  readonly title: string;
  readonly creator?: string;
  readonly generator?: string;
}

export interface OdtBlock {
  readonly kind: 'heading' | 'paragraph' | 'list-item' | 'table';
  readonly text: string;
  readonly level?: number;
  readonly rows?: readonly (readonly string[])[];
}

export interface OdtDocument {
  readonly format: 'odt';
  readonly metadata: OdfMetadata;
  readonly blocks: readonly OdtBlock[];
  readonly warnings: readonly string[];
  readonly hasMacros: boolean;
  readonly preservedExtraEntries: ReadonlyMap<string, Uint8Array>;
}

export interface OdsCell {
  readonly value: string;
  readonly valueType?: string;
  readonly formula?: string;
}

export interface OdsSheet {
  readonly name: string;
  readonly rows: readonly (readonly OdsCell[])[];
  readonly truncatedRepeats: boolean;
}

export interface OdsWorkbook {
  readonly format: 'ods';
  readonly metadata: OdfMetadata;
  readonly sheets: readonly OdsSheet[];
  readonly warnings: readonly string[];
  readonly hasMacros: boolean;
  readonly preservedExtraEntries: ReadonlyMap<string, Uint8Array>;
}

export interface OdpSlide {
  readonly name: string;
  readonly title: string;
  readonly texts: readonly string[];
  readonly notes: string;
}

export interface OdpPresentation {
  readonly format: 'odp';
  readonly metadata: OdfMetadata;
  readonly slides: readonly OdpSlide[];
  readonly warnings: readonly string[];
  readonly hasMacros: boolean;
  readonly preservedExtraEntries: ReadonlyMap<string, Uint8Array>;
}

function isOdfMacroEntry(name: string): boolean {
  const lower = name.toLowerCase();
  return lower.startsWith('basic/') || lower.startsWith('dialogs/') || lower.startsWith('scripts/');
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

function extractInlineOdfText(xmlFragment: string): string {
  return unescapeXml(
    xmlFragment
      .replace(/<text:s\b[^>]*?text:c="(\d+)"[^>]*\/>/g, (_, count: string) =>
        ' '.repeat(Math.min(16, Number.parseInt(count, 10) || 1))
      )
      .replace(/<text:s\b[^>]*\/>/g, ' ')
      .replace(/<text:tab\b[^>]*\/>/g, '\t')
      .replace(/<text:line-break\b[^>]*\/>/g, '\n')
      .replace(/<[^>]+>/g, '')
  );
}

function getEntryCaseInsensitive(entries: Map<string, Uint8Array>, target: string): Uint8Array | undefined {
  const exact = entries.get(target);
  if (exact) return exact;
  const lowerTarget = target.toLowerCase();
  for (const [k, v] of entries.entries()) {
    if (k.toLowerCase() === lowerTarget) return v;
  }
  return undefined;
}

function parseOdfMetadata(entries: Map<string, Uint8Array>, fallbackTitle: string): OdfMetadata {
  const metaBytes = getEntryCaseInsensitive(entries, 'meta.xml');
  if (!metaBytes) return { title: fallbackTitle };
  const xml = decodeUtf8(metaBytes);
  const titleMatch = /<dc:title[^>]*>([\s\S]*?)<\/dc:title>/i.exec(xml);
  const creatorMatch = /<dc:creator[^>]*>([\s\S]*?)<\/dc:creator>/i.exec(xml);
  const genMatch = /<meta:generator[^>]*>([\s\S]*?)<\/meta:generator>/i.exec(xml);
  return {
    title: titleMatch ? unescapeXml(titleMatch[1]!.replace(/<[^>]+>/g, '').trim()) || fallbackTitle : fallbackTitle,
    creator: creatorMatch ? unescapeXml(creatorMatch[1]!.trim()) : undefined,
    generator: genMatch ? unescapeXml(genMatch[1]!.trim()) : undefined,
  };
}

function assertUnencryptedOdfManifest(entries: Map<string, Uint8Array>): void {
  const manifestBytes = getEntryCaseInsensitive(entries, 'META-INF/manifest.xml');
  if (!manifestBytes) return;
  const manifestXml = decodeUtf8(manifestBytes);
  if (/<\s*(?:manifest:)?encryption-data\b/i.test(manifestXml)) {
    throw new Error('This OpenDocument file is password-protected/encrypted and cannot be opened offline.');
  }
}

function collectOdfMacrosAndExtras(
  entries: Map<string, Uint8Array>,
  coreNames: Set<string>
): { hasMacros: boolean; macroEntries: string[]; extras: Map<string, Uint8Array> } {
  const macroEntries: string[] = [];
  const extras = new Map<string, Uint8Array>();
  for (const [k, v] of entries.entries()) {
    if (isOdfMacroEntry(k)) {
      macroEntries.push(k);
      continue;
    }
    if (!coreNames.has(k)) {
      extras.set(k, v);
    }
  }
  return { hasMacros: macroEntries.length > 0, macroEntries, extras };
}

/**
 * Detect ODT / ODS / ODP from raw ZIP bytes (checks `mimetype` entry safely without inflating large parts).
 */
export function sniffOdfMimeFromEntries(entryNames: readonly string[], rawBytes: Uint8Array): OdfFormat | null {
  // ODF spec mandates `mimetype` stored uncompressed as the first ZIP entry.
  if (
    rawBytes.length >= 38 &&
    rawBytes[0] === 0x50 && rawBytes[1] === 0x4b && rawBytes[2] === 0x03 && rawBytes[3] === 0x04
  ) {
    const method = rawBytes[8]! | (rawBytes[9]! << 8);
    const compSize =
      (rawBytes[18]! | (rawBytes[19]! << 8) | (rawBytes[20]! << 16) | (rawBytes[21]! << 24)) >>> 0;
    const nameLen = rawBytes[26]! | (rawBytes[27]! << 8);
    const extraLen = rawBytes[28]! | (rawBytes[29]! << 8);
    const nameStart = 30;
    const nameEnd = nameStart + nameLen;
    if (nameEnd <= rawBytes.length) {
      const name = decodeUtf8(rawBytes.subarray(nameStart, nameEnd));
      if (name === 'mimetype' && method === 0 && nameEnd + extraLen + compSize <= rawBytes.length && compSize <= 128) {
        const mime = decodeUtf8(rawBytes.subarray(nameEnd + extraLen, nameEnd + extraLen + compSize)).trim();
        if (mime === ODF_MIME_TYPES.odt) return 'odt';
        if (mime === ODF_MIME_TYPES.ods) return 'ods';
        if (mime === ODF_MIME_TYPES.odp) return 'odp';
      }
    }
  }
  const hasOdfLayout =
    entryNames.includes('content.xml') &&
    (entryNames.includes('META-INF/manifest.xml') || entryNames.includes('mimetype'));
  if (!hasOdfLayout) return null;
  return null;
}

function concatChunks(chunks: Uint8Array[], total: number): Uint8Array {
  const out = new Uint8Array(total);
  let offset = 0;
  for (const c of chunks) {
    out.set(c, offset);
    offset += c.byteLength;
  }
  return out;
}

/**
 * Writes an ODF-compliant ZIP archive with `mimetype` as the first, uncompressed entry (method 0).
 */
async function writeOdfZip(mimeType: string, entries: Map<string, Uint8Array | string>): Promise<Uint8Array> {
  const ordered: Array<[string, Uint8Array, boolean]> = [['mimetype', encodeUtf8(mimeType), false]];
  for (const [k, v] of entries.entries()) {
    if (k === 'mimetype') continue;
    ordered.push([k, typeof v === 'string' ? encodeUtf8(v) : v, true]);
  }

  const localParts: Uint8Array[] = [];
  const centralParts: Uint8Array[] = [];
  let offset = 0;

  for (const [rawName, plain, allowCompress] of ordered) {
    const name = validateOpcEntryPath(rawName);
    const nameBytes = encodeUtf8(name);
    const checksum = crc32(plain);
    let method = 0;
    let payload = plain;

    if (allowCompress && plain.length > 64 && typeof CompressionStream !== 'undefined') {
      try {
        const cs = new CompressionStream('deflate-raw');
        const writer = cs.writable.getWriter();
        const copy = new Uint8Array(plain.byteLength);
        copy.set(plain);
        const wp = writer.write(copy).then(() => writer.close());
        const reader = cs.readable.getReader();
        const chunks: Uint8Array[] = [];
        let total = 0;
        while (true) {
          const { value, done } = await reader.read();
          if (done) break;
          if (value) {
            chunks.push(value);
            total += value.byteLength;
          }
        }
        await wp;
        const deflated = concatChunks(chunks, total);
        if (deflated.length < plain.length) {
          method = 8;
          payload = deflated;
        }
      } catch {
        // Fallback to stored
      }
    }

    const lfh = new Uint8Array(30 + nameBytes.length);
    const lv = new DataView(lfh.buffer);
    lv.setUint32(0, 0x04034b50, true);
    lv.setUint16(4, 20, true);
    lv.setUint16(6, 0x0800, true);
    lv.setUint16(8, method, true);
    lv.setUint16(10, 0, true);
    lv.setUint16(12, 0x5421, true);
    lv.setUint32(14, checksum, true);
    lv.setUint32(18, payload.length, true);
    lv.setUint32(22, plain.length, true);
    lv.setUint16(26, nameBytes.length, true);
    lv.setUint16(28, 0, true);
    lfh.set(nameBytes, 30);
    localParts.push(lfh, payload);

    const cdh = new Uint8Array(46 + nameBytes.length);
    const cv = new DataView(cdh.buffer);
    cv.setUint32(0, 0x02014b50, true);
    cv.setUint16(4, 20, true);
    cv.setUint16(6, 20, true);
    cv.setUint16(8, 0x0800, true);
    cv.setUint16(10, method, true);
    cv.setUint16(12, 0, true);
    cv.setUint16(14, 0x5421, true);
    cv.setUint32(16, checksum, true);
    cv.setUint32(20, payload.length, true);
    cv.setUint32(24, plain.length, true);
    cv.setUint16(28, nameBytes.length, true);
    cv.setUint32(42, offset, true);
    cdh.set(nameBytes, 46);
    centralParts.push(cdh);

    offset += lfh.length + payload.length;
  }

  const centralSize = centralParts.reduce((s, p) => s + p.length, 0);
  const eocd = new Uint8Array(22);
  const ev = new DataView(eocd.buffer);
  ev.setUint32(0, 0x06054b50, true);
  ev.setUint16(8, ordered.length, true);
  ev.setUint16(10, ordered.length, true);
  ev.setUint32(12, centralSize, true);
  ev.setUint32(16, offset, true);
  return concatChunks([...localParts, ...centralParts, eocd], offset + centralSize + eocd.length);
}

function buildManifestXml(mimeType: string, files: readonly string[]): string {
  const entries = [
    `<manifest:file-entry manifest:full-path="/" manifest:version="1.2" manifest:media-type="${escapeXml(mimeType)}"/>`,
    ...files.map((f) => {
      const mt = f.endsWith('.xml') ? 'text/xml' : 'application/octet-stream';
      return `<manifest:file-entry manifest:full-path="${escapeXml(f)}" manifest:media-type="${mt}"/>`;
    }),
  ].join('\n  ');
  return `<?xml version="1.0" encoding="UTF-8"?>\n<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2">\n  ${entries}\n</manifest:manifest>`;
}

function buildMetaXml(meta: OdfMetadata): string {
  return (
    `<?xml version="1.0" encoding="UTF-8"?>\n` +
    `<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" ` +
    `xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" office:version="1.2">` +
    `<office:meta><dc:title>${escapeXml(meta.title)}</dc:title>` +
    (meta.creator ? `<dc:creator>${escapeXml(meta.creator)}</dc:creator>` : '') +
    `<meta:generator>PdfCraft Offline ODF Codec</meta:generator></office:meta></office:document-meta>`
  );
}

// ---------------------------------------------------------------------------
// ODT (OpenDocument Text)
// ---------------------------------------------------------------------------

export async function parseOdtBytes(bytes: Uint8Array, fallbackTitle = 'Document'): Promise<OdtDocument> {
  const { entries } = await readOpcZip(bytes);
  assertUnencryptedOdfManifest(entries);
  const contentBytes = getEntryCaseInsensitive(entries, 'content.xml');
  if (!contentBytes) throw new Error('ODT archive is missing required content.xml.');
  const contentXml = decodeUtf8(contentBytes);
  const warnings: string[] = [];
  const { hasMacros, macroEntries, extras } = collectOdfMacrosAndExtras(
    entries,
    new Set(['mimetype', 'content.xml', 'meta.xml', 'META-INF/manifest.xml'])
  );
  if (hasMacros) {
    warnings.push(`Macros detected (${macroEntries.join(', ')}) — never executed and stripped on safe re-save.`);
  }

  const bodyMatches = extractBalancedElements(contentXml, ['office:text']);
  const bodyXml = bodyMatches[0]?.inner ?? contentXml;
  const blocks: OdtBlock[] = [];

  for (const el of extractBalancedElements(bodyXml, ['text:h', 'text:p', 'text:list', 'table:table'])) {
    if (el.tag === 'text:h') {
      const level = Number.parseInt(getXmlAttr(el.attrs, 'text:outline-level') ?? '1', 10) || 1;
      blocks.push({ kind: 'heading', level: Math.min(6, Math.max(1, level)), text: extractInlineOdfText(el.inner).trim() });
    } else if (el.tag === 'text:p') {
      const text = extractInlineOdfText(el.inner);
      if (text.trim()) blocks.push({ kind: 'paragraph', text });
    } else if (el.tag === 'text:list') {
      for (const item of extractBalancedElements(el.inner, ['text:list-item'])) {
        const text = extractInlineOdfText(item.inner).trim();
        if (text) blocks.push({ kind: 'list-item', text });
      }
    } else if (el.tag === 'table:table') {
      const rows: string[][] = [];
      for (const tr of extractBalancedElements(el.inner, ['table:table-row'])) {
        const cells: string[] = [];
        for (const td of extractBalancedElements(tr.inner, ['table:table-cell'])) {
          const repeatRaw = Number.parseInt(getXmlAttr(td.attrs, 'table:number-columns-repeated') ?? '1', 10) || 1;
          const repeat = Math.min(MAX_ODS_COL_REPEAT, Math.max(1, repeatRaw));
          const txt = extractInlineOdfText(td.inner).replace(/\s+/g, ' ').trim();
          for (let r = 0; r < repeat && cells.length < 64; r++) cells.push(txt);
        }
        while (cells.length > 0 && cells[cells.length - 1] === '') cells.pop();
        if (cells.length > 0) rows.push(cells);
      }
      if (rows.length > 0) {
        blocks.push({
          kind: 'table',
          text: rows.map((r) => r.join(' | ')).join('\n'),
          rows,
        });
      }
    }
  }

  if (/<draw:frame\b|<draw:image\b/i.test(bodyXml)) {
    warnings.push('ODT contains embedded images or draw frames; preview/PDF renders text and tables only.');
  }
  if (/<text:tracked-changes\b/i.test(bodyXml)) {
    warnings.push('ODT contains tracked changes; revision history is omitted in simplified view.');
  }
  if (/<office:annotation\b/i.test(bodyXml)) {
    warnings.push('ODT contains comments/annotations omitted in simplified view.');
  }

  return {
    format: 'odt',
    metadata: parseOdfMetadata(entries, fallbackTitle),
    blocks,
    warnings,
    hasMacros,
    preservedExtraEntries: extras,
  };
}

export function extractOdtPlainText(doc: OdtDocument): string {
  return doc.blocks
    .map((b) => (b.kind === 'list-item' ? `• ${b.text}` : b.text))
    .join('\n')
    .trimEnd();
}

export async function serializeOdtBytes(doc: OdtDocument): Promise<Uint8Array> {
  const body = doc.blocks
    .map((b) => {
      if (b.kind === 'heading') {
        return `<text:h text:outline-level="${b.level ?? 1}">${escapeXml(b.text)}</text:h>`;
      }
      if (b.kind === 'list-item') {
        return `<text:list><text:list-item><text:p>${escapeXml(b.text)}</text:p></text:list-item></text:list>`;
      }
      if (b.kind === 'table' && b.rows) {
        const trXml = b.rows
          .map(
            (r) =>
              `<table:table-row>${r
                .map((c) => `<table:table-cell><text:p>${escapeXml(c)}</text:p></table:table-cell>`)
                .join('')}</table:table-row>`
          )
          .join('');
        return `<table:table>${trXml}</table:table>`;
      }
      return `<text:p>${escapeXml(b.text)}</text:p>`;
    })
    .join('\n      ');

  const contentXml =
    `<?xml version="1.0" encoding="UTF-8"?>\n` +
    `<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" ` +
    `xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" ` +
    `xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" office:version="1.2">` +
    `<office:body><office:text>\n      ${body}\n    </office:text></office:body></office:document-content>`;

  const entries = new Map<string, Uint8Array | string>();
  for (const [k, v] of doc.preservedExtraEntries.entries()) {
    if (!isOdfMacroEntry(k)) entries.set(k, v);
  }
  entries.set('content.xml', contentXml);
  entries.set('meta.xml', buildMetaXml(doc.metadata));
  entries.set('META-INF/manifest.xml', buildManifestXml(ODF_MIME_TYPES.odt, ['content.xml', 'meta.xml']));
  return writeOdfZip(ODF_MIME_TYPES.odt, entries);
}

export async function exportOdtToPdf(
  doc: OdtDocument,
  options?: { width?: number; height?: number; margin?: number; title?: string }
): Promise<{ bytes: Uint8Array; pageCount: number }> {
  const width = options?.width ?? 612;
  const height = options?.height ?? 792;
  const margin = options?.margin ?? 48;
  const contentW = Math.max(80, width - margin * 2);

  const pdf = await PDFDocument.create();
  pdf.setTitle(options?.title || doc.metadata.title);
  pdf.setCreator('PdfCraft Offline ODF Exporter');
  const bodyFont = await pdf.embedFont(StandardFonts.Helvetica);
  const boldFont = await pdf.embedFont(StandardFonts.HelveticaBold);

  let page = pdf.addPage([width, height]);
  let y = height - margin;
  const ensure = (h: number) => {
    if (y - h < margin) {
      page = pdf.addPage([width, height]);
      y = height - margin;
    }
  };

  for (const blk of doc.blocks) {
    if (blk.kind === 'heading') {
      const size = Math.max(11.5, 16 - (blk.level ?? 1));
      const safe = sanitizeWinAnsi(blk.text);
      ensure(size + 10);
      y -= 4;
      page.drawText(safe, { x: margin, y: y - size, size, font: boldFont, color: rgb(0.08, 0.1, 0.16) });
      y -= size + 6;
      continue;
    }
    const text = blk.kind === 'list-item' ? `• ${blk.text}` : blk.text;
    const indent = blk.kind === 'list-item' ? 12 : 0;
    const size = 10.5;
    const lineH = 14.5;
    for (const seg of text.split('\n')) {
      const safe = sanitizeWinAnsi(seg);
      const words = safe.split(/\s+/).filter(Boolean);
      let cur = '';
      for (const w of words) {
        const cand = cur ? `${cur} ${w}` : w;
        if (bodyFont.widthOfTextAtSize(cand, size) <= contentW - indent) {
          cur = cand;
        } else {
          ensure(lineH);
          page.drawText(cur, { x: margin + indent, y: y - size, size, font: bodyFont, color: rgb(0.16, 0.18, 0.22) });
          y -= lineH;
          cur = w;
        }
      }
      if (cur) {
        ensure(lineH);
        page.drawText(cur, { x: margin + indent, y: y - size, size, font: bodyFont, color: rgb(0.16, 0.18, 0.22) });
        y -= lineH;
      }
    }
    y -= 3;
  }

  return { bytes: await pdf.save({ useObjectStreams: true }), pageCount: pdf.getPageCount() };
}

// ---------------------------------------------------------------------------
// ODS (OpenDocument Spreadsheet)
// ---------------------------------------------------------------------------

export async function parseOdsBytes(bytes: Uint8Array, fallbackTitle = 'Workbook'): Promise<OdsWorkbook> {
  const { entries } = await readOpcZip(bytes);
  assertUnencryptedOdfManifest(entries);
  const contentBytes = getEntryCaseInsensitive(entries, 'content.xml');
  if (!contentBytes) throw new Error('ODS archive is missing required content.xml.');
  const contentXml = decodeUtf8(contentBytes);
  const warnings: string[] = [];
  const { hasMacros, macroEntries, extras } = collectOdfMacrosAndExtras(
    entries,
    new Set(['mimetype', 'content.xml', 'meta.xml', 'META-INF/manifest.xml'])
  );
  if (hasMacros) {
    warnings.push(`Macros detected (${macroEntries.join(', ')}) — never executed and stripped on safe re-save.`);
  }

  const bodyXml = extractBalancedElements(contentXml, ['office:spreadsheet'])[0]?.inner ?? contentXml;
  const sheets: OdsSheet[] = [];
  let sawFormulas = false;
  let sawRepeatCap = false;

  for (const tbl of extractBalancedElements(bodyXml, ['table:table'])) {
    const name = getXmlAttr(tbl.attrs, 'table:name') ?? `Sheet${sheets.length + 1}`;
    const rows: OdsCell[][] = [];
    let truncatedRepeats = false;

    for (const tr of extractBalancedElements(tbl.inner, ['table:table-row'])) {
      const rRepRaw = Number.parseInt(getXmlAttr(tr.attrs, 'table:number-rows-repeated') ?? '1', 10) || 1;
      const rRep = Math.min(MAX_ODS_ROW_REPEAT, Math.max(1, rRepRaw));
      if (rRepRaw > MAX_ODS_ROW_REPEAT) truncatedRepeats = true;

      const rowCells: OdsCell[] = [];
      for (const td of extractBalancedElements(tr.inner, ['table:table-cell', 'table:covered-table-cell'])) {
        const cRepRaw = Number.parseInt(getXmlAttr(td.attrs, 'table:number-columns-repeated') ?? '1', 10) || 1;
        const cRep = Math.min(MAX_ODS_COL_REPEAT, Math.max(1, cRepRaw));
        if (cRepRaw > MAX_ODS_COL_REPEAT) truncatedRepeats = true;

        const valueType = getXmlAttr(td.attrs, 'office:value-type');
        const formula = getXmlAttr(td.attrs, 'table:formula');
        if (formula) sawFormulas = true;
        const rawVal = getXmlAttr(td.attrs, 'office:value') ?? getXmlAttr(td.attrs, 'office:date-value') ?? getXmlAttr(td.attrs, 'office:boolean-value');
        const pText = extractInlineOdfText(td.inner).trim();
        const value = pText || rawVal || '';

        // Avoid exploding trailing empty cells emitted by Calc (`number-columns-repeated="1024"`)
        if (!value && !formula && cRepRaw > 32) {
          continue;
        }
        const cell: OdsCell = { value, valueType, formula };
        for (let c = 0; c < cRep && rowCells.length < MAX_ODS_COLS; c++) {
          rowCells.push(cell);
        }
      }
      while (rowCells.length > 0 && !rowCells[rowCells.length - 1]!.value && !rowCells[rowCells.length - 1]!.formula) {
        rowCells.pop();
      }
      if (rowCells.length === 0) {
        if (rRepRaw > 32) continue;
      }
      for (let r = 0; r < rRep && rows.length < MAX_ODS_ROWS; r++) {
        rows.push(rowCells);
      }
      if (rows.length >= MAX_ODS_ROWS) {
        truncatedRepeats = true;
        break;
      }
    }
    if (truncatedRepeats) sawRepeatCap = true;
    sheets.push({ name, rows, truncatedRepeats });
  }

  if (sawFormulas) {
    warnings.push('ODS OpenFormula strings are preserved verbatim; live formula recalculation is not yet available offline.');
  }
  if (sawRepeatCap) {
    warnings.push(`Large repeated cell/row spans were capped (${MAX_ODS_ROWS} rows × ${MAX_ODS_COLS} cols) for memory safety.`);
  }
  if (/<table:data-pilot-table\b/i.test(bodyXml)) {
    warnings.push('ODS contains pivot tables (data pilot) not rendered in preview/PDF.');
  }
  if (/<draw:frame\b|<office:chart\b/i.test(bodyXml)) {
    warnings.push('ODS contains embedded charts or images omitted in simplified view.');
  }

  return {
    format: 'ods',
    metadata: parseOdfMetadata(entries, fallbackTitle),
    sheets,
    warnings,
    hasMacros,
    preservedExtraEntries: extras,
  };
}

export function exportOdsSheetToCsv(sheet: OdsSheet): string {
  return sheet.rows
    .map((r) =>
      r
        .map((c) => {
          const val = c.value;
          return /[",\r\n]/.test(val) ? `"${val.replace(/"/g, '""')}"` : val;
        })
        .join(',')
    )
    .join('\r\n');
}

export function extractOdsPlainText(wb: OdsWorkbook): string {
  return wb.sheets
    .map((s) => `[Sheet: ${s.name}]\n` + s.rows.map((r) => r.map((c) => c.value).join('\t')).join('\n'))
    .join('\n\n')
    .trimEnd();
}

export async function serializeOdsBytes(wb: OdsWorkbook): Promise<Uint8Array> {
  const tablesXml = wb.sheets
    .map((s) => {
      const rowsXml = s.rows
        .map((r) => {
          const cellsXml = r
            .map((c) => {
              const attrs: string[] = [];
              if (c.valueType) attrs.push(`office:value-type="${escapeXml(c.valueType)}"`);
              if (c.valueType === 'float' || c.valueType === 'currency' || c.valueType === 'percentage') {
                attrs.push(`office:value="${escapeXml(c.value)}"`);
              } else if (c.valueType === 'boolean') {
                attrs.push(`office:boolean-value="${escapeXml(c.value)}"`);
              }
              if (c.formula) attrs.push(`table:formula="${escapeXml(c.formula)}"`);
              const attrStr = attrs.length > 0 ? ` ${attrs.join(' ')}` : '';
              return `<table:table-cell${attrStr}><text:p>${escapeXml(c.value)}</text:p></table:table-cell>`;
            })
            .join('');
          return `<table:table-row>${cellsXml}</table:table-row>`;
        })
        .join('');
      return `<table:table table:name="${escapeXml(s.name)}">${rowsXml}</table:table>`;
    })
    .join('\n      ');

  const contentXml =
    `<?xml version="1.0" encoding="UTF-8"?>\n` +
    `<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" ` +
    `xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" ` +
    `xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" office:version="1.2">` +
    `<office:body><office:spreadsheet>\n      ${tablesXml}\n    </office:spreadsheet></office:body></office:document-content>`;

  const entries = new Map<string, Uint8Array | string>();
  for (const [k, v] of wb.preservedExtraEntries.entries()) {
    if (!isOdfMacroEntry(k)) entries.set(k, v);
  }
  entries.set('content.xml', contentXml);
  entries.set('meta.xml', buildMetaXml(wb.metadata));
  entries.set('META-INF/manifest.xml', buildManifestXml(ODF_MIME_TYPES.ods, ['content.xml', 'meta.xml']));
  return writeOdfZip(ODF_MIME_TYPES.ods, entries);
}

export async function exportOdsToPdf(
  wb: OdsWorkbook,
  options?: { width?: number; height?: number; margin?: number; title?: string }
): Promise<{ bytes: Uint8Array; pageCount: number }> {
  const width = options?.width ?? 792; // Landscape US Letter default
  const height = options?.height ?? 612;
  const margin = options?.margin ?? 36;
  const contentW = Math.max(120, width - margin * 2);

  const pdf = await PDFDocument.create();
  pdf.setTitle(options?.title || wb.metadata.title);
  pdf.setCreator('PdfCraft Offline ODF Exporter');
  const font = await pdf.embedFont(StandardFonts.Helvetica);
  const bold = await pdf.embedFont(StandardFonts.HelveticaBold);

  for (const sheet of wb.sheets) {
    let page = pdf.addPage([width, height]);
    let y = height - margin;
    page.drawText(sanitizeWinAnsi(sheet.name), { x: margin, y: y - 12, size: 12, font: bold, color: rgb(0.08, 0.1, 0.16) });
    y -= 24;

    const colCount = Math.max(1, Math.min(12, sheet.rows.reduce((m, r) => Math.max(m, r.length), 0) || 1));
    const colW = contentW / colCount;
    const rowH = 17;
    const fontSize = Math.max(6.5, Math.min(9, colW / 9));

    for (let r = 0; r < Math.min(sheet.rows.length, 2000); r++) {
      if (y - rowH < margin) {
        page = pdf.addPage([width, height]);
        y = height - margin;
      }
      if (r === 0) {
        page.drawRectangle({ x: margin, y: y - rowH, width: contentW, height: rowH, color: rgb(0.09, 0.16, 0.29) });
      } else if (r % 2 === 1) {
        page.drawRectangle({ x: margin, y: y - rowH, width: contentW, height: rowH, color: rgb(0.96, 0.97, 0.98) });
      }
      const row = sheet.rows[r] ?? [];
      for (let c = 0; c < colCount; c++) {
        const val = sanitizeWinAnsi(row[c]?.value ?? '');
        const maxChars = Math.max(4, Math.floor((colW - 6) / (fontSize * 0.56)));
        const clipped = val.length > maxChars ? `${val.slice(0, maxChars - 1)}…` : val;
        page.drawText(clipped, {
          x: margin + c * colW + 3,
          y: y - rowH + 5,
          size: fontSize,
          font: r === 0 ? bold : font,
          color: r === 0 ? rgb(1, 1, 1) : rgb(0.15, 0.18, 0.22),
        });
      }
      y -= rowH;
    }
  }

  if (pdf.getPageCount() === 0) pdf.addPage([width, height]);
  return { bytes: await pdf.save({ useObjectStreams: true }), pageCount: pdf.getPageCount() };
}

// ---------------------------------------------------------------------------
// ODP (OpenDocument Presentation)
// ---------------------------------------------------------------------------

export async function parseOdpBytes(bytes: Uint8Array, fallbackTitle = 'Presentation'): Promise<OdpPresentation> {
  const { entries } = await readOpcZip(bytes);
  assertUnencryptedOdfManifest(entries);
  const contentBytes = getEntryCaseInsensitive(entries, 'content.xml');
  if (!contentBytes) throw new Error('ODP archive is missing required content.xml.');
  const contentXml = decodeUtf8(contentBytes);
  const warnings: string[] = [];
  const { hasMacros, macroEntries, extras } = collectOdfMacrosAndExtras(
    entries,
    new Set(['mimetype', 'content.xml', 'meta.xml', 'META-INF/manifest.xml'])
  );
  if (hasMacros) {
    warnings.push(`Macros detected (${macroEntries.join(', ')}) — never executed and stripped on safe re-save.`);
  }

  const presXml = extractBalancedElements(contentXml, ['office:presentation'])[0]?.inner ?? contentXml;
  const slides: OdpSlide[] = [];

  for (const page of extractBalancedElements(presXml, ['draw:page'])) {
    const name = getXmlAttr(page.attrs, 'draw:name') ?? `Slide ${slides.length + 1}`;
    const notesBlock = extractBalancedElements(page.inner, ['presentation:notes'])[0]?.inner ?? '';
    const notes = extractInlineOdfText(notesBlock).replace(/\s+/g, ' ').trim();

    const texts: string[] = [];
    let title = '';
    for (const frame of extractBalancedElements(page.inner, ['draw:frame'])) {
      const cls = getXmlAttr(frame.attrs, 'presentation:class') ?? '';
      const txt = extractBalancedElements(frame.inner, ['text:p', 'text:h'])
        .map((p) => extractInlineOdfText(p.inner).trim())
        .filter(Boolean)
        .join('\n');
      if (!txt) continue;
      if (!title && (cls === 'title' || cls === 'subtitle' || texts.length === 0)) {
        title = txt.split('\n')[0]!;
      }
      texts.push(txt);
    }

    slides.push({ name, title: title || name, texts, notes });
  }

  if (/<anim:|<presentation:transition/i.test(presXml)) {
    warnings.push('ODP animations and slide transitions are omitted in static preview and PDF export.');
  }
  if (/<draw:image\b|<draw:plugin\b|<draw:object\b/i.test(presXml)) {
    warnings.push('ODP contains images, charts, or embedded media omitted in simplified text/PDF view.');
  }

  return {
    format: 'odp',
    metadata: parseOdfMetadata(entries, fallbackTitle),
    slides,
    warnings,
    hasMacros,
    preservedExtraEntries: extras,
  };
}

export function extractOdpPlainText(pres: OdpPresentation): string {
  return pres.slides
    .map((s, idx) => {
      const body = s.texts.join('\n');
      const notes = s.notes ? `\n[Notes]: ${s.notes}` : '';
      return `Slide ${idx + 1}: ${s.title}\n${body}${notes}`;
    })
    .join('\n\n')
    .trimEnd();
}

export async function serializeOdpBytes(pres: OdpPresentation): Promise<Uint8Array> {
  const slidesXml = pres.slides
    .map((s) => {
      const frames = s.texts
        .map((t, i) => {
          const cls = i === 0 ? ' presentation:class="title"' : '';
          const paras = t
            .split('\n')
            .map((line) => `<text:p>${escapeXml(line)}</text:p>`)
            .join('');
          return `<draw:frame${cls}><draw:text-box>${paras}</draw:text-box></draw:frame>`;
        })
        .join('');
      const notesXml = s.notes
        ? `<presentation:notes><draw:frame><draw:text-box><text:p>${escapeXml(s.notes)}</text:p></draw:text-box></draw:frame></presentation:notes>`
        : '';
      return `<draw:page draw:name="${escapeXml(s.name)}">${frames}${notesXml}</draw:page>`;
    })
    .join('\n      ');

  const contentXml =
    `<?xml version="1.0" encoding="UTF-8"?>\n` +
    `<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" ` +
    `xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" ` +
    `xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0" ` +
    `xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.2">` +
    `<office:body><office:presentation>\n      ${slidesXml}\n    </office:presentation></office:body></office:document-content>`;

  const entries = new Map<string, Uint8Array | string>();
  for (const [k, v] of pres.preservedExtraEntries.entries()) {
    if (!isOdfMacroEntry(k)) entries.set(k, v);
  }
  entries.set('content.xml', contentXml);
  entries.set('meta.xml', buildMetaXml(pres.metadata));
  entries.set('META-INF/manifest.xml', buildManifestXml(ODF_MIME_TYPES.odp, ['content.xml', 'meta.xml']));
  return writeOdfZip(ODF_MIME_TYPES.odp, entries);
}

export async function exportOdpToPdf(
  pres: OdpPresentation,
  options?: { width?: number; height?: number; margin?: number; title?: string }
): Promise<{ bytes: Uint8Array; pageCount: number }> {
  const width = options?.width ?? 792;
  const height = options?.height ?? 445.5; // 16:9 widescreen slide card
  const margin = options?.margin ?? 44;
  const contentW = Math.max(120, width - margin * 2);

  const pdf = await PDFDocument.create();
  pdf.setTitle(options?.title || pres.metadata.title);
  pdf.setCreator('PdfCraft Offline ODF Exporter');
  const regular = await pdf.embedFont(StandardFonts.Helvetica);
  const bold = await pdf.embedFont(StandardFonts.HelveticaBold);

  for (let i = 0; i < pres.slides.length; i++) {
    const slide = pres.slides[i]!;
    const page = pdf.addPage([width, height]);
    page.drawRectangle({ x: 0, y: 0, width, height, color: rgb(0.985, 0.988, 0.995) });
    page.drawRectangle({ x: 0, y: height - 6, width, height: 6, color: rgb(0.82, 0.19, 0.22) });

    let y = height - margin;
    page.drawText(sanitizeWinAnsi(slide.title), {
      x: margin,
      y: y - 18,
      size: 18,
      font: bold,
      color: rgb(0.08, 0.1, 0.16),
    });
    y -= 34;

    for (const block of slide.texts.slice(1)) {
      for (const seg of block.split('\n')) {
        const safe = sanitizeWinAnsi(seg);
        const words = safe.split(/\s+/).filter(Boolean);
        let cur = '';
        for (const w of words) {
          const cand = cur ? `${cur} ${w}` : w;
          if (regular.widthOfTextAtSize(cand, 12) <= contentW) {
            cur = cand;
          } else {
            if (y - 16 < margin + 20) break;
            page.drawText(cur, { x: margin, y: y - 12, size: 12, font: regular, color: rgb(0.18, 0.2, 0.25) });
            y -= 17;
            cur = w;
          }
        }
        if (cur && y - 16 >= margin + 20) {
          page.drawText(cur, { x: margin, y: y - 12, size: 12, font: regular, color: rgb(0.18, 0.2, 0.25) });
          y -= 17;
        }
      }
      y -= 6;
    }

    page.drawText(`Slide ${i + 1} of ${pres.slides.length}`, {
      x: width - margin - 72,
      y: 18,
      size: 8.5,
      font: regular,
      color: rgb(0.45, 0.48, 0.55),
    });
  }

  if (pdf.getPageCount() === 0) pdf.addPage([width, height]);
  return { bytes: await pdf.save({ useObjectStreams: true }), pageCount: pdf.getPageCount() };
}
