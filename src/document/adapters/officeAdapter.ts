import { getCapabilitiesForFormat } from '../capabilities.ts';
import { exportDocxToPdf, parseDocxBytes } from '../../docx/docxCodec.ts';
import { extractDocxPlainText } from '../../docx/docxModel.ts';
import { parseXlsxBytes } from '../../xlsx/xlsxCodec.ts';
import { exportSheetToCsv, extractWorkbookPlainText } from '../../xlsx/xlsxModel.ts';
import { exportXlsxToPdf } from '../../xlsx/xlsxPdfExport.ts';
import { parsePptxBytes } from '../../pptx/pptxCodec.ts';
import { extractPresentationPlainText } from '../../pptx/pptxModel.ts';
import { exportPptxToPdf } from '../../pptx/pptxPdfExport.ts';
import {
  FORMAT_MIME_TYPES,
  detectDocumentFormat,
  isOleCompoundFile,
  replaceExtension,
  reportProgress,
  scanZipEntryNames,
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
  type ProgressCallback,
} from '../types.ts';

type OfficeFormat = 'docx' | 'xlsx' | 'pptx';

async function convertOfficeBytes(params: {
  sourceFormat: OfficeFormat;
  targetFormat: DocumentFormat;
  bytes: Uint8Array;
  displayName: string;
  cancellationToken?: CancellationToken;
  onProgress?: ProgressCallback;
}): Promise<ConversionResult> {
  const { sourceFormat, targetFormat, bytes, displayName, cancellationToken, onProgress } = params;
  cancellationToken?.throwIfCancelled();

  if (targetFormat === sourceFormat) {
    reportProgress(onProgress, 0.5, `Preserving original ${sourceFormat.toUpperCase()}`);
    cancellationToken?.throwIfCancelled();
    reportProgress(onProgress, 1, 'Ready');
    return {
      sourceFormat,
      targetFormat: sourceFormat,
      mimeType: FORMAT_MIME_TYPES[sourceFormat],
      bytes: bytes.slice(),
      suggestedFileName: displayName,
      truncatedUnits: [],
      warnings: [],
    };
  }

  if (targetFormat === 'pdf' && sourceFormat === 'docx') {
    reportProgress(onProgress, 0.15, 'Parsing DOCX structure');
    const parsed = await parseDocxBytes(bytes);
    cancellationToken?.throwIfCancelled();
    reportProgress(onProgress, 0.55, 'Rendering PDF pages');
    const pdfBytes = await exportDocxToPdf(parsed);
    cancellationToken?.throwIfCancelled();
    reportProgress(onProgress, 1, 'PDF export complete');
    return {
      sourceFormat: 'docx',
      targetFormat: 'pdf',
      mimeType: FORMAT_MIME_TYPES.pdf,
      bytes: pdfBytes,
      suggestedFileName: replaceExtension(displayName, 'pdf'),
      truncatedUnits: [],
      warnings: parsed.warnings.map((w) => w.message),
    };
  }

  if (targetFormat === 'pdf' && sourceFormat === 'xlsx') {
    reportProgress(onProgress, 0.15, 'Parsing XLSX workbook');
    const parsed = await parseXlsxBytes(bytes);
    cancellationToken?.throwIfCancelled();
    reportProgress(onProgress, 0.55, `Rendering ${parsed.sheets.length} worksheet(s) to PDF`);
    const pdfBytes = await exportXlsxToPdf(parsed);
    cancellationToken?.throwIfCancelled();
    reportProgress(onProgress, 1, 'PDF export complete');
    return {
      sourceFormat: 'xlsx',
      targetFormat: 'pdf',
      mimeType: FORMAT_MIME_TYPES.pdf,
      bytes: pdfBytes,
      suggestedFileName: replaceExtension(displayName, 'pdf'),
      unitCount: parsed.sheets.length,
      truncatedUnits: [],
      warnings: parsed.warnings.map((w) => w.message),
    };
  }

  if (targetFormat === 'csv' && sourceFormat === 'xlsx') {
    reportProgress(onProgress, 0.25, 'Parsing XLSX workbook');
    const parsed = await parseXlsxBytes(bytes);
    cancellationToken?.throwIfCancelled();
    const activeSheet = parsed.sheets[0];
    reportProgress(onProgress, 0.7, 'Serializing CSV rows');
    const csvText = activeSheet ? exportSheetToCsv(activeSheet) : '';
    cancellationToken?.throwIfCancelled();
    reportProgress(onProgress, 1, 'CSV export complete');
    return {
      sourceFormat: 'xlsx',
      targetFormat: 'csv',
      mimeType: FORMAT_MIME_TYPES.csv,
      bytes: new TextEncoder().encode(csvText),
      suggestedFileName: replaceExtension(displayName, 'csv'),
      unitCount: 1,
      truncatedUnits: parsed.sheets.length > 1 ? parsed.sheets.slice(1).map((_, i) => i + 1) : [],
      warnings:
        parsed.sheets.length > 1
          ? [`CSV exports only the first worksheet ("${activeSheet?.name ?? 'Sheet1'}").`]
          : [],
    };
  }

  if (targetFormat === 'pdf' && sourceFormat === 'pptx') {
    reportProgress(onProgress, 0.15, 'Parsing PPTX slides & masters');
    const parsed = await parsePptxBytes(bytes);
    cancellationToken?.throwIfCancelled();
    reportProgress(onProgress, 0.55, `Rendering ${parsed.slides.length} slide(s) to PDF`);
    const exported = await exportPptxToPdf(parsed);
    cancellationToken?.throwIfCancelled();
    reportProgress(onProgress, 1, 'PDF export complete');
    return {
      sourceFormat: 'pptx',
      targetFormat: 'pdf',
      mimeType: FORMAT_MIME_TYPES.pdf,
      bytes: exported.bytes,
      suggestedFileName: replaceExtension(displayName, 'pdf'),
      unitCount: parsed.slides.length,
      truncatedUnits: [],
      warnings: [...parsed.warnings, ...exported.warnings].map((w) => w.message),
    };
  }

  throw new DocumentError(
    'CAPABILITY_UNSUPPORTED',
    `${sourceFormat.toUpperCase()} conversion to "${targetFormat}" is not supported.`
  );
}

/**
 * OOXML adapter for DOCX (PC-013), XLSX (PC-014), and PPTX (PC-015) native editing,
 * preview, search, background conversion, and PDF export.
 */
class OfficeDocumentSession implements DocumentSession {
  public readonly sessionId: string;
  public readonly source: DocumentSource;
  public readonly format: OfficeFormat;
  public readonly capabilities: DocumentCapabilities;
  public readonly permissions: DocumentPermissions;
  public readonly version: FileVersion;
  public readonly isDirty = false;
  public readonly editor = null; // Full interactive editing is handled by Docx/Xlsx/PptxEditorWorkspace.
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
      canWrite: Boolean(params.source.permissions.canWrite),
      canModifyAnnotations: false,
    };

    const session = this;
    this.exporter = {
      supportedFormats:
        this.format === 'docx'
          ? ['docx', 'pdf']
          : this.format === 'xlsx'
            ? ['xlsx', 'pdf', 'csv']
            : ['pptx', 'pdf'],
      async export(targetFormat: DocumentFormat, options?: ExportOptions): Promise<ConversionResult> {
        session.assertOpen();
        return convertOfficeBytes({
          sourceFormat: session.format,
          targetFormat,
          bytes: session.bytes,
          displayName: session.source.displayName,
          cancellationToken: options?.cancellationToken,
          onProgress: options?.onProgress,
        });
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
    const warnings: string[] = [];
    if (hasMacros) {
      warnings.push('Macro payload detected and blocked (macros are never executed).');
    }

    let textSnippet = this.entryNames.slice(0, 20).join('\n').slice(0, request.maxChars ?? 600);
    if (this.format === 'docx') {
      try {
        const parsed = await parseDocxBytes(this.bytes);
        textSnippet = extractDocxPlainText(parsed).slice(0, request.maxChars ?? 600);
        for (const w of parsed.warnings) warnings.push(w.message);
      } catch {
        // Fallback to entry names for header-only synthetic containers
      }
    } else if (this.format === 'xlsx') {
      try {
        const parsed = await parseXlsxBytes(this.bytes);
        textSnippet = extractWorkbookPlainText(parsed).slice(0, request.maxChars ?? 600);
        for (const w of parsed.warnings) warnings.push(w.message);
      } catch {
        // Fallback to entry names for header-only synthetic containers
      }
    } else if (this.format === 'pptx') {
      try {
        const parsed = await parsePptxBytes(this.bytes);
        textSnippet = extractPresentationPlainText(parsed).slice(0, request.maxChars ?? 600);
        for (const w of parsed.warnings) warnings.push(w.message);
      } catch {
        // Fallback to entry names for header-only synthetic containers
      }
    }

    return {
      format: this.format,
      title: this.source.displayName,
      unitCount: this.entryNames.length,
      unitIndex: 0,
      textSnippet,
      metadata: {
        encrypted: this.encrypted,
        entryCount: this.entryNames.length,
        hasMacros,
        macrosExecuted: false,
      },
      warnings,
    };
  }

  public async search(query: string, options?: DocumentSearchOptions): Promise<DocumentSearchHit[]> {
    this.assertOpen();
    options?.cancellationToken?.throwIfCancelled();
    const fullText =
      this.format === 'docx'
        ? extractDocxPlainText(await parseDocxBytes(this.bytes))
        : this.format === 'xlsx'
          ? extractWorkbookPlainText(await parseXlsxBytes(this.bytes))
          : extractPresentationPlainText(await parsePptxBytes(this.bytes));
    const needle = options?.caseSensitive ? query : query.toLowerCase();
    const hay = options?.caseSensitive ? fullText : fullText.toLowerCase();
    if (!needle) return [];
    const hits: DocumentSearchHit[] = [];
    let pos = 0;
    while (pos <= hay.length - needle.length && hits.length < (options?.maxHits ?? 100)) {
      const idx = hay.indexOf(needle, pos);
      if (idx < 0) break;
      const start = Math.max(0, idx - 24);
      const end = Math.min(fullText.length, idx + needle.length + 24);
      hits.push({
        unitIndex: 0,
        offset: idx,
        length: needle.length,
        snippet: fullText.slice(start, end),
      });
      pos = idx + needle.length;
    }
    return hits;
  }

  public async save(): Promise<DocumentSaveResult> {
    this.assertOpen();
    return {
      status: 'saved_no_changes',
      version: this.version,
      targetUri: this.source.uri,
      warnings: [
        this.format === 'docx'
          ? 'Use DocxEditorWorkspace to apply and save native DOCX edits.'
          : this.format === 'xlsx'
            ? 'Use XlsxEditorWorkspace to apply and save native XLSX edits.'
            : 'Use PptxEditorWorkspace to apply and save native PPTX edits.',
      ],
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
    request.cancellationToken?.throwIfCancelled();
    reportProgress(request.onProgress, 0.05, 'Reading source document');
    const bytes = await request.source.readBytes(request.cancellationToken);
    const detection = this.detect(bytes, request.source.displayName, request.source.mimeTypeHint);
    if (!detection) {
      throw new DocumentError('CORRUPTED_INPUT', `"${request.source.displayName}" is not a recognized OOXML Office file.`);
    }
    if (detection.maybeEncrypted || isOleCompoundFile(bytes)) {
      throw new DocumentError(
        'PASSWORD_REQUIRED',
        `"${request.source.displayName}" appears to be password-protected. Unlocking Office encryption is not yet supported.`,
        { recoverable: false }
      );
    }
    return convertOfficeBytes({
      sourceFormat: detection.format as OfficeFormat,
      targetFormat: request.targetFormat,
      bytes,
      displayName: request.source.displayName,
      cancellationToken: request.cancellationToken,
      onProgress: request.onProgress,
    });
  }
}
