import {
  DocumentError,
  type CancellationToken,
  type DocumentFormat,
  type DocumentPermissions,
  type DocumentSaveResult,
  type DocumentSaveOptions,
  type DocumentSource,
  type FileVersion,
  type FormatDetectionResult,
  type ProgressCallback,
  type TempFileEntry,
  type TempFileManager,
} from './types.ts';

export const FORMAT_EXTENSIONS: Record<DocumentFormat, string> = {
  pdf: 'pdf',
  docx: 'docx',
  xlsx: 'xlsx',
  pptx: 'pptx',
  rtf: 'rtf',
  odt: 'odt',
  ods: 'ods',
  odp: 'odp',
  epub: 'epub',
  txt: 'txt',
  csv: 'csv',
  tsv: 'tsv',
  markdown: 'md',
  html: 'html',
  xml: 'xml',
  json: 'json',
  jpg: 'jpg',
  png: 'png',
  webp: 'webp',
};

export const FORMAT_MIME_TYPES: Record<DocumentFormat, string> = {
  pdf: 'application/pdf',
  docx: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
  xlsx: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
  pptx: 'application/vnd.openxmlformats-officedocument.presentationml.presentation',
  rtf: 'application/rtf',
  odt: 'application/vnd.oasis.opendocument.text',
  ods: 'application/vnd.oasis.opendocument.spreadsheet',
  odp: 'application/vnd.oasis.opendocument.presentation',
  epub: 'application/epub+zip',
  txt: 'text/plain',
  csv: 'text/csv',
  tsv: 'text/tab-separated-values',
  markdown: 'text/markdown',
  html: 'text/html',
  xml: 'application/xml',
  json: 'application/json',
  jpg: 'image/jpeg',
  png: 'image/png',
  webp: 'image/webp',
};

/** Max bytes scanned when sniffing ZIP local headers for OOXML member names. */
export const MAX_ZIP_HEADER_SCAN_BYTES = 512 * 1024;

/**
 * Cooperative cancellation controller mirroring Rust `JobToken` behavior.
 */
export function createCancellationSource(): {
  token: CancellationToken;
  cancel: (reason?: string) => void;
} {
  let cancelled = false;
  let reason: string | undefined;
  const listeners = new Set<() => void>();

  const token: CancellationToken = {
    get isCancelled() {
      return cancelled;
    },
    get reason() {
      return reason;
    },
    onCancel(listener) {
      if (cancelled) {
        listener();
        return () => {};
      }
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    throwIfCancelled() {
      if (cancelled) {
        throw new DocumentError('CANCELLED', reason ?? 'Operation was cancelled.');
      }
    },
  };

  return {
    token,
    cancel(msg = 'Cancelled by caller.') {
      if (cancelled) return;
      cancelled = true;
      reason = msg;
      for (const listener of [...listeners]) {
        try {
          listener();
        } catch {
          // ignore listener faults during cancellation
        }
      }
      listeners.clear();
    },
  };
}

export function reportProgress(
  callback: ProgressCallback | undefined,
  fraction: number,
  stage: string,
  completedUnits?: number,
  totalUnits?: number
): void {
  if (!callback) return;
  const clamped = Number.isFinite(fraction) ? Math.max(0, Math.min(1, fraction)) : 0;
  callback({ fraction: clamped, stage, completedUnits, totalUnits });
}

export async function sha256Hex(bytes: Uint8Array): Promise<string> {
  if (globalThis.crypto?.subtle) {
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);
    const digest = await globalThis.crypto.subtle.digest('SHA-256', copy.buffer);
    return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, '0')).join('');
  }
  // Fallback non-cryptographic FNV-1a 64-bit pair only for stripped runtimes without Web Crypto.
  let h1 = 0x811c9dc5;
  let h2 = 0x01000193;
  for (let i = 0; i < bytes.length; i++) {
    h1 ^= bytes[i];
    h1 = Math.imul(h1, 0x01000193);
    h2 ^= bytes[bytes.length - 1 - i];
    h2 = Math.imul(h2, 0x85ebca6b);
  }
  return `${(h1 >>> 0).toString(16).padStart(8, '0')}${(h2 >>> 0).toString(16).padStart(8, '0')}`;
}

export async function buildFileVersion(
  bytes: Uint8Array,
  revision = 1,
  modifiedAtMs = Date.now(),
  etag?: string
): Promise<FileVersion> {
  return {
    revision,
    contentSha256: await sha256Hex(bytes),
    byteLength: bytes.byteLength,
    modifiedAtMs,
    etag,
  };
}

export function buildConflictFileName(
  displayName: string,
  timestampMs = Date.now(),
  deviceTag = 'local'
): string {
  const safeDevice = deviceTag.replace(/[^a-zA-Z0-9_-]/g, '').slice(0, 16) || 'device';
  const d = new Date(timestampMs);
  const stamp = [
    d.getUTCFullYear(),
    String(d.getUTCMonth() + 1).padStart(2, '0'),
    String(d.getUTCDate()).padStart(2, '0'),
    '_',
    String(d.getUTCHours()).padStart(2, '0'),
    String(d.getUTCMinutes()).padStart(2, '0'),
    String(d.getUTCSeconds()).padStart(2, '0'),
  ].join('');
  const dot = displayName.lastIndexOf('.');
  if (dot > 0 && dot < displayName.length - 1) {
    return `${displayName.slice(0, dot)} (conflict ${stamp} ${safeDevice})${displayName.slice(dot)}`;
  }
  return `${displayName} (conflict ${stamp} ${safeDevice})`;
}

export function replaceExtension(fileName: string, targetFormat: DocumentFormat): string {
  const ext = FORMAT_EXTENSIONS[targetFormat];
  const safe = fileName.replace(/[\\/:*?"<>|\u0000-\u001f]/g, '_').trim() || 'Document';
  const dot = safe.lastIndexOf('.');
  const base = dot > 0 ? safe.slice(0, dot) : safe;
  return `${base}.${ext}`;
}

function asciiAt(bytes: Uint8Array, offset: number, text: string): boolean {
  if (offset < 0 || offset + text.length > bytes.length) return false;
  for (let i = 0; i < text.length; i++) {
    if (bytes[offset + i] !== text.charCodeAt(i)) return false;
  }
  return true;
}

function readU16LE(bytes: Uint8Array, offset: number): number {
  return bytes[offset] | (bytes[offset + 1] << 8);
}

function readU32LE(bytes: Uint8Array, offset: number): number {
  return (
    (bytes[offset] |
      (bytes[offset + 1] << 8) |
      (bytes[offset + 2] << 16) |
      (bytes[offset + 3] << 24)) >>>
    0
  );
}

/**
 * Safely scans ZIP local file header entry names without inflating payloads
 * (immune to ZIP bombs).
 */
export function scanZipEntryNames(bytes: Uint8Array): string[] {
  const names: string[] = [];
  const limit = Math.min(bytes.length, MAX_ZIP_HEADER_SCAN_BYTES);
  const decoder = new TextDecoder('utf-8', { fatal: false });
  let pos = 0;
  let count = 0;

  while (pos + 30 <= limit && count < 256) {
    if (bytes[pos] !== 0x50 || bytes[pos + 1] !== 0x4b || bytes[pos + 2] !== 0x03 || bytes[pos + 3] !== 0x04) {
      break;
    }
    const nameLen = readU16LE(bytes, pos + 26);
    const extraLen = readU16LE(bytes, pos + 28);
    const compressedSize = readU32LE(bytes, pos + 18);
    const nameStart = pos + 30;
    const nameEnd = nameStart + nameLen;
    if (nameEnd > bytes.length) break;
    names.push(decoder.decode(bytes.subarray(nameStart, nameEnd)));
    count++;
    const next = nameEnd + extraLen + compressedSize;
    if (next <= pos || compressedSize === 0 && (readU16LE(bytes, pos + 6) & 0x08) !== 0) {
      // Data-descriptor streaming entry without header size — stop linear scan safely.
      break;
    }
    pos = next;
  }

  return names;
}

export function isOleCompoundFile(bytes: Uint8Array): boolean {
  return (
    bytes.length >= 8 &&
    bytes[0] === 0xd0 &&
    bytes[1] === 0xcf &&
    bytes[2] === 0x11 &&
    bytes[3] === 0xe0 &&
    bytes[4] === 0xa1 &&
    bytes[5] === 0xb1 &&
    bytes[6] === 0x1a &&
    bytes[7] === 0xe1
  );
}

const PDF_ENCRYPT_TOKEN = [0x2f, 0x45, 0x6e, 0x63, 0x72, 0x79, 0x70, 0x74]; // "/Encrypt"
const PDF_ENCRYPT_SCAN_WINDOW = 1024 * 1024; // 1 MB head + 1 MB tail

function isPdfDelimiterOrWhitespace(b: number | undefined): boolean {
  if (b === undefined) return true;
  return (
    b === 0x00 || b === 0x09 || b === 0x0a || b === 0x0c || b === 0x0d || b === 0x20 ||
    b === 0x28 || b === 0x29 || b === 0x3c || b === 0x3e || b === 0x5b || b === 0x5d ||
    b === 0x7b || b === 0x7d || b === 0x2f || b === 0x25
  );
}

function scanWindowForEncrypt(bytes: Uint8Array, start: number, end: number): boolean {
  const tokenLen = PDF_ENCRYPT_TOKEN.length;
  const limit = end - tokenLen;
  for (let i = start; i <= limit; i++) {
    let match = true;
    for (let j = 0; j < tokenLen; j++) {
      if (bytes[i + j] !== PDF_ENCRYPT_TOKEN[j]) {
        match = false;
        break;
      }
    }
    if (match && isPdfDelimiterOrWhitespace(bytes[i + tokenLen])) {
      return true;
    }
  }
  return false;
}

export function containsPdfEncryptMarker(bytes: Uint8Array): boolean {
  if (bytes.length <= PDF_ENCRYPT_SCAN_WINDOW * 2) {
    return scanWindowForEncrypt(bytes, 0, bytes.length);
  }
  return (
    scanWindowForEncrypt(bytes, 0, PDF_ENCRYPT_SCAN_WINDOW) ||
    scanWindowForEncrypt(bytes, bytes.length - PDF_ENCRYPT_SCAN_WINDOW, bytes.length)
  );
}

function extensionFromName(fileName?: string): string {
  if (!fileName) return '';
  const dot = fileName.lastIndexOf('.');
  return dot >= 0 ? fileName.slice(dot + 1).toLowerCase() : '';
}

function formatFromMime(mimeType?: string): DocumentFormat | null {
  if (!mimeType) return null;
  const clean = mimeType.split(';')[0].trim().toLowerCase();
  if (clean === 'application/pdf') return 'pdf';
  if (clean === FORMAT_MIME_TYPES.docx) return 'docx';
  if (clean === FORMAT_MIME_TYPES.xlsx) return 'xlsx';
  if (clean === FORMAT_MIME_TYPES.pptx) return 'pptx';
  if (clean === 'application/rtf' || clean === 'text/rtf') return 'rtf';
  if (clean === FORMAT_MIME_TYPES.odt) return 'odt';
  if (clean === FORMAT_MIME_TYPES.ods) return 'ods';
  if (clean === FORMAT_MIME_TYPES.odp) return 'odp';
  if (clean === FORMAT_MIME_TYPES.epub) return 'epub';
  if (clean === 'text/plain') return 'txt';
  if (clean === 'text/csv' || clean === 'application/csv') return 'csv';
  if (clean === 'text/tab-separated-values' || clean === 'application/tsv') return 'tsv';
  if (clean === 'text/markdown' || clean === 'text/x-markdown') return 'markdown';
  if (clean === 'text/html' || clean === 'application/xhtml+xml') return 'html';
  if (clean === 'application/xml' || clean === 'text/xml') return 'xml';
  if (clean === 'application/json' || clean === 'text/json') return 'json';
  if (clean === 'image/jpeg' || clean === 'image/jpg') return 'jpg';
  if (clean === 'image/png') return 'png';
  if (clean === 'image/webp') return 'webp';
  return null;
}

function formatFromExtension(ext: string): DocumentFormat | null {
  switch (ext) {
    case 'pdf':
      return 'pdf';
    case 'docx':
      return 'docx';
    case 'xlsx':
      return 'xlsx';
    case 'pptx':
      return 'pptx';
    case 'rtf':
      return 'rtf';
    case 'odt':
      return 'odt';
    case 'ods':
      return 'ods';
    case 'odp':
      return 'odp';
    case 'epub':
      return 'epub';
    case 'txt':
    case 'log':
      return 'txt';
    case 'csv':
      return 'csv';
    case 'tsv':
    case 'tab':
      return 'tsv';
    case 'md':
    case 'markdown':
      return 'markdown';
    case 'html':
    case 'htm':
      return 'html';
    case 'xml':
      return 'xml';
    case 'json':
      return 'json';
    case 'jpg':
    case 'jpeg':
      return 'jpg';
    case 'png':
      return 'png';
    case 'webp':
      return 'webp';
    default:
      return null;
  }
}

/**
 * Identifies document format using priority order:
 *   1. Magic bytes (PDF, PNG, JPEG, WebP)
 *   2. ZIP/OOXML structure scan (DOCX, XLSX, PPTX) without decompression
 *   3. OLE CFB header + extension/MIME (flags encrypted Office containers)
 *   4. MIME type hint
 *   5. Filename extension
 */
export function detectDocumentFormat(
  bytes: Uint8Array,
  fileName?: string,
  mimeType?: string
): FormatDetectionResult | null {
  const ext = extensionFromName(fileName);

  // 1. PDF magic (may appear within first 1024 bytes per PDF spec).
  const pdfScanLimit = Math.min(bytes.length, 1024);
  for (let i = 0; i <= pdfScanLimit - 5; i++) {
    if (asciiAt(bytes, i, '%PDF-')) {
      return {
        format: 'pdf',
        mimeType: FORMAT_MIME_TYPES.pdf,
        extension: 'pdf',
        confidence: 1,
        detectedBy: 'magic_bytes',
        maybeEncrypted: containsPdfEncryptMarker(bytes),
      };
    }
  }

  // 2. Raster image magic bytes.
  if (
    bytes.length >= 8 &&
    bytes[0] === 0x89 &&
    bytes[1] === 0x50 &&
    bytes[2] === 0x4e &&
    bytes[3] === 0x47 &&
    bytes[4] === 0x0d &&
    bytes[5] === 0x0a &&
    bytes[6] === 0x1a &&
    bytes[7] === 0x0a
  ) {
    return {
      format: 'png',
      mimeType: FORMAT_MIME_TYPES.png,
      extension: 'png',
      confidence: 1,
      detectedBy: 'magic_bytes',
      maybeEncrypted: false,
    };
  }
  if (bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return {
      format: 'jpg',
      mimeType: FORMAT_MIME_TYPES.jpg,
      extension: 'jpg',
      confidence: 1,
      detectedBy: 'magic_bytes',
      maybeEncrypted: false,
    };
  }
  if (bytes.length >= 12 && asciiAt(bytes, 0, 'RIFF') && asciiAt(bytes, 8, 'WEBP')) {
    return {
      format: 'webp',
      mimeType: FORMAT_MIME_TYPES.webp,
      extension: 'webp',
      confidence: 1,
      detectedBy: 'magic_bytes',
      maybeEncrypted: false,
    };
  }

  // 3. OOXML / ODF / EPUB ZIP container inspection.
  if (bytes.length >= 4 && bytes[0] === 0x50 && bytes[1] === 0x4b && bytes[2] === 0x03 && bytes[3] === 0x04) {
    // 3a. ODF & EPUB mandate uncompressed `mimetype` as the very first ZIP entry.
    const firstMethod = bytes.length >= 30 ? readU16LE(bytes, 8) : -1;
    const firstCompSize = bytes.length >= 30 ? readU32LE(bytes, 18) : 0;
    const firstNameLen = bytes.length >= 30 ? readU16LE(bytes, 26) : 0;
    const firstExtraLen = bytes.length >= 30 ? readU16LE(bytes, 28) : 0;
    if (firstMethod === 0 && firstNameLen === 8 && firstCompSize > 0 && firstCompSize <= 128) {
      const nStart = 30;
      const nEnd = nStart + firstNameLen;
      if (nEnd + firstExtraLen + firstCompSize <= bytes.length && asciiAt(bytes, nStart, 'mimetype')) {
        const mimeStr = new TextDecoder('utf-8', { fatal: false })
          .decode(bytes.subarray(nEnd + firstExtraLen, nEnd + firstExtraLen + firstCompSize))
          .trim();
        if (mimeStr === FORMAT_MIME_TYPES.odt) {
          return { format: 'odt', mimeType: FORMAT_MIME_TYPES.odt, extension: 'odt', confidence: 0.99, detectedBy: 'zip_structure', maybeEncrypted: false };
        }
        if (mimeStr === FORMAT_MIME_TYPES.ods) {
          return { format: 'ods', mimeType: FORMAT_MIME_TYPES.ods, extension: 'ods', confidence: 0.99, detectedBy: 'zip_structure', maybeEncrypted: false };
        }
        if (mimeStr === FORMAT_MIME_TYPES.odp) {
          return { format: 'odp', mimeType: FORMAT_MIME_TYPES.odp, extension: 'odp', confidence: 0.99, detectedBy: 'zip_structure', maybeEncrypted: false };
        }
        if (mimeStr === FORMAT_MIME_TYPES.epub) {
          return { format: 'epub', mimeType: FORMAT_MIME_TYPES.epub, extension: 'epub', confidence: 0.99, detectedBy: 'zip_structure', maybeEncrypted: false };
        }
      }
    }

    const entries = scanZipEntryNames(bytes);
    const matches = (prefix: string) => entries.some((n) => n.toLowerCase().startsWith(prefix));
    if (matches('word/')) {
      return { format: 'docx', mimeType: FORMAT_MIME_TYPES.docx, extension: 'docx', confidence: 0.98, detectedBy: 'zip_structure', maybeEncrypted: false };
    }
    if (matches('xl/')) {
      return { format: 'xlsx', mimeType: FORMAT_MIME_TYPES.xlsx, extension: 'xlsx', confidence: 0.98, detectedBy: 'zip_structure', maybeEncrypted: false };
    }
    if (matches('ppt/')) {
      return { format: 'pptx', mimeType: FORMAT_MIME_TYPES.pptx, extension: 'pptx', confidence: 0.98, detectedBy: 'zip_structure', maybeEncrypted: false };
    }
    if (entries.includes('META-INF/container.xml') && entries.some((n) => n.toLowerCase().endsWith('.opf'))) {
      return { format: 'epub', mimeType: FORMAT_MIME_TYPES.epub, extension: 'epub', confidence: 0.95, detectedBy: 'zip_structure', maybeEncrypted: false };
    }
    // Streaming ZIP without readable local sizes: fall back to MIME / extension.
    const hint = formatFromMime(mimeType) ?? formatFromExtension(ext);
    if (
      hint === 'docx' ||
      hint === 'xlsx' ||
      hint === 'pptx' ||
      hint === 'odt' ||
      hint === 'ods' ||
      hint === 'odp' ||
      hint === 'epub'
    ) {
      return {
        format: hint,
        mimeType: FORMAT_MIME_TYPES[hint],
        extension: FORMAT_EXTENSIONS[hint],
        confidence: 0.7,
        detectedBy: formatFromMime(mimeType) ? 'mime_type' : 'extension',
        maybeEncrypted: false,
      };
    }
  }

  // 4. OLE compound file (password-protected OOXML is wrapped inside CFB EncryptionInfo).
  if (isOleCompoundFile(bytes)) {
    const hint = formatFromMime(mimeType) ?? formatFromExtension(ext);
    if (hint === 'docx' || hint === 'xlsx' || hint === 'pptx') {
      return {
        format: hint,
        mimeType: FORMAT_MIME_TYPES[hint],
        extension: FORMAT_EXTENSIONS[hint],
        confidence: 0.85,
        detectedBy: 'magic_bytes',
        maybeEncrypted: true,
      };
    }
  }

  // 4b. RTF magic signature (`{\rtf`)
  if (bytes.length >= 5) {
    let rtfStart = 0;
    if (bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) rtfStart = 3;
    while (rtfStart < Math.min(bytes.length, 32) && (bytes[rtfStart] === 0x20 || bytes[rtfStart] === 0x09 || bytes[rtfStart] === 0x0a || bytes[rtfStart] === 0x0d)) {
      rtfStart++;
    }
    if (asciiAt(bytes, rtfStart, '{\\rtf')) {
      return {
        format: 'rtf',
        mimeType: FORMAT_MIME_TYPES.rtf,
        extension: 'rtf',
        confidence: 0.99,
        detectedBy: 'magic_bytes',
        maybeEncrypted: false,
      };
    }
  }

  // 5. Text-family & structured formats via MIME, extension, or header sniff.
  const isTextFamily = (f: DocumentFormat | null): f is DocumentFormat =>
    f === 'txt' ||
    f === 'csv' ||
    f === 'tsv' ||
    f === 'markdown' ||
    f === 'html' ||
    f === 'xml' ||
    f === 'json' ||
    f === 'rtf';

  const mimeHit = formatFromMime(mimeType);
  if (isTextFamily(mimeHit)) {
    return {
      format: mimeHit,
      mimeType: FORMAT_MIME_TYPES[mimeHit],
      extension: FORMAT_EXTENSIONS[mimeHit],
      confidence: 0.85,
      detectedBy: 'mime_type',
      maybeEncrypted: false,
    };
  }

  const extHit = formatFromExtension(ext);
  if (isTextFamily(extHit)) {
    return {
      format: extHit,
      mimeType: FORMAT_MIME_TYPES[extHit],
      extension: FORMAT_EXTENSIONS[extHit],
      confidence: 0.75,
      detectedBy: 'extension',
      maybeEncrypted: false,
    };
  }

  const textHead = new TextDecoder('utf-8', { fatal: false }).decode(bytes.subarray(0, 512)).trimStart().toLowerCase();
  if (textHead.startsWith('<!doctype html') || textHead.startsWith('<html')) {
    return {
      format: 'html',
      mimeType: FORMAT_MIME_TYPES.html,
      extension: 'html',
      confidence: 0.9,
      detectedBy: 'magic_bytes',
      maybeEncrypted: false,
    };
  }
  if (textHead.startsWith('<?xml')) {
    return {
      format: 'xml',
      mimeType: FORMAT_MIME_TYPES.xml,
      extension: 'xml',
      confidence: 0.9,
      detectedBy: 'magic_bytes',
      maybeEncrypted: false,
    };
  }

  return null;
}

/**
 * Shared conflict-aware save helper used by all adapters implementing `save()`.
 */
export async function saveWithConflictHandling(
  source: DocumentSource,
  bytes: Uint8Array,
  expectedVersion: FileVersion,
  options: DocumentSaveOptions = {}
): Promise<DocumentSaveResult> {
  const token = options.cancellationToken;
  token?.throwIfCancelled();

  if (!source.permissions.canWrite || !source.writeBytes) {
    throw new DocumentError('PERMISSION_DENIED', `Source "${source.displayName}" is read-only.`);
  }

  const policy = options.conflictPolicy ?? 'keep_both_conflict_copy';
  const latestVersion = await source.getVersion();
  const hasConflict = latestVersion.contentSha256 !== expectedVersion.contentSha256;

  if (!hasConflict) {
    reportProgress(options.onProgress, 0.5, 'Writing document');
    const written = await source.writeBytes(bytes, {
      expectedVersion,
      forceOverwrite: false,
      token,
    });
    reportProgress(options.onProgress, 1, 'Saved');
    return {
      status: 'saved',
      version: written.version,
      targetUri: written.savedPath,
      warnings: [],
    };
  }

  if (policy === 'abort_and_report') {
    throw new DocumentError('SAVE_CONFLICT', `Document "${source.displayName}" changed outside this session.`, {
      detail: `expected=${expectedVersion.contentSha256}, actual=${latestVersion.contentSha256}`,
      recoverable: true,
    });
  }

  if (policy === 'overwrite') {
    reportProgress(options.onProgress, 0.5, 'Overwriting remote changes');
    const written = await source.writeBytes(bytes, {
      expectedVersion: latestVersion,
      forceOverwrite: true,
      token,
    });
    reportProgress(options.onProgress, 1, 'Overwritten');
    return {
      status: 'saved',
      version: written.version,
      targetUri: written.savedPath,
      warnings: ['Remote version was overwritten due to conflictPolicy=overwrite.'],
    };
  }

  // Default safe policy: preserve both versions via a conflict copy.
  const conflictName = buildConflictFileName(source.displayName, Date.now(), options.deviceTag);
  if (!source.writeConflictCopy) {
    return {
      status: 'aborted_conflict',
      version: latestVersion,
      targetUri: source.uri,
      conflict: { expectedVersion, actualVersion: latestVersion, conflictCopyName: conflictName },
      warnings: ['Source does not support writing a conflict copy; save aborted to prevent data loss.'],
    };
  }

  reportProgress(options.onProgress, 0.5, 'Saving conflict copy');
  const copyResult = await source.writeConflictCopy(bytes, conflictName, token);
  reportProgress(options.onProgress, 1, 'Conflict copy saved');
  return {
    status: 'conflict_copy_created',
    version: copyResult.version,
    targetUri: source.uri,
    conflictCopyUri: copyResult.savedPath,
    conflict: { expectedVersion, actualVersion: latestVersion, conflictCopyName: conflictName },
    warnings: [`A conflict was detected; your edits were saved separately as "${conflictName}".`],
  };
}

/**
 * In-memory temporary file manager with sensitive-byte zeroing and orphan sweeping.
 * Android mirrors this contract against `cacheDir/` + `PrintDocumentAdapter.onFinish()`.
 */
export class InMemoryTempFileManager implements TempFileManager {
  private readonly files = new Map<string, { entry: TempFileEntry; bytes: Uint8Array }>();
  private seq = 1;

  public create(options: {
    sessionId?: string;
    prefix: string;
    extension: string;
    mimeType: string;
    bytes: Uint8Array;
    sensitive?: boolean;
  }): TempFileEntry {
    const id = `tmp-${this.seq++}`;
    const safePrefix = options.prefix.replace(/[^a-zA-Z0-9_-]/g, '_') || 'temp';
    const safeExt = options.extension.replace(/[^a-zA-Z0-9]/g, '') || 'bin';
    const copy = options.bytes.slice();
    const entry: TempFileEntry = {
      id,
      sessionId: options.sessionId,
      path: `cache://temp/${safePrefix}-${id}.${safeExt}`,
      mimeType: options.mimeType,
      sensitive: options.sensitive ?? false,
      createdAtMs: Date.now(),
      byteLength: copy.byteLength,
    };
    this.files.set(id, { entry, bytes: copy });
    return entry;
  }

  public read(id: string): Uint8Array | null {
    return this.files.get(id)?.bytes.slice() ?? null;
  }

  public release(id: string): boolean {
    const record = this.files.get(id);
    if (!record) return false;
    if (record.entry.sensitive) {
      record.bytes.fill(0);
    }
    return this.files.delete(id);
  }

  public releaseAllForSession(sessionId: string): number {
    let removed = 0;
    for (const [id, record] of [...this.files.entries()]) {
      if (record.entry.sessionId === sessionId) {
        if (this.release(id)) removed++;
      }
    }
    return removed;
  }

  public sweepOrphans(maxAgeMs: number, nowMs = Date.now()): number {
    let removed = 0;
    for (const [id, record] of [...this.files.entries()]) {
      if (nowMs - record.entry.createdAtMs >= maxAgeMs) {
        if (this.release(id)) removed++;
      }
    }
    return removed;
  }

  public listActive(): readonly TempFileEntry[] {
    return [...this.files.values()].map((r) => r.entry);
  }
}

/**
 * Convenience in-memory `DocumentSource` for tests and ephemeral buffers.
 */
export class InMemoryDocumentSource implements DocumentSource {
  public readonly id: string;
  public readonly uri: string;
  public readonly displayName: string;
  public readonly mimeTypeHint?: string;
  public readonly permissions: DocumentPermissions;
  private bytes: Uint8Array;
  private version!: FileVersion;
  private versionReady: Promise<void>;
  public readonly conflictCopies = new Map<string, Uint8Array>();

  constructor(options: {
    id: string;
    displayName: string;
    bytes: Uint8Array;
    mimeTypeHint?: string;
    permissions?: Partial<DocumentPermissions>;
  }) {
    this.id = options.id;
    this.uri = `mem://${options.id}/${encodeURIComponent(options.displayName)}`;
    this.displayName = options.displayName;
    this.mimeTypeHint = options.mimeTypeHint;
    this.bytes = options.bytes.slice();
    this.permissions = {
      canRead: true,
      canWrite: true,
      canDelete: true,
      canPrint: true,
      canCopy: true,
      canModifyAnnotations: true,
      isUserOwned: true,
      ...options.permissions,
    };
    this.versionReady = this.refreshVersion(1);
  }

  public get sizeBytes(): number {
    return this.bytes.byteLength;
  }

  private async refreshVersion(revision: number): Promise<void> {
    this.version = await buildFileVersion(this.bytes, revision);
  }

  public async getVersion(): Promise<FileVersion> {
    await this.versionReady;
    return this.version;
  }

  public async readBytes(token?: CancellationToken): Promise<Uint8Array> {
    token?.throwIfCancelled();
    if (!this.permissions.canRead) {
      throw new DocumentError('PERMISSION_DENIED', `Read denied for "${this.displayName}".`);
    }
    return this.bytes.slice();
  }

  /** Simulates an external edit by another app/sync device to test conflict policies. */
  public async simulateExternalWrite(newBytes: Uint8Array): Promise<FileVersion> {
    await this.versionReady;
    this.bytes = newBytes.slice();
    await this.refreshVersion(this.version.revision + 1);
    return this.version;
  }

  public async writeBytes(
    newBytes: Uint8Array,
    options: { expectedVersion?: FileVersion; forceOverwrite?: boolean; token?: CancellationToken }
  ): Promise<{ version: FileVersion; savedPath: string; conflictCopyCreated: boolean }> {
    options.token?.throwIfCancelled();
    if (!this.permissions.canWrite) {
      throw new DocumentError('PERMISSION_DENIED', `Write denied for "${this.displayName}".`);
    }
    await this.versionReady;
    if (
      !options.forceOverwrite &&
      options.expectedVersion &&
      options.expectedVersion.contentSha256 !== this.version.contentSha256
    ) {
      throw new DocumentError('SAVE_CONFLICT', 'Backing source changed before write.');
    }
    this.bytes = newBytes.slice();
    await this.refreshVersion(this.version.revision + 1);
    return { version: this.version, savedPath: this.uri, conflictCopyCreated: false };
  }

  public async writeConflictCopy(
    copyBytes: Uint8Array,
    suggestedName: string,
    token?: CancellationToken
  ): Promise<{ version: FileVersion; savedPath: string; conflictCopyCreated: boolean }> {
    token?.throwIfCancelled();
    const copyPath = `mem://${this.id}/conflicts/${encodeURIComponent(suggestedName)}`;
    this.conflictCopies.set(copyPath, copyBytes.slice());
    const version = await buildFileVersion(copyBytes, 1);
    return { version, savedPath: copyPath, conflictCopyCreated: true };
  }
}
