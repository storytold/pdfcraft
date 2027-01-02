/**
 * Pure TypeScript OPC/ZIP + safe XML utility for native offline DOCX editing (PC-013).
 *
 * Uses only standard Web APIs (`CompressionStream` / `DecompressionStream` with `deflate-raw`),
 * so it runs identically in Chromium/Safari/Firefox, Bun, and Node 20+ with zero npm dependencies.
 *
 * Security invariants:
 * - Bounded entry count, per-entry uncompressed size, total uncompressed size, and compression ratio
 * - Streaming inflate budget enforcement (aborts decompression immediately on overrun)
 * - Path traversal rejection (`..`, leading `/`, `\`, drive letters, NUL bytes)
 * - CRC-32 validation on every inflated entry
 * - DTD / ENTITY / XXE rejection on XML parts
 * - Macro payload detection (`vbaProject.bin`, `vbaData.xml`) & stripping on safe re-save
 * - External relationship detection (`TargetMode="External"`)
 */

export interface OpcZipLimits {
  maxEntries: number;
  maxEntryBytes: number;
  maxTotalBytes: number;
  maxCompressionRatio: number;
}

export const DEFAULT_OPC_LIMITS: OpcZipLimits = {
  maxEntries: 600,
  maxEntryBytes: 24 * 1024 * 1024, // 24 MiB
  maxTotalBytes: 96 * 1024 * 1024, // 96 MiB
  maxCompressionRatio: 120,
};

export interface OpcSecurityReport {
  hasMacros: boolean;
  macroEntries: string[];
  hasExternalRelationships: boolean;
  externalTargets: string[];
  entryCount: number;
}

export class DocxEngineError extends Error {
  constructor(
    public readonly code:
      | 'INVALID_ZIP'
      | 'ZIP_BOMB'
      | 'PATH_TRAVERSAL'
      | 'CRC_MISMATCH'
      | 'UNSUPPORTED_METHOD'
      | 'ENCRYPTED_OOXML'
      | 'XXE_DETECTED'
      | 'MISSING_PART'
      | 'MALFORMED_XML',
    message: string
  ) {
    super(message);
    this.name = 'DocxEngineError';
  }
}

const CRC32_TABLE = new Uint32Array(256);
for (let i = 0; i < 256; i++) {
  let c = i;
  for (let k = 0; k < 8; k++) {
    c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  }
  CRC32_TABLE[i] = c >>> 0;
}

export function crc32(data: Uint8Array): number {
  let crc = 0xffffffff;
  for (let i = 0; i < data.length; i++) {
    crc = CRC32_TABLE[(crc ^ data[i]!) & 0xff]! ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

export function validateOpcEntryPath(name: string): string {
  if (!name || name.includes('\0') || name.includes('\\') || name.startsWith('/')) {
    throw new DocxEngineError('PATH_TRAVERSAL', `Rejected unsafe archive path: "${name}"`);
  }
  if (/^[a-zA-Z]:/.test(name)) {
    throw new DocxEngineError('PATH_TRAVERSAL', `Rejected drive-qualified archive path: "${name}"`);
  }
  if (name.split('/').some((seg) => seg === '..')) {
    throw new DocxEngineError('PATH_TRAVERSAL', `Rejected path traversal entry: "${name}"`);
  }
  return name;
}

export function isMacroPart(name: string): boolean {
  const lower = name.toLowerCase();
  return (
    lower.endsWith('vbaproject.bin') ||
    lower.endsWith('vbadata.xml') ||
    lower.includes('/macros/') ||
    (lower.endsWith('.bin') && lower.includes('vba'))
  );
}

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder('utf-8', { fatal: false });

export function encodeUtf8(str: string): Uint8Array {
  return textEncoder.encode(str);
}

export function decodeUtf8(bytes: Uint8Array): string {
  return textDecoder.decode(bytes);
}

function concatChunks(chunks: Uint8Array[], total: number): Uint8Array {
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

async function deflateRawBounded(data: Uint8Array): Promise<Uint8Array | null> {
  if (typeof CompressionStream === 'undefined') return null;
  try {
    const cs = new CompressionStream('deflate-raw');
    const writer = cs.writable.getWriter();
    const copy = new Uint8Array(data.byteLength);
    copy.set(data);
    const writePromise = writer.write(copy).then(() => writer.close());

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
    await writePromise;
    return concatChunks(chunks, total);
  } catch {
    return null;
  }
}

async function inflateRawBounded(
  compressed: Uint8Array,
  maxBytes: number,
  entryName: string
): Promise<Uint8Array> {
  if (typeof DecompressionStream === 'undefined') {
    throw new DocxEngineError(
      'UNSUPPORTED_METHOD',
      `Runtime lacks DecompressionStream('deflate-raw') required to open "${entryName}".`
    );
  }
  const ds = new DecompressionStream('deflate-raw');
  const writer = ds.writable.getWriter();
  const copy = new Uint8Array(compressed.byteLength);
  copy.set(compressed);
  const writePromise = writer
    .write(copy)
    .then(() => writer.close())
    .catch(() => {
      // Errors surface on reader side as well; handled cleanly below.
    });

  const reader = ds.readable.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      if (value) {
        total += value.byteLength;
        if (total > maxBytes) {
          await reader.cancel().catch(() => {});
          throw new DocxEngineError(
            'ZIP_BOMB',
            `Inflating "${entryName}" exceeded safety limit of ${maxBytes} bytes.`
          );
        }
        chunks.push(value);
      }
    }
  } catch (err) {
    if (err instanceof DocxEngineError) throw err;
    throw new DocxEngineError(
      'INVALID_ZIP',
      `Corrupt deflated payload in "${entryName}": ${err instanceof Error ? err.message : String(err)}`
    );
  } finally {
    await writePromise;
  }
  return concatChunks(chunks, total);
}

export async function writeOpcZip(
  entries: Map<string, Uint8Array | string>,
  compress = true
): Promise<Uint8Array> {
  const localParts: Uint8Array[] = [];
  const centralParts: Uint8Array[] = [];
  let offset = 0;
  let entryCount = 0;

  for (const [rawName, rawVal] of entries.entries()) {
    const name = validateOpcEntryPath(rawName);
    const nameBytes = encodeUtf8(name);
    const plain = typeof rawVal === 'string' ? encodeUtf8(rawVal) : rawVal;
    const checksum = crc32(plain);

    let method = 0;
    let payload: Uint8Array = plain;
    if (compress && plain.length > 64) {
      const deflated = await deflateRawBounded(plain);
      if (deflated && deflated.length < plain.length) {
        method = 8;
        payload = deflated;
      }
    }

    const lfh = new Uint8Array(30 + nameBytes.length);
    const lv = new DataView(lfh.buffer);
    lv.setUint32(0, 0x04034b50, true);
    lv.setUint16(4, 20, true);
    lv.setUint16(6, 0x0800, true); // UTF-8
    lv.setUint16(8, method, true);
    lv.setUint16(10, 0, true);
    lv.setUint16(12, 0x5421, true); // deterministic DOS date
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
    cv.setUint16(30, 0, true);
    cv.setUint16(32, 0, true);
    cv.setUint16(34, 0, true);
    cv.setUint16(36, 0, true);
    cv.setUint32(38, 0, true);
    cv.setUint32(42, offset, true);
    cdh.set(nameBytes, 46);
    centralParts.push(cdh);

    offset += lfh.length + payload.length;
    entryCount += 1;
  }

  const centralSize = centralParts.reduce((acc, p) => acc + p.length, 0);
  const eocd = new Uint8Array(22);
  const ev = new DataView(eocd.buffer);
  ev.setUint32(0, 0x06054b50, true);
  ev.setUint16(4, 0, true);
  ev.setUint16(6, 0, true);
  ev.setUint16(8, entryCount, true);
  ev.setUint16(10, entryCount, true);
  ev.setUint32(12, centralSize, true);
  ev.setUint32(16, offset, true);
  ev.setUint16(20, 0, true);

  return concatChunks([...localParts, ...centralParts, eocd], offset + centralSize + eocd.length);
}

export interface ReadOpcZipResult {
  entries: Map<string, Uint8Array>;
  security: OpcSecurityReport;
}

export async function readOpcZip(
  bytes: Uint8Array,
  limits: OpcZipLimits = DEFAULT_OPC_LIMITS
): Promise<ReadOpcZipResult> {
  // Detect OLE2 encrypted OOXML container signature before ZIP checks
  if (
    bytes.length >= 8 &&
    bytes[0] === 0xd0 &&
    bytes[1] === 0xcf &&
    bytes[2] === 0x11 &&
    bytes[3] === 0xe0
  ) {
    throw new DocxEngineError(
      'ENCRYPTED_OOXML',
      'This Word file uses legacy OLE/encrypted packaging, which is not yet supported offline.'
    );
  }

  if (bytes.length < 22) {
    throw new DocxEngineError('INVALID_ZIP', 'File is too small to be a valid DOCX archive.');
  }

  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const minPos = Math.max(0, bytes.length - 65557);
  let eocdPos = -1;
  for (let i = bytes.length - 22; i >= minPos; i--) {
    if (view.getUint32(i, true) === 0x06054b50) {
      eocdPos = i;
      break;
    }
  }
  if (eocdPos < 0) {
    throw new DocxEngineError('INVALID_ZIP', 'Missing ZIP End-of-Central-Directory record.');
  }

  const totalEntries = view.getUint16(eocdPos + 10, true);
  const centralSize = view.getUint32(eocdPos + 12, true);
  const centralOffset = view.getUint32(eocdPos + 16, true);

  if (totalEntries > limits.maxEntries) {
    throw new DocxEngineError(
      'ZIP_BOMB',
      `Archive contains ${totalEntries} entries (limit: ${limits.maxEntries}).`
    );
  }
  if (centralOffset + centralSize > bytes.length) {
    throw new DocxEngineError('INVALID_ZIP', 'Central directory extends past end of file.');
  }

  const entries = new Map<string, Uint8Array>();
  const macroEntries: string[] = [];
  const externalTargets: string[] = [];
  let pos = centralOffset;
  let totalUncompressed = 0;

  for (let i = 0; i < totalEntries; i++) {
    if (pos + 46 > bytes.length || view.getUint32(pos, true) !== 0x02014b50) {
      throw new DocxEngineError('INVALID_ZIP', `Corrupt central directory entry #${i}.`);
    }
    const flags = view.getUint16(pos + 8, true);
    if ((flags & 0x0001) !== 0) {
      throw new DocxEngineError(
        'ENCRYPTED_OOXML',
        'Encrypted ZIP entries inside this DOCX file are not supported.'
      );
    }
    const method = view.getUint16(pos + 10, true);
    const expectedCrc = view.getUint32(pos + 16, true);
    const compSize = view.getUint32(pos + 20, true);
    const uncompSize = view.getUint32(pos + 24, true);
    const nameLen = view.getUint16(pos + 28, true);
    const extraLen = view.getUint16(pos + 30, true);
    const commentLen = view.getUint16(pos + 32, true);
    const localOffset = view.getUint32(pos + 42, true);

    if (pos + 46 + nameLen + extraLen + commentLen > bytes.length) {
      throw new DocxEngineError('INVALID_ZIP', `Truncated central directory entry #${i}.`);
    }
    const rawName = decodeUtf8(bytes.subarray(pos + 46, pos + 46 + nameLen));
    const name = validateOpcEntryPath(rawName);
    pos += 46 + nameLen + extraLen + commentLen;

    // Skip directory entries safely
    if (name.endsWith('/')) continue;

    if (uncompSize > limits.maxEntryBytes) {
      throw new DocxEngineError(
        'ZIP_BOMB',
        `Entry "${name}" exceeds per-entry uncompressed size limit.`
      );
    }
    const declaredRatio = compSize > 0 ? uncompSize / compSize : uncompSize;
    if (uncompSize > 1024 && declaredRatio > limits.maxCompressionRatio) {
      throw new DocxEngineError(
        'ZIP_BOMB',
        `Entry "${name}" compression ratio (${declaredRatio.toFixed(1)}x) exceeds safety limit.`
      );
    }
    if (totalUncompressed + uncompSize > limits.maxTotalBytes) {
      throw new DocxEngineError('ZIP_BOMB', 'Archive exceeds total uncompressed size limit.');
    }

    if (localOffset + 30 > bytes.length || view.getUint32(localOffset, true) !== 0x04034b50) {
      throw new DocxEngineError('INVALID_ZIP', `Invalid local header for "${name}".`);
    }
    const lNameLen = view.getUint16(localOffset + 26, true);
    const lExtraLen = view.getUint16(localOffset + 28, true);
    const dataStart = localOffset + 30 + lNameLen + lExtraLen;
    if (dataStart + compSize > bytes.length) {
      throw new DocxEngineError('INVALID_ZIP', `Truncated payload for "${name}".`);
    }
    const compData = bytes.subarray(dataStart, dataStart + compSize);

    let data: Uint8Array;
    if (method === 0) {
      data = compData.slice();
    } else if (method === 8) {
      const budget = Math.min(limits.maxEntryBytes, limits.maxTotalBytes - totalUncompressed);
      data = await inflateRawBounded(compData, budget, name);
    } else {
      throw new DocxEngineError('UNSUPPORTED_METHOD', `Unsupported ZIP method ${method} in "${name}".`);
    }

    const actualRatio = compSize > 0 ? data.length / compSize : data.length;
    if (data.length > 1024 && actualRatio > limits.maxCompressionRatio) {
      throw new DocxEngineError(
        'ZIP_BOMB',
        `Inflated entry "${name}" exceeded compression ratio limit (${actualRatio.toFixed(1)}x).`
      );
    }

    if (crc32(data) !== expectedCrc) {
      throw new DocxEngineError('CRC_MISMATCH', `Integrity check (CRC-32) failed for "${name}".`);
    }

    totalUncompressed += data.length;
    if (totalUncompressed > limits.maxTotalBytes) {
      throw new DocxEngineError('ZIP_BOMB', 'Total inflated size exceeded safety limit.');
    }

    if (isMacroPart(name)) {
      macroEntries.push(name);
    }
    const lowerName = name.toLowerCase();
    if (lowerName.endsWith('.xml') || lowerName.endsWith('.rels')) {
      const xml = decodeUtf8(data);
      assertSafeXml(xml, name);
      if (lowerName.endsWith('.rels')) {
        const relTagRegex = /<Relationship\b([^>]*?)\/?>/gi;
        let m: RegExpExecArray | null;
        while ((m = relTagRegex.exec(xml)) !== null) {
          const attrs = m[1] ?? '';
          if (/TargetMode\s*=\s*(?:"External"|'External')/i.test(attrs)) {
            const targetMatch = /Target\s*=\s*(?:"([^"]+)"|'([^']+)')/i.exec(attrs);
            const rawTarget = targetMatch?.[1] ?? targetMatch?.[2];
            if (rawTarget) {
              externalTargets.push(unescapeXml(rawTarget));
            }
          }
        }
      }
    }

    entries.set(name, data);
  }

  return {
    entries,
    security: {
      hasMacros: macroEntries.length > 0,
      macroEntries,
      hasExternalRelationships: externalTargets.length > 0,
      externalTargets,
      entryCount: entries.size,
    },
  };
}

export function assertSafeXml(xml: string, partName: string): void {
  if (/<!\s*(DOCTYPE|ENTITY)\b/i.test(xml)) {
    throw new DocxEngineError(
      'XXE_DETECTED',
      `Blocked XML part "${partName}" containing forbidden DTD/ENTITY declaration.`
    );
  }
}

export function escapeXml(text: string): string {
  return text
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&apos;');
}

export function unescapeXml(text: string): string {
  return text
    .replace(/&#x([0-9a-fA-F]+);/g, (_, hex: string) => {
      const cp = parseInt(hex, 16);
      return Number.isFinite(cp) && cp >= 0 && cp <= 0x10ffff ? String.fromCodePoint(cp) : '';
    })
    .replace(/&#(\d+);/g, (_, dec: string) => {
      const cp = parseInt(dec, 10);
      return Number.isFinite(cp) && cp >= 0 && cp <= 0x10ffff ? String.fromCodePoint(cp) : '';
    })
    .replaceAll('&lt;', '<')
    .replaceAll('&gt;', '>')
    .replaceAll('&quot;', '"')
    .replaceAll('&apos;', "'")
    .replaceAll('&amp;', '&');
}

export function stripMacroParts(entries: Map<string, Uint8Array>): Map<string, Uint8Array> {
  const cleaned = new Map<string, Uint8Array>();
  for (const [k, v] of entries.entries()) {
    if (!isMacroPart(k)) cleaned.set(k, v);
  }
  return cleaned;
}

/**
 * Extract balanced top-level XML elements matching any tag name in `tagNames` inside `xml`.
 * Correctly handles nested same-named elements (e.g., nested `<w:tbl>` or `<w:p>` inside `<w:tc>`).
 */
export function extractBalancedElements(
  xml: string,
  tagNames: readonly string[]
): Array<{ tag: string; attrs: string; inner: string; raw: string; start: number; end: number }> {
  const results: Array<{
    tag: string;
    attrs: string;
    inner: string;
    raw: string;
    start: number;
    end: number;
  }> = [];
  const nameAlt = tagNames.map((t) => t.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|');
  const openRe = new RegExp(`<(${nameAlt})(?=\\s|>|\\/)([^>]*?)(\\/?)>`, 'g');

  let cursor = 0;
  while (cursor < xml.length) {
    openRe.lastIndex = cursor;
    const match = openRe.exec(xml);
    if (!match) break;

    const tag = match[1]!;
    const attrs = match[2] ?? '';
    const selfClosing = match[3] === '/';
    const start = match.index;

    if (selfClosing) {
      const end = openRe.lastIndex;
      results.push({ tag, attrs, inner: '', raw: xml.slice(start, end), start, end });
      cursor = end;
      continue;
    }

    const innerStart = openRe.lastIndex;
    const scanRe = new RegExp(`<(\\/?)(${tag.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')})(?=\\s|>|\\/)([^>]*?)(\\/?)>`, 'g');
    scanRe.lastIndex = innerStart;
    let depth = 1;
    let end = xml.length;
    let innerEnd = xml.length;
    let sm: RegExpExecArray | null;
    while ((sm = scanRe.exec(xml)) !== null) {
      const isClose = sm[1] === '/';
      const isSelf = sm[4] === '/';
      if (isClose) {
        depth -= 1;
        if (depth === 0) {
          innerEnd = sm.index;
          end = scanRe.lastIndex;
          break;
        }
      } else if (!isSelf) {
        depth += 1;
      }
    }

    results.push({
      tag,
      attrs,
      inner: xml.slice(innerStart, innerEnd),
      raw: xml.slice(start, end),
      start,
      end,
    });
    cursor = end;
  }

  return results;
}

export function getXmlAttr(attrs: string, attrName: string): string | undefined {
  const escaped = attrName.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const m = new RegExp(`(?:^|\\s)${escaped}\\s*=\\s*"([^"]*)"`).exec(attrs);
  if (m) return unescapeXml(m[1]!);
  const m2 = new RegExp(`(?:^|\\s)${escaped}\\s*=\\s*'([^']*)'`).exec(attrs);
  return m2 ? unescapeXml(m2[1]!) : undefined;
}

export function bytesToBase64(bytes: Uint8Array): string {
  const CHUNK = 0x8000;
  let binary = '';
  for (let i = 0; i < bytes.length; i += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(i, i + CHUNK));
  }
  return btoa(binary);
}

export function base64ToBytes(b64: string): Uint8Array {
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}
