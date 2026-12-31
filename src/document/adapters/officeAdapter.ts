import { getCapabilitiesForFormat } from '../capabilities.ts';
import {
  FORMAT_MIME_TYPES,
  detectDocumentFormat,
  isOleCompoundFile,
  scanZipEntryNames,
} from '../runtime.ts';
import {
  DocumentError,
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

type OfficeFormat = 'docx' | 'xlsx' | 'pptx';

/**
 * Honest baseline OOXML adapter for DOCX, XLSX, and PPTX.
 *
 * Explicitly does NOT claim editing, full content search, annotations, or
 * Office->PDF conversion until the pure-Rust `crates/office` engine (PC-014)
 * or optional companion plugin lands. Inspects container entries safely
 * without inflating compressed payloads (immune to ZIP bombs / VBA macros).
 */
class OfficeDocumentSession implements DocumentSession {
  public readonly sessionId: string;
  public readonly source: DocumentSource;
  public readonly format: OfficeFormat;
  public readonly capabilities: DocumentCapabilities;
  public readonly permissions: DocumentPermissions;
  public readonly version: FileVersion;
  public readonly isDirty = false;
  public readonly editor = null; // Honest: no native Office editing yet.
  public readonly exporter: DocumentExporter;

  private readonly bytes: Uint8Array;
  private readonly entryNames: readonly string[];
  private readonly encrypted: boolean;
  private _closed = false;

  constructor(params: {
    sessionId: string;
    source: DocumentSource;
    format: OfficeFormat;
    bytes: Uint8Array;
    entryNames: readonly string[];
    encrypted: boolean;
    version: FileVersion;
  }) {
    this.sessionId = params.sessionId;
    this.source = params.source;
    this.format = params.format;
    this.capabilities = getCapabilitiesForFormat(params.format);
    this.bytes = params.bytes.slice();
    this.entryNames = params.entryNames;
    this.encrypted = params.encrypted;
    this.version = params.version;
    this.permissions = {
      ...params.source.permissions,
      canWrite: false,
      canModifyAnnotations: false,
    };

    const session = this;
    this.exporter = {
      supportedFormats: [this.format],
      async export(targetFormat: DocumentFormat, options?: ExportOptions): Promise<ConversionResult> {
        session.assertOpen();
        options?.cancellationToken?.throwIfCancelled();
        if (targetFormat !== session.format) {
          throw new DocumentError(
            'CAPABILITY_UNSUPPORTED',
            `${session.format.toUpperCase()} conversion to "${targetFormat}" is not yet implemented (requires crates/office).`
          );
        }
        return {
          sourceFormat: session.format,
          targetFormat: session.format,
          mimeType: FORMAT_MIME_TYPES[session.format],
          bytes: session.bytes.slice(),
          suggestedFileName: session.source.displayName,
          truncatedUnits: [],
          warnings: [],
        };
      },
    };
  }

  public get isClosed(): boolean {
    return this._closed;
  }

  public get unitCount(): number {
    return this.entryNames.length;
  }

  private assertOpen(): void {
    if (this._closed) {
      throw new DocumentError('SESSION_CLOSED', `Office session "${this.sessionId}" is closed.`);
    }
  }

  public async preview(request: DocumentPreviewRequest = {}): Promise<DocumentPreviewResult> {
    this.assertOpen();
    request.cancellationToken?.throwIfCancelled();
    const hasMacros = this.entryNames.some((n) => n.toLowerCase().includes('vbaproject.bin'));
    const warnings = [
      'Container inspection only; native Office editing and PDF conversion require crates/office (PC-014).',
    ];
    if (hasMacros) {
      warnings.push('Macro payload detected and blocked (macros are never executed).');
    }
    return {
      format: this.format,
      title: this.source.displayName,
      unitCount: this.entryNames.length,
      unitIndex: 0,
      textSnippet: this.entryNames.slice(0, 20).join('\n').slice(0, request.maxChars ?? 600),
      metadata: {
        encrypted: this.encrypted,
        entryCount: this.entryNames.length,
        hasMacros,
        macrosExecuted: false,
      },
      warnings,
    };
  }

  public async search(_query: string, _options?: DocumentSearchOptions): Promise<DocumentSearchHit[]> {
    this.assertOpen();
    throw new DocumentError(
      'CAPABILITY_UNSUPPORTED',
      `Full-text search is not yet implemented for ${this.format.toUpperCase()} documents.`
    );
  }

  public async save(): Promise<DocumentSaveResult> {
    this.assertOpen();
    return {
      status: 'saved_no_changes',
      version: this.version,
      targetUri: this.source.uri,
      warnings: ['Office sessions are read-only in this baseline.'],
    };
  }

  public releaseMemory(): void {
    // Nothing additional cached.
  }

  public async close(): Promise<void> {
    this._closed = true;
  }
}

export class OfficeDocumentAdapter implements DocumentAdapter {
  public readonly adapterId = 'pdfcraft-office-adapter';
  public readonly supportedFormats: readonly DocumentFormat[] = ['docx', 'xlsx', 'pptx'];
  private sessionSeq = 1;

  public detect(bytes: Uint8Array, fileName?: string, mimeType?: string): FormatDetectionResult | null {
    const res = detectDocumentFormat(bytes, fileName, mimeType);
    if (!res) return null;
    return this.supportedFormats.includes(res.format) ? res : null;
  }

  public capabilitiesFor(format: DocumentFormat): DocumentCapabilities {
    if (!this.supportedFormats.includes(format)) {
      throw new DocumentError('UNSUPPORTED_FORMAT', `OfficeDocumentAdapter does not handle "${format}".`);
    }
    return getCapabilitiesForFormat(format);
  }

  public async open(source: DocumentSource, options: OpenDocumentOptions = {}): Promise<DocumentSession> {
    options.cancellationToken?.throwIfCancelled();
    const bytes = await source.readBytes(options.cancellationToken);
    const detection = this.detect(bytes, source.displayName, source.mimeTypeHint);
    if (!detection) {
      throw new DocumentError('CORRUPTED_INPUT', `"${source.displayName}" is not a recognized OOXML Office file.`);
    }
    const encrypted = detection.maybeEncrypted || isOleCompoundFile(bytes);
    if (encrypted) {
      if (!options.password) {
        throw new DocumentError(
          'PASSWORD_REQUIRED',
          `"${source.displayName}" appears to be password-protected. Unlocking Office encryption is not yet supported.`,
          { recoverable: false }
        );
      }
      throw new DocumentError(
        'CAPABILITY_UNSUPPORTED',
        `Unlocking password-protected Office files ("${source.displayName}") is not yet supported.`,
        { recoverable: false }
      );
    }
    const entries = scanZipEntryNames(bytes);
    const version = await source.getVersion();
    return new OfficeDocumentSession({
      sessionId: `office-session-${this.sessionSeq++}`,
      source,
      format: detection.format as OfficeFormat,
      bytes,
      entryNames: entries,
      encrypted,
      version,
    });
  }

  public async convert(request: ConversionRequest): Promise<ConversionResult> {
    throw new DocumentError(
      'CAPABILITY_UNSUPPORTED',
      `Converting Office documents to "${request.targetFormat}" is not yet implemented (requires crates/office / PC-014).`
    );
  }
}
