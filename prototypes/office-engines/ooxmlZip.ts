/**
 * Isolated PoC OPC/ZIP + safe XML utility for PC-012 Office engine evaluation.
 * Uses only Node/Bun built-in `node:zlib`. NOT wired into production app code.
 *
 * Security invariants tested by this prototype:
 * - Bounded entry count, per-entry uncompressed size, total uncompressed size, and ratio (ZIP bomb guard)
 * - Path traversal rejection (`..`, leading `/`, `\`, NUL bytes)
 * - CRC-32 verification on read
 * - DTD / ENTITY / XXE rejection on XML parts
 * - Macro payload detection (`vbaProject.bin`, `vbaData.xml`) with non-execution & safe stripping option
 */

import { deflateRawSync, inflateRawSync } from 'node:zlib';

export interface ZipSafetyLimits {
  maxEntries: number;
  maxEntryBytes: number;
  maxTotalBytes: number;
  maxCompressionRatio: number;
}

export const DEFAULT_ZIP_LIMITS: ZipSafetyLimits = {
  maxEntries: 500,
  maxEntryBytes: 16 * 1024 * 1024, // 16 MiB
  maxTotalBytes: 64 * 1024 * 1024, // 64 MiB
  maxCompressionRatio: 100,
};

export interface ZipSecurityFlags {
  hasMacros: boolean;
  macroEntries: string[];
  hasExternalRelationships: boolean;
  externalTargets: string[];
}

export class OoxmlSecurityError extends Error {
  constructor(
    public readonly code:
      | 'INVALID_ZIP'
      | 'ZIP_BOMB'
      | 'PATH_TRAVERSAL'
      | 'CRC_MISMATCH'
      | 'UNSUPPORTED_METHOD'
      | 'XXE_DETECTED'
      | 'MALFORMED_XML',
    message: string,
  ) {
    super(message);
    this.name = 'OoxmlSecurityError';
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

function validateEntryPath(name: string): string {
  if (!name || name.includes('\0') || name.includes('\\') || name.startsWith('/')) {
    throw new OoxmlSecurityError('PATH_TRAVERSAL', `Rejected unsafe ZIP entry path: "${name}"`);
  }
  if (/^[a-zA-Z]:/.test(name)) {
    throw new OoxmlSecurityError('PATH_TRAVERSAL', `Rejected drive-qualified ZIP entry path: "${name}"`);
  }
  const segments = name.split('/');
  if (segments.some((s) => s === '..')) {
    throw new OoxmlSecurityError('PATH_TRAVERSAL', `Rejected path traversal ZIP entry: "${name}"`);
  }
  return name;
}

export function isMacroEntry(name: string): boolean {
  const lower = name.toLowerCase();
  return (
    lower.endsWith('vbaproject.bin') ||
    lower.endsWith('vbadata.xml') ||
    lower.includes('/macros/') ||
    lower.endsWith('.bin') && lower.includes('vba')
  );
}

const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8', { fatal: false });

export function writeZip(entries: Map<string, Uint8Array | string>, compress = true): Uint8Array {
  const localParts: Uint8Array[] = [];
  const centralParts: Uint8Array[] = [];
  let offset = 0;
  let entryCount = 0;

  for (const [rawName, rawValue] of entries.entries()) {
    const name = validateEntryPath(rawName);
    const nameBytes = encoder.encode(name);
    const plain = typeof rawValue === 'string' ? encoder.encode(rawValue) : rawValue;
    const checksum = crc32(plain);

    let method = 0;
    let payload: Uint8Array = plain;
    if (compress && plain.length > 64) {
      const deflated = new Uint8Array(deflateRawSync(plain, { level: 6 }));
      if (deflated.length < plain.length) {
        method = 8;
        payload = deflated;
      }
    }

    // Local file header (30 bytes + name + payload)
    const lfh = new Uint8Array(30 + nameBytes.length);
    const lv = new DataView(lfh.buffer);
    lv.setUint32(0, 0x04034b50, true);
    lv.setUint16(4, 20, true); // version needed
    lv.setUint16(6, 0x0800, true); // UTF-8 flag
    lv.setUint16(8, method, true);
    lv.setUint16(10, 0, true); // mod time
    lv.setUint16(12, 0x5421, true); // fixed mod date for determinism (2022-01-01)
    lv.setUint32(14, checksum, true);
    lv.setUint32(18, payload.length, true);
    lv.setUint32(22, plain.length, true);
    lv.setUint16(26, nameBytes.length, true);
    lv.setUint16(28, 0, true); // extra length
    lfh.set(nameBytes, 30);

    localParts.push(lfh, payload);

    // Central directory header (46 bytes + name)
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
    cv.setUint16(30, 0, true); // extra
    cv.setUint16(32, 0, true); // comment
    cv.setUint16(34, 0, true); // disk
    cv.setUint16(36, 0, true); // internal attrs
    cv.setUint32(38, 0, true); // external attrs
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

  const totalLen = offset + centralSize + eocd.length;
  const out = new Uint8Array(totalLen);
  let pos = 0;
  for (const part of localParts) {
    out.set(part, pos);
    pos += part.length;
  }
  for (const part of centralParts) {
    out.set(part, pos);
    pos += part.length;
  }
  out.set(eocd, pos);
  return out;
}

export interface ReadZipResult {
  entries: Map<string, Uint8Array>;
  security: ZipSecurityFlags;
}

export function readZip(bytes: Uint8Array, limits: ZipSafetyLimits = DEFAULT_ZIP_LIMITS): ReadZipResult {
  if (bytes.length < 22) {
    throw new OoxmlSecurityError('INVALID_ZIP', 'Archive too small to contain EOCD record');
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);

  // Scan backwards for EOCD (within max comment length 65535 + 22)
  const minPos = Math.max(0, bytes.length - 65557);
  let eocdPos = -1;
  for (let i = bytes.length - 22; i >= minPos; i--) {
    if (view.getUint32(i, true) === 0x06054b50) {
      eocdPos = i;
      break;
    }
  }
  if (eocdPos < 0) {
    throw new OoxmlSecurityError('INVALID_ZIP', 'Missing ZIP End of Central Directory signature');
  }

  const totalEntries = view.getUint16(eocdPos + 10, true);
  const centralSize = view.getUint32(eocdPos + 12, true);
  const centralOffset = view.getUint32(eocdPos + 16, true);

  if (totalEntries > limits.maxEntries) {
    throw new OoxmlSecurityError(
      'ZIP_BOMB',
      `Entry count ${totalEntries} exceeds limit ${limits.maxEntries}`,
    );
  }
  if (centralOffset + centralSize > bytes.length) {
    throw new OoxmlSecurityError('INVALID_ZIP', 'Central directory extends past end of file');
  }

  const entries = new Map<string, Uint8Array>();
  const macroEntries: string[] = [];
  const externalTargets: string[] = [];
  let pos = centralOffset;
  let totalUncompressed = 0;

  for (let i = 0; i < totalEntries; i++) {
    if (pos + 46 > bytes.length || view.getUint32(pos, true) !== 0x02014b50) {
      throw new OoxmlSecurityError('INVALID_ZIP', `Corrupt central directory entry #${i}`);
    }
    const method = view.getUint16(pos + 10, true);
    const expectedCrc = view.getUint32(pos + 16, true);
    const compSize = view.getUint32(pos + 20, true);
    const uncompSize = view.getUint32(pos + 24, true);
    const nameLen = view.getUint16(pos + 28, true);
    const extraLen = view.getUint16(pos + 30, true);
    const commentLen = view.getUint16(pos + 32, true);
    const localHeaderOffset = view.getUint32(pos + 42, true);

    if (pos + 46 + nameLen + extraLen + commentLen > bytes.length) {
      throw new OoxmlSecurityError('INVALID_ZIP', `Truncated central directory entry #${i}`);
    }
    const name = validateEntryPath(decoder.decode(bytes.subarray(pos + 46, pos + 46 + nameLen)));
    pos += 46 + nameLen + extraLen + commentLen;

    if (uncompSize > limits.maxEntryBytes) {
      throw new OoxmlSecurityError(
        'ZIP_BOMB',
        `Entry "${name}" declares ${uncompSize} bytes (limit ${limits.maxEntryBytes})`,
      );
    }
    const ratio = compSize > 0 ? uncompSize / compSize : uncompSize;
    if (uncompSize > 1024 && ratio > limits.maxCompressionRatio) {
      throw new OoxmlSecurityError(
        'ZIP_BOMB',
        `Entry "${name}" compression ratio ${ratio.toFixed(1)}x exceeds limit ${limits.maxCompressionRatio}x`,
      );
    }
    if (totalUncompressed + uncompSize > limits.maxTotalBytes) {
      throw new OoxmlSecurityError(
        'ZIP_BOMB',
        `Total uncompressed size exceeds limit ${limits.maxTotalBytes} bytes`,
      );
    }

    if (localHeaderOffset + 30 > bytes.length || view.getUint32(localHeaderOffset, true) !== 0x04034b50) {
      throw new OoxmlSecurityError('INVALID_ZIP', `Invalid local file header for "${name}"`);
    }
    const lNameLen = view.getUint16(localHeaderOffset + 26, true);
    const lExtraLen = view.getUint16(localHeaderOffset + 28, true);
    const dataStart = localHeaderOffset + 30 + lNameLen + lExtraLen;
    if (dataStart + compSize > bytes.length) {
      throw new OoxmlSecurityError('INVALID_ZIP', `Truncated compressed data for "${name}"`);
    }
    const compData = bytes.subarray(dataStart, dataStart + compSize);

    let data: Uint8Array;
    if (method === 0) {
      data = new Uint8Array(compData);
    } else if (method === 8) {
      const remainingBudget = Math.min(limits.maxEntryBytes, limits.maxTotalBytes - totalUncompressed);
      data = new Uint8Array(inflateRawSync(compData, { maxOutputLength: remainingBudget }));
    } else {
      throw new OoxmlSecurityError('UNSUPPORTED_METHOD', `Unsupported ZIP method ${method} for "${name}"`);
    }

    if (data.length > limits.maxEntryBytes) {
      throw new OoxmlSecurityError('ZIP_BOMB', `Inflated entry "${name}" exceeded maxEntryBytes`);
    }
    const actualRatio = compSize > 0 ? data.length / compSize : data.length;
    if (data.length > 1024 && actualRatio > limits.maxCompressionRatio) {
      throw new OoxmlSecurityError(
        'ZIP_BOMB',
        `Inflated entry "${name}" ratio ${actualRatio.toFixed(1)}x exceeded limit`,
      );
    }

    const actualCrc = crc32(data);
    if (actualCrc !== expectedCrc) {
      throw new OoxmlSecurityError('CRC_MISMATCH', `CRC-32 mismatch for "${name}"`);
    }

    totalUncompressed += data.length;
    if (totalUncompressed > limits.maxTotalBytes) {
      throw new OoxmlSecurityError('ZIP_BOMB', 'Total inflated size exceeded maxTotalBytes');
    }

    if (isMacroEntry(name)) {
      macroEntries.push(name);
    }
    if (name.endsWith('.rels')) {
      const xml = decoder.decode(data);
      assertSafeXml(xml, name);
      const extRegex = /<Relationship\b[^>]*TargetMode="External"[^>]*Target="([^"]+)"/gi;
      let m: RegExpExecArray | null;
      while ((m = extRegex.exec(xml)) !== null) {
        externalTargets.push(unescapeXml(m[1]!));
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
    },
  };
}

export function assertSafeXml(xml: string, partName: string): void {
  if (/<!\s*(DOCTYPE|ENTITY)\b/i.test(xml)) {
    throw new OoxmlSecurityError(
      'XXE_DETECTED',
      `Rejected XML part "${partName}" containing forbidden DTD/ENTITY declaration`,
    );
  }
}

export function readXmlEntry(entries: Map<string, Uint8Array>, path: string): string | null {
  const raw = entries.get(path);
  if (!raw) return null;
  const text = decoder.decode(raw);
  assertSafeXml(text, path);
  return text;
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
    .replaceAll('&lt;', '<')
    .replaceAll('&gt;', '>')
    .replaceAll('&quot;', '"')
    .replaceAll('&apos;', "'")
    .replaceAll('&#x0A;', '\n')
    .replaceAll('&#10;', '\n')
    .replaceAll('&#x09;', '\t')
    .replaceAll('&amp;', '&');
}

export function stripMacroEntries(entries: Map<string, Uint8Array>): Map<string, Uint8Array> {
  const cleaned = new Map<string, Uint8Array>();
  for (const [k, v] of entries.entries()) {
    if (!isMacroEntry(k)) {
      cleaned.set(k, v);
    }
  }
  return cleaned;
}

export function asciiSafe(text: string): string {
  // StandardFonts.Helvetica in pdf-lib is WinAnsi-encoded; sanitize unsupported chars cleanly for PoC previews.
  return text.replace(/[^\x20-\x7E\u00A0-\u00FF]/g, '?');
}
