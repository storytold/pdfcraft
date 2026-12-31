import { getAllFormatCapabilities, getCapabilitiesForFormat } from './capabilities.ts';
import { detectDocumentFormat } from './runtime.ts';
import {
  DocumentError,
  type ConversionRequest,
  type ConversionResult,
  type DocumentAdapter,
  type DocumentCapabilities,
  type DocumentFormat,
  type DocumentSession,
  type DocumentSource,
  type FormatDetectionResult,
  type OpenDocumentOptions,
} from './types.ts';

/**
 * Capability-driven registry mapping formats to their owning `DocumentAdapter`.
 * Ensures the UI queries real runtime capabilities instead of hardcoding format lists.
 */
export class DocumentAdapterRegistry {
  private readonly adapters = new Map<DocumentFormat, DocumentAdapter>();

  public register(adapter: DocumentAdapter): this {
    for (const fmt of adapter.supportedFormats) {
      this.adapters.set(fmt, adapter);
    }
    return this;
  }

  public registeredFormats(): readonly DocumentFormat[] {
    return [...this.adapters.keys()];
  }

  public getAdapter(format: DocumentFormat): DocumentAdapter | null {
    return this.adapters.get(format) ?? null;
  }

  public capabilitiesFor(format: DocumentFormat): DocumentCapabilities {
    const adapter = this.adapters.get(format);
    return adapter ? adapter.capabilitiesFor(format) : getCapabilitiesForFormat(format);
  }

  public listAllCapabilities(): readonly DocumentCapabilities[] {
    return getAllFormatCapabilities();
  }

  public canConvert(sourceFormat: DocumentFormat, targetFormat: DocumentFormat): boolean {
    const caps = this.capabilitiesFor(sourceFormat);
    return caps.supportedExportFormats.includes(targetFormat);
  }

  public supportedInputsForPdfCreation(): readonly DocumentFormat[] {
    return this.registeredFormats().filter((fmt) => fmt !== 'pdf' && this.canConvert(fmt, 'pdf'));
  }

  public detect(bytes: Uint8Array, fileName?: string, mimeType?: string): FormatDetectionResult | null {
    const general = detectDocumentFormat(bytes, fileName, mimeType);
    if (general && this.adapters.has(general.format)) {
      return general;
    }
    for (const adapter of new Set(this.adapters.values())) {
      const hit = adapter.detect(bytes, fileName, mimeType);
      if (hit) return hit;
    }
    return null;
  }

  private withPreloadedBytes(source: DocumentSource, preloaded: Uint8Array): DocumentSource {
    let cached: Uint8Array | null = preloaded;
    return {
      id: source.id,
      uri: source.uri,
      displayName: source.displayName,
      mimeTypeHint: source.mimeTypeHint,
      sizeBytes: source.sizeBytes ?? preloaded.byteLength,
      permissions: source.permissions,
      getVersion: () => source.getVersion(),
      readBytes: async (token) => {
        token?.throwIfCancelled();
        if (!source.permissions.canRead) {
          throw new DocumentError('PERMISSION_DENIED', `Source "${source.displayName}" is not readable.`);
        }
        if (cached !== null) {
          const out = cached;
          cached = null;
          return out;
        }
        return source.readBytes(token);
      },
      writeBytes: source.writeBytes ? (bytes, opts) => source.writeBytes!(bytes, opts) : undefined,
      writeConflictCopy: source.writeConflictCopy
        ? (bytes, name, token) => source.writeConflictCopy!(bytes, name, token)
        : undefined,
    };
  }

  public async open(source: DocumentSource, options: OpenDocumentOptions = {}): Promise<DocumentSession> {
    options.cancellationToken?.throwIfCancelled();
    if (!source.permissions.canRead) {
      throw new DocumentError('PERMISSION_DENIED', `Source "${source.displayName}" is not readable.`);
    }
    const bytes = await source.readBytes(options.cancellationToken);
    const detection = this.detect(bytes, source.displayName, source.mimeTypeHint);
    if (!detection) {
      throw new DocumentError('UNSUPPORTED_FORMAT', `No adapter registered for "${source.displayName}".`);
    }
    const adapter = this.adapters.get(detection.format);
    if (!adapter) {
      throw new DocumentError('UNSUPPORTED_FORMAT', `No adapter registered for format "${detection.format}".`);
    }
    return adapter.open(this.withPreloadedBytes(source, bytes), options);
  }

  public async convert(request: ConversionRequest): Promise<ConversionResult> {
    request.cancellationToken?.throwIfCancelled();
    if (!request.source.permissions.canRead) {
      throw new DocumentError('PERMISSION_DENIED', `Source "${request.source.displayName}" is not readable.`);
    }
    const bytes = await request.source.readBytes(request.cancellationToken);
    const detection = this.detect(bytes, request.source.displayName, request.source.mimeTypeHint);
    if (!detection) {
      throw new DocumentError('UNSUPPORTED_FORMAT', `No adapter registered for "${request.source.displayName}".`);
    }
    const adapter = this.adapters.get(detection.format);
    if (!adapter) {
      throw new DocumentError('UNSUPPORTED_FORMAT', `No adapter registered for format "${detection.format}".`);
    }
    if (!adapter.capabilitiesFor(detection.format).supportedExportFormats.includes(request.targetFormat)) {
      throw new DocumentError(
        'CAPABILITY_UNSUPPORTED',
        `Converting "${detection.format}" to "${request.targetFormat}" is not supported.`
      );
    }
    return adapter.convert({
      ...request,
      source: this.withPreloadedBytes(request.source, bytes),
    });
  }
}
