/**
 * Clean-room EPUB 2.0/3.x reader, prototype serializer, and PDF exporter (PC-018).
 *
 * Reuses hardened `src/docx/opcZip.ts` for ZIP safety (zip-bomb, CRC-32, traversal).
 * Security invariants:
 * - Strictly rejects `<!ENTITY>`, DTD internal subsets `[`, and `SYSTEM`/`PUBLIC` external DTDs.
 * - Allows strictly bare `<!DOCTYPE html>` in XHTML chapter documents (common in real EPUB 3).
 * - Detects DRM-encrypted content chapters in `META-INF/encryption.xml` while allowing
 *   benign font obfuscation (`idpf-font` / `adobe-font`).
 * - Strips `<script>`, `<style>`, `<iframe>`, and active embeds; never fetches remote resources.
 */

import { PDFDocument, StandardFonts, rgb } from 'pdf-lib';
import {
  crc32,
  decodeUtf8,
  encodeUtf8,
  escapeXml,
  getXmlAttr,
  readOpcZip,
  unescapeXml,
  validateOpcEntryPath,
} from '../docx/opcZip.ts';

export const EPUB_MIME_TYPE = 'application/epub+zip';

export interface EpubMetadata {
  readonly title: string;
  readonly creator?: string;
  readonly language?: string;
  readonly identifier?: string;
}

export interface EpubChapter {
  readonly id: string;
  readonly href: string;
  readonly title: string;
  readonly text: string;
}

export interface EpubDocument {
  readonly format: 'epub';
  readonly metadata: EpubMetadata;
  readonly chapters: readonly EpubChapter[];
  readonly warnings: readonly string[];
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

function assertSafeEpubXml(xml: string, partName: string): void {
  if (/<!\s*ENTITY\b/i.test(xml)) {
    throw new Error(`Blocked EPUB part "${partName}" containing forbidden <!ENTITY> declaration (XXE protection).`);
  }
  if (/<!\s*DOCTYPE\b[^>]*(?:\[|\bSYSTEM\b|\bPUBLIC\b)/i.test(xml)) {
    throw new Error(`Blocked EPUB part "${partName}" containing external or internal-subset <!DOCTYPE> (XXE protection).`);
  }
}

function resolveArchiveRelativePath(baseDir: string, href: string): string {
  const cleanHref = href.split('#')[0]!.split('?')[0]!;
  let decoded = cleanHref;
  try {
    decoded = decodeURIComponent(cleanHref);
  } catch {
    // keep raw
  }
  const combined = baseDir ? `${baseDir}/${decoded}` : decoded;
  const parts = combined.split('/');
  const resolved: string[] = [];
  for (const seg of parts) {
    if (!seg || seg === '.') continue;
    if (seg === '..') {
      if (resolved.length === 0) {
        throw new Error(`EPUB manifest path escapes archive root: "${href}".`);
      }
      resolved.pop();
    } else {
      resolved.push(seg);
    }
  }
  return resolved.join('/');
}

function stripXhtmlToText(xhtml: string): { title: string; text: string; strippedActive: number } {
  let strippedActive = 0;
  const countAndStrip = (src: string, re: RegExp): string =>
    src.replace(re, () => {
      strippedActive++;
      return '\n';
    });

  const titleMatch = /<title[^>]*>([\s\S]*?)<\/title>/i.exec(xhtml);
  const hMatch = /<h[1-3][^>]*>([\s\S]*?)<\/h[1-3]>/i.exec(xhtml);
  const title = unescapeXml((titleMatch?.[1] ?? hMatch?.[1] ?? '').replace(/<[^>]+>/g, '').replace(/\s+/g, ' ').trim());

  let clean = xhtml;
  clean = clean.replace(/<head[\s\S]*?<\/head>/gi, '\n');
  clean = countAndStrip(clean, /<script[\s\S]*?<\/script>/gi);
  clean = countAndStrip(clean, /<style[\s\S]*?<\/style>/gi);
  clean = countAndStrip(clean, /<(iframe|object|embed|svg|canvas|video|audio)[\s\S]*?<\/\1>/gi);
  clean = clean.replace(/<br\s*\/?>/gi, '\n');
  clean = clean.replace(/<\/(p|div|h[1-6]|li|blockquote|section|article|tr)>/gi, '\n');
  clean = clean.replace(/<li[^>]*>/gi, '\n• ');
  clean = clean.replace(/<[^>]+>/g, '');

  const lines = unescapeXml(clean)
    .split('\n')
    .map((l) => l.replace(/\s+/g, ' ').trim())
    .filter(Boolean);

  return { title, text: lines.join('\n'), strippedActive };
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

function assertNoContentDrm(entries: Map<string, Uint8Array>): string[] {
  const warnings: string[] = [];
  const encBytes = getEntryCaseInsensitive(entries, 'META-INF/encryption.xml');
  if (!encBytes) return warnings;
  const encXml = decodeUtf8(encBytes);
  const blocks = encXml.match(/<(?:enc:)?EncryptedData\b[\s\S]*?<\/(?:enc:)?EncryptedData>/gi) ?? [];
  for (const blk of blocks) {
    const uriMatch = /CipherReference\b[^>]*URI=["']([^"']+)["']/i.exec(blk);
    const uri = uriMatch?.[1] ?? '';
    const isFontObfuscation =
      /idpf\.org\/2008\/embedding|ns\.adobe\.com\/pdf\/enc#RC/i.test(blk) ||
      /\.(ttf|otf|woff2?)$/i.test(uri);
    if (!isFontObfuscation) {
      throw new Error(`This EPUB appears to be DRM-encrypted (${uri || 'content payload'}) and cannot be read offline.`);
    }
    warnings.push(`Obfuscated embedded font detected (${uri || 'font'}); font obfuscation is ignored for text/PDF export.`);
  }
  return warnings;
}

export function sniffEpubFromEntries(entryNames: readonly string[], rawBytes: Uint8Array): boolean {
  if (rawBytes.length >= 46 && rawBytes[0] === 0x50 && rawBytes[1] === 0x4b && rawBytes[2] === 0x03 && rawBytes[3] === 0x04) {
    const method = rawBytes[8]! | (rawBytes[9]! << 8);
    const compSize =
      (rawBytes[18]! | (rawBytes[19]! << 8) | (rawBytes[20]! << 16) | (rawBytes[21]! << 24)) >>> 0;
    const nameLen = rawBytes[26]! | (rawBytes[27]! << 8);
    const extraLen = rawBytes[28]! | (rawBytes[29]! << 8);
    const nameEnd = 30 + nameLen;
    if (nameEnd <= rawBytes.length && nameEnd + extraLen + compSize <= rawBytes.length && compSize <= 64) {
      const name = decodeUtf8(rawBytes.subarray(30, nameEnd));
      if (name === 'mimetype' && method === 0) {
        const mime = decodeUtf8(rawBytes.subarray(nameEnd + extraLen, nameEnd + extraLen + compSize)).trim();
        if (mime === EPUB_MIME_TYPE) return true;
      }
    }
  }
  return entryNames.includes('META-INF/container.xml') && entryNames.some((n) => n.toLowerCase().endsWith('.opf'));
}

export async function parseEpubBytes(bytes: Uint8Array, fallbackTitle = 'Book'): Promise<EpubDocument> {
  const { entries } = await readOpcZip(bytes);
  const warnings = assertNoContentDrm(entries);

  const containerBytes = getEntryCaseInsensitive(entries, 'META-INF/container.xml');
  if (!containerBytes) {
    throw new Error('EPUB archive is missing META-INF/container.xml.');
  }
  const containerXml = decodeUtf8(containerBytes);
  const rootFileMatch = /<rootfile\b([^>]*?)\/?>/i.exec(containerXml);
  const opfPath = rootFileMatch ? getXmlAttr(rootFileMatch[1]!, 'full-path') : undefined;
  if (!opfPath) {
    throw new Error('EPUB container.xml does not specify a rootfile OPF package.');
  }

  const normalizedOpf = validateOpcEntryPath(opfPath);
  const opfBytes = getEntryCaseInsensitive(entries, normalizedOpf);
  if (!opfBytes) {
    throw new Error(`EPUB OPF package "${normalizedOpf}" is missing from the archive.`);
  }
  const opfXml = decodeUtf8(opfBytes);
  assertSafeEpubXml(opfXml, normalizedOpf);

  const slash = normalizedOpf.lastIndexOf('/');
  const opfDir = slash >= 0 ? normalizedOpf.slice(0, slash) : '';

  const titleMatch = /<dc:title[^>]*>([\s\S]*?)<\/dc:title>/i.exec(opfXml);
  const creatorMatch = /<dc:creator[^>]*>([\s\S]*?)<\/dc:creator>/i.exec(opfXml);
  const langMatch = /<dc:language[^>]*>([\s\S]*?)<\/dc:language>/i.exec(opfXml);
  const idMatch = /<dc:identifier[^>]*>([\s\S]*?)<\/dc:identifier>/i.exec(opfXml);

  const metadata: EpubMetadata = {
    title: titleMatch ? unescapeXml(titleMatch[1]!.replace(/<[^>]+>/g, '').trim()) || fallbackTitle : fallbackTitle,
    creator: creatorMatch ? unescapeXml(creatorMatch[1]!.replace(/<[^>]+>/g, '').trim()) : undefined,
    language: langMatch ? unescapeXml(langMatch[1]!.trim()) : undefined,
    identifier: idMatch ? unescapeXml(idMatch[1]!.trim()) : undefined,
  };

  // Parse manifest id -> href
  const manifest = new Map<string, { href: string; mediaType: string }>();
  for (const m of opfXml.matchAll(/<item\b([^>]*?)\/?>/gi)) {
    const id = getXmlAttr(m[1]!, 'id');
    const href = getXmlAttr(m[1]!, 'href');
    const mediaType = getXmlAttr(m[1]!, 'media-type') ?? '';
    if (id && href) manifest.set(id, { href, mediaType });
  }

  // Follow spine reading order
  const spineIds: string[] = [];
  for (const m of opfXml.matchAll(/<itemref\b([^>]*?)\/?>/gi)) {
    const idref = getXmlAttr(m[1]!, 'idref');
    if (idref) spineIds.push(idref);
  }

  const chapters: EpubChapter[] = [];
  let totalStripped = 0;

  for (const id of spineIds) {
    const item = manifest.get(id);
    if (!item) continue;
    let resolved: string;
    try {
      resolved = resolveArchiveRelativePath(opfDir, item.href);
    } catch {
      warnings.push(`Skipped unsafe chapter path "${item.href}".`);
      continue;
    }
    const chBytes = getEntryCaseInsensitive(entries, resolved);
    if (!chBytes) {
      warnings.push(`Missing spine chapter "${resolved}".`);
      continue;
    }
    const xhtml = decodeUtf8(chBytes);
    assertSafeEpubXml(xhtml, resolved);
    const { title, text, strippedActive } = stripXhtmlToText(xhtml);
    totalStripped += strippedActive;
    chapters.push({
      id,
      href: resolved,
      title: title || `Chapter ${chapters.length + 1}`,
      text,
    });
  }

  if (totalStripped > 0) {
    warnings.push(`Stripped ${totalStripped} script/style/active element(s) from EPUB chapters for offline safety.`);
  }
  if (chapters.length === 0) {
    warnings.push('No readable XHTML chapters found in EPUB spine.');
  }

  return { format: 'epub', metadata, chapters, warnings };
}

export function extractEpubPlainText(doc: EpubDocument): string {
  return doc.chapters
    .map((c) => `${c.title}\n${c.text}`)
    .join('\n\n')
    .trimEnd();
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
 * Prototype EPUB 3 writer storing `mimetype` uncompressed first per OCF spec.
 */
export async function serializeEpubBytes(doc: EpubDocument): Promise<Uint8Array> {
  const items: Array<[string, Uint8Array, boolean]> = [['mimetype', encodeUtf8(EPUB_MIME_TYPE), false]];

  const containerXml =
    `<?xml version="1.0" encoding="UTF-8"?>\n` +
    `<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">` +
    `<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>` +
    `</container>`;
  items.push(['META-INF/container.xml', encodeUtf8(containerXml), true]);

  const manifestItems = doc.chapters
    .map((_, idx) => `<item id="ch${idx + 1}" href="ch${idx + 1}.xhtml" media-type="application/xhtml+xml"/>`)
    .join('\n    ');
  const spineItems = doc.chapters
    .map((_, idx) => `<itemref idref="ch${idx + 1}"/>`)
    .join('\n    ');

  const opfXml =
    `<?xml version="1.0" encoding="UTF-8"?>\n` +
    `<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">\n` +
    `  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">\n` +
    `    <dc:identifier id="uid">${escapeXml(doc.metadata.identifier ?? 'urn:pdfcraft:epub')}</dc:identifier>\n` +
    `    <dc:title>${escapeXml(doc.metadata.title)}</dc:title>\n` +
    `    <dc:language>${escapeXml(doc.metadata.language ?? 'en')}</dc:language>\n` +
    (doc.metadata.creator ? `    <dc:creator>${escapeXml(doc.metadata.creator)}</dc:creator>\n` : '') +
    `  </metadata>\n  <manifest>\n    ${manifestItems}\n  </manifest>\n  <spine>\n    ${spineItems}\n  </spine>\n</package>`;
  items.push(['OEBPS/content.opf', encodeUtf8(opfXml), true]);

  doc.chapters.forEach((ch, idx) => {
    const paras = ch.text
      .split('\n')
      .map((line) => `<p>${escapeXml(line)}</p>`)
      .join('\n');
    const xhtml =
      `<?xml version="1.0" encoding="UTF-8"?>\n` +
      `<!DOCTYPE html>\n` +
      `<html xmlns="http://www.w3.org/1999/xhtml"><head><title>${escapeXml(ch.title)}</title></head>` +
      `<body><h1>${escapeXml(ch.title)}</h1>\n${paras}\n</body></html>`;
    items.push([`OEBPS/ch${idx + 1}.xhtml`, encodeUtf8(xhtml), true]);
  });

  const localParts: Uint8Array[] = [];
  const centralParts: Uint8Array[] = [];
  let offset = 0;

  for (const [rawName, plain, allowCompress] of items) {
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
    lv.setUint16(12, 0x5421, true);
    lv.setUint32(14, checksum, true);
    lv.setUint32(18, payload.length, true);
    lv.setUint32(22, plain.length, true);
    lv.setUint16(26, nameBytes.length, true);
    lfh.set(nameBytes, 30);
    localParts.push(lfh, payload);

    const cdh = new Uint8Array(46 + nameBytes.length);
    const cv = new DataView(cdh.buffer);
    cv.setUint32(0, 0x02014b50, true);
    cv.setUint16(4, 20, true);
    cv.setUint16(6, 20, true);
    cv.setUint16(8, 0x0800, true);
    cv.setUint16(10, method, true);
    cv.setUint16(12, 0x5421, true);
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
  ev.setUint16(8, items.length, true);
  ev.setUint16(10, items.length, true);
  ev.setUint32(12, centralSize, true);
  ev.setUint32(16, offset, true);
  return concatChunks([...localParts, ...centralParts, eocd], offset + centralSize + eocd.length);
}

export async function exportEpubToPdf(
  doc: EpubDocument,
  options?: { width?: number; height?: number; margin?: number; title?: string }
): Promise<{ bytes: Uint8Array; pageCount: number }> {
  const width = options?.width ?? 612;
  const height = options?.height ?? 792;
  const margin = options?.margin ?? 52;
  const contentW = Math.max(80, width - margin * 2);

  const pdf = await PDFDocument.create();
  pdf.setTitle(options?.title || doc.metadata.title);
  if (doc.metadata.creator) pdf.setAuthor(doc.metadata.creator);
  pdf.setCreator('PdfCraft Offline EPUB Exporter');

  const body = await pdf.embedFont(StandardFonts.Helvetica);
  const bold = await pdf.embedFont(StandardFonts.HelveticaBold);

  for (const ch of doc.chapters) {
    let page = pdf.addPage([width, height]);
    let y = height - margin;
    page.drawText(sanitizeWinAnsi(ch.title), { x: margin, y: y - 15, size: 15, font: bold, color: rgb(0.08, 0.1, 0.16) });
    y -= 28;

    for (const para of ch.text.split('\n')) {
      const safe = sanitizeWinAnsi(para);
      if (!safe.trim()) {
        y -= 8;
        continue;
      }
      const words = safe.split(/\s+/).filter(Boolean);
      let cur = '';
      for (const w of words) {
        const cand = cur ? `${cur} ${w}` : w;
        if (body.widthOfTextAtSize(cand, 10.5) <= contentW) {
          cur = cand;
        } else {
          if (y - 14.5 < margin) {
            page = pdf.addPage([width, height]);
            y = height - margin;
          }
          page.drawText(cur, { x: margin, y: y - 10.5, size: 10.5, font: body, color: rgb(0.16, 0.18, 0.22) });
          y -= 14.5;
          cur = w;
        }
      }
      if (cur) {
        if (y - 14.5 < margin) {
          page = pdf.addPage([width, height]);
          y = height - margin;
        }
        page.drawText(cur, { x: margin, y: y - 10.5, size: 10.5, font: body, color: rgb(0.16, 0.18, 0.22) });
        y -= 14.5;
      }
      y -= 4;
    }
  }

  if (pdf.getPageCount() === 0) pdf.addPage([width, height]);
  return { bytes: await pdf.save({ useObjectStreams: true }), pageCount: pdf.getPageCount() };
}
