import { getCapabilitiesForFormat } from '../capabilities.ts';
import {
  FORMAT_MIME_TYPES,
  detectDocumentFormat,
  replaceExtension,
  reportProgress,
} from '../runtime.ts';
import {
  DocumentError,
  type CancellationToken,
  type ConversionRequest,
  type ConversionResult,
  type DocumentAdapter,
  type DocumentCapabilities,
  type DocumentExporter,
  type DocumentFormat,
  type DocumentPermissions,
  type DocumentPreviewRequest,
  type DocumentPreviewResult,
  type DocumentSaveResult,
  type DocumentSearchHit,
  type DocumentSearchOptions,
  type DocumentSession,
  type DocumentSource,
  type ExportOptions,
  type FileVersion,
  type FormatDetectionResult,
  type OpenDocumentOptions,
} from '../types.ts';

type ImageFormat = 'jpg' | 'png' | 'webp';

export type ImageToPdfConverter = (
  bytes: Uint8Array,
  format: ImageFormat,
  title: string,
  token?: CancellationToken
) => Promise<{ bytes: Uint8Array; pageCount: number }>;

const MAX_IMAGE_BYTES = 60 * 1024 * 1024;

function readU16BE(bytes: Uint8Array, offset: number): number {
  return (bytes[offset] << 8) | bytes[offset + 1];
}

function readU32BE(bytes: Uint8Array, offset: number): number {
  return (
    ((bytes[offset] << 24) |
      (bytes[offset + 1] << 16) |
      (bytes[offset + 2] << 8) |
      bytes[offset + 3]) >>>
    0
  );
}

function readU24LE(bytes: Uint8Array, offset: number): number {
  return bytes[offset] | (bytes[offset + 1] << 8) | (bytes[offset + 2] << 16);
}

function readU16LE(bytes: Uint8Array, offset: number): number {
  return bytes[offset] | (bytes[offset + 1] << 8);
}

/**
 * Safely extracts raster dimensions directly from PNG, JPEG, or WebP headers
 * without decoding full pixel buffers (avoids decompression bombs).
 */
export function readImageDimensions(
  bytes: Uint8Array,
  format: ImageFormat
): { width: number; height: number } | null {
  if (format === 'png' && bytes.length >= 24) {
    const width = readU32BE(bytes, 16);
    const height = readU32BE(bytes, 20);
    if (width > 0 && height > 0) return { width, height };
  }

  if (format === 'jpg' && bytes.length >= 4) {
    let pos = 2;
    while (pos + 9 < bytes.length) {
      if (bytes[pos] !== 0xff) {
        pos++;
        continue;
      }
      const marker = bytes[pos + 1];
      if (marker === 0xd8 || marker === 0xd9 || (marker >= 0xd0 && marker <= 0xd7)) {
        pos += 2;
        continue;
      }
      if (marker === 0xc0 || marker === 0xc1 || marker === 0xc2) {
        const height = readU16BE(bytes, pos + 5);
        const width = readU16BE(bytes, pos + 7);
        if (width > 0 && height > 0) return { width, height };
        return null;
      }
      const segLen = readU16BE(bytes, pos + 2);
      if (segLen < 2) break;
      pos += 2 + segLen;
    }
  }

  if (format === 'webp' && bytes.length >= 25) {
    const chunk = String.fromCharCode(bytes[12], bytes[13], bytes[14], bytes[15]);
    if (chunk === 'VP8X' && bytes.length >= 30) {
      return { width: readU24LE(bytes, 24) + 1, height: readU24LE(bytes, 27) + 1 };
    }
    if (chunk === 'VP8 ' && bytes.length >= 30) {
      return {
        width: readU16LE(bytes, 26) & 0x3fff,
        height: readU16LE(bytes, 28) & 0x3fff,
      };
    }
    if (chunk === 'VP8L' && bytes.length >= 25) {
      const b0 = bytes[21];
      const b1 = bytes[22];
      const b2 = bytes[23];
      const b3 = bytes[24];
      const width = 1 + (((b1 & 0x3f) << 8) | b0);
      const height = 1 + (((b3 & 0x0f) << 10) | (b2 << 2) | ((b1 & 0xc0) >> 6));
      return { width, height };
    }
  }

  return null;
}

class ImageDocumentSession implements DocumentSession {
  public readonly sessionId: string;
  public readonly source: DocumentSource;
  public readonly format: ImageFormat;
  public readonly capabilities: DocumentCapabilities;
  public readonly permissions: DocumentPermissions;
  public readonly version: FileVersion;
  public readonly isDirty = false;
  public readonly unitCount = 1;
  public readonly editor = null; // Honest: no raster editing in adapter.
  public readonly exporter: DocumentExporter;

  private readonly bytes: Uint8Array;
  private readonly dimensions: { width: number; height: number } | null;
  private readonly pdfConverter?: ImageToPdfConverter;
  private _closed = false;

  constructor(params: {
    sessionId: string;
    source: DocumentSource;
    format: ImageFormat;
    bytes: Uint8Array;
    dimensions: { width: number; height: number } | null;
    version: FileVersion;
    pdfConverter?: ImageToPdfConverter;
  }) {
    this.sessionId = params.sessionId;
    this.source = params.source;
    this.format = params.format;
    this.capabilities = getCapabilitiesForFormat(params.format);
    this.bytes = params.bytes.slice();
    this.dimensions = params.dimensions;
    this.version = params.version;
    this.pdfConverter = params.pdfConverter;
    this.permissions = {
      ...params.source.permissions,
      canWrite: false,
      canModifyAnnotations: false,
    };

    const session = this;
    this.exporter = {
      supportedFormats: this.capabilities.supportedExportFormats,
      async export(targetFormat: DocumentFormat, options?: ExportOptions): Promise<ConversionResult> {
        session.assertOpen();
        options?.cancellationToken?.throwIfCancelled();
        if (targetFormat === session.format) {
          return {
            sourceFormat: session.format,
            targetFormat: session.format,
            mimeType: FORMAT_MIME_TYPES[session.format],
            bytes: session.bytes.slice(),
            suggestedFileName: session.source.displayName,
            unitCount: 1,
            truncatedUnits: [],
            warnings: [],
          };
        }
        if (targetFormat === 'pdf') {
          if (!session.pdfConverter) {
            throw new DocumentError(
              'CAPABILITY_UNSUPPORTED',
              'No PDF converter bridge is configured for image documents.'
            );
          }
          reportProgress(options?.onProgress, 0.4, `Converting ${session.format.toUpperCase()} to PDF`);
          const pdf = await session.pdfConverter(
            session.bytes.slice(),
            session.format,
            options?.title ?? session.source.displayName,
            options?.cancellationToken
          );
          reportProgress(options?.onProgress, 1, 'Conversion complete');
          return {
            sourceFormat: session.format,
            targetFormat: 'pdf',
            mimeType: FORMAT_MIME_TYPES.pdf,
            bytes: pdf.bytes,
            suggestedFileName: replaceExtension(session.source.displayName, 'pdf'),
            unitCount: pdf.pageCount,
            truncatedUnits: [],
            warnings: [],
          };
        }
        throw new DocumentError(
          'CAPABILITY_UNSUPPORTED',
          `Cannot export ${session.format.toUpperCase()} to "${targetFormat}".`
        );
      },
    };
  }

  public get isClosed(): boolean {
    return this._closed;
  }

  private assertOpen(): void {
    if (this._closed) {
      throw new DocumentError('SESSION_CLOSED', `Image session "${this.sessionId}" is closed.`);
    }
  }

  public async preview(request: DocumentPreviewRequest = {}): Promise<DocumentPreviewResult> {
    this.assertOpen();
    request.cancellationToken?.throwIfCancelled();
    return {
      format: this.format,
      title: this.source.displayName,
      unitCount: 1,
      unitIndex: 0,
      dimensions: this.dimensions ?? undefined,
      metadata: {
        byteLength: this.bytes.byteLength,
        dimensionsKnown: this.dimensions !== null,
      },
      warnings: this.dimensions ? [] : ['Could not parse image dimensions from header.'],
    };
  }

  public async search(_query: string, _options?: DocumentSearchOptions): Promise<DocumentSearchHit[]> {
    this.assertOpen();
    throw new DocumentError(
      'CAPABILITY_UNSUPPORTED',
      `Text search is not supported directly on ${this.format.toUpperCase()} images. Convert to PDF and run OCR first.`
    );
  }

  public async save(): Promise<DocumentSaveResult> {
    this.assertOpen();
    return {
      status: 'saved_no_changes',
      version: this.version,
      targetUri: this.source.uri,
      warnings: ['Image sessions are read-only; export to PDF or original format instead.'],
    };
  }

  public releaseMemory(): void {
    // No decoded bitmap buffers retained.
  }

  public async close(): Promise<void> {
    this._closed = true;
  }
}

export class ImageDocumentAdapter implements DocumentAdapter {
  public readonly adapterId = 'pdfcraft-image-adapter';
  public readonly supportedFormats: readonly DocumentFormat[] = ['jpg', 'png', 'webp'];
  private readonly pdfConverter?: ImageToPdfConverter;
  private sessionSeq = 1;

  constructor(pdfConverter?: ImageToPdfConverter) {
    this.pdfConverter = pdfConverter;
  }

  public detect(bytes: Uint8Array, fileName?: string, mimeType?: string): FormatDetectionResult | null {
    const res = detectDocumentFormat(bytes, fileName, mimeType);
    if (!res) return null;
    return this.supportedFormats.includes(res.format) ? res : null;
  }

  public capabilitiesFor(format: DocumentFormat): DocumentCapabilities {
    if (!this.supportedFormats.includes(format)) {
      throw new DocumentError('UNSUPPORTED_FORMAT', `ImageDocumentAdapter does not handle "${format}".`);
    }
    return getCapabilitiesForFormat(format);
  }

  public async open(source: DocumentSource, options: OpenDocumentOptions = {}): Promise<DocumentSession> {
    options.cancellationToken?.throwIfCancelled();
    const bytes = await source.readBytes(options.cancellationToken);
    if (bytes.byteLength > MAX_IMAGE_BYTES) {
      throw new DocumentError('RESOURCE_LIMIT_EXCEEDED', `"${source.displayName}" exceeds the 60 MB image limit.`);
    }
    const detection = this.detect(bytes, source.displayName, source.mimeTypeHint);
    if (!detection) {
      throw new DocumentError('CORRUPTED_INPUT', `"${source.displayName}" is not a valid JPG, PNG, or WebP image.`);
    }
    const fmt = detection.format as ImageFormat;
    const dimensions = readImageDimensions(bytes, fmt);
    const version = await source.getVersion();
    return new ImageDocumentSession({
      sessionId: `image-session-${this.sessionSeq++}`,
      source,
      format: fmt,
      bytes,
      dimensions,
      version,
      pdfConverter: this.pdfConverter,
    });
  }

  public async convert(request: ConversionRequest): Promise<ConversionResult> {
    const session = await this.open(request.source, {
      readOnly: true,
      cancellationToken: request.cancellationToken,
    });
    try {
      return await session.exporter.export(request.targetFormat, {
        title: request.title,
        cancellationToken: request.cancellationToken,
        onProgress: request.onProgress,
      });
    } finally {
      await session.close();
    }
  }
}
