/**
 * Unified Extended Format Document Adapter (PC-018).
 *
 * Implements the shared `DocumentAdapter` contract for the 8 quality-gated
 * PC-018 formats: RTF, ODT, ODS, ODP, EPUB, XML, JSON, and TSV.
 *
 * Zero new npm dependencies; zero cloud calls; honest read-only vs editable
 * capability declarations per format.
 */

import { getCapabilitiesForFormat } from '../capabilities.ts';
import {
  FORMAT_MIME_TYPES,
  buildFileVersion,
  detectDocumentFormat,
  replaceExtension,
  reportProgress,
  saveWithConflictHandling,
} from '../runtime.ts';
import {
  DocumentError,
  type CancellationToken,
  type ConversionRequest,
  type ConversionResult,
  type DocumentAdapter,
  type DocumentCapabilities,
  type DocumentEditOperation,
  type DocumentEditor,
  type DocumentExporter,
  type DocumentFormat,
  type DocumentPermissions,
  type DocumentPreviewRequest,
  type DocumentPreviewResult,
  type DocumentSaveOptions,
  type DocumentSaveResult,
  type DocumentSearchHit,
  type DocumentSearchOptions,
  type DocumentSession,
  type DocumentSource,
  type EditOutcome,
  type ExportOptions,
  type FileVersion,
  type FormatDetectionResult,
  type OpenDocumentOptions,
} from '../types.ts';
import {
  exportEpubToPdf,
  extractEpubPlainText,
  parseEpubBytes,
  type EpubDocument,
} from '../../formats/epubCodec.ts';
import {
  exportOdpToPdf,
  exportOdsSheetToCsv,
  exportOdsToPdf,
  exportOdtToPdf,
  extractOdpPlainText,
  extractOdsPlainText,
  extractOdtPlainText,
  parseOdpBytes,
  parseOdsBytes,
  parseOdtBytes,
  type OdpPresentation,
  type OdsWorkbook,
  type OdtDocument,
} from '../../formats/odfCodec.ts';
import {
  exportRtfToPdf,
  extractRtfPlainText,
  parseRtfBytes,
  serializeRtfBytes,
  type RtfDocument,
} from '../../formats/rtfCodec.ts';
import {
  extractXmlPlainText,
  jsonArrayToCsv,
  parseTsvRows,
  renderMonospaceTextToPdf,
  tsvToCsv,
  validateJsonText,
  validateSafeXml,
} from '../../formats/structuredTextCodec.ts';

export type ExtendedFormat = 'rtf' | 'odt' | 'ods' | 'odp' | 'epub' | 'xml' | 'json' | 'tsv';

const EXTENDED_FORMATS: readonly ExtendedFormat[] = [
  'rtf',
  'odt',
  'ods',
  'odp',
  'epub',
  'xml',
  'json',
  'tsv',
];

const MAX_EXTENDED_BYTES = 50 * 1024 * 1024;
const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8', { fatal: false });

class ExtendedDocumentSession implements DocumentSession {
  public readonly sessionId: string;
  public readonly source: DocumentSource;
  public readonly format: ExtendedFormat;
  public readonly capabilities: DocumentCapabilities;
  public readonly permissions: DocumentPermissions;
  public readonly editor: DocumentEditor | null;
  public readonly exporter: DocumentExporter;

  private _rawBytes: Uint8Array;
  private _text: string;
  private _title: string;
  private _unitCount: number;
  private _metadata: Record<string, string | number | boolean>;
  private _warnings: string[];
  private _parsedOdt?: OdtDocument;
  private _parsedOds?: OdsWorkbook;
  private _parsedOdp?: OdpPresentation;
  private _parsedEpub?: EpubDocument;
  private _parsedRtf?: RtfDocument;
  private _version: FileVersion;
  private _baseVersion: FileVersion;
  private _dirty = false;
  private _closed = false;
  private readonly undoStack: Array<{ text: string; version: FileVersion }> = [];
  private readonly redoStack: Array<{ text: string; version: FileVersion }> = [];

  constructor(params: {
    sessionId: string;
    source: DocumentSource;
    format: ExtendedFormat;
    rawBytes: Uint8Array;
    text: string;
    title: string;
    unitCount: number;
    metadata: Record<string, string | number | boolean>;
    warnings: string[];
    parsedOdt?: OdtDocument;
    parsedOds?: OdsWorkbook;
    parsedOdp?: OdpPresentation;
    parsedEpub?: EpubDocument;
    parsedRtf?: RtfDocument;
    version: FileVersion;
    readOnly: boolean;
  }) {
    this.sessionId = params.sessionId;
    this.source = params.source;
    this.format = params.format;
    this.capabilities = getCapabilitiesForFormat(params.format);
    this._rawBytes = params.rawBytes.slice();
    this._text = params.text;
    this._title = params.title;
    this._unitCount = params.unitCount;
    this._metadata = params.metadata;
    this._warnings = [...params.warnings];
    this._parsedOdt = params.parsedOdt;
    this._parsedOds = params.parsedOds;
    this._parsedOdp = params.parsedOdp;
    this._parsedEpub = params.parsedEpub;
    this._parsedRtf = params.parsedRtf;
    this._version = params.version;
    this._baseVersion = params.version;

    const editableFormat =
      this.format === 'xml' || this.format === 'json' || this.format === 'tsv' || this.format === 'rtf';
    this.permissions = {
      ...params.source.permissions,
      canWrite: params.source.permissions.canWrite && !params.readOnly && editableFormat,
      canModifyAnnotations: false,
    };

    const session = this;
    this.editor = this.permissions.canWrite
      ? {
          get canUndo() {
            return session.undoStack.length > 0;
          },
          get canRedo() {
            return session.redoStack.length > 0;
          },
          canApply(op: DocumentEditOperation): boolean {
            return (
              !session._closed &&
              session.permissions.canWrite &&
              (op.type === 'replace_text' || op.type === 'append_text' || op.type === 'replace_range')
            );
          },
          async apply(op: DocumentEditOperation, token?: CancellationToken): Promise<EditOutcome> {
            session.assertOpen();
            token?.throwIfCancelled();
            if (!this.canApply(op)) {
              throw new DocumentError(
                'CAPABILITY_UNSUPPORTED',
                `Operation "${op.type}" is not supported on ${session.format.toUpperCase()}.`
              );
            }
            let nextText = session._text;
            if (op.type === 'replace_text') {
              nextText = op.content;
            } else if (op.type === 'append_text') {
              nextText = `${session._text}${op.text}`;
            } else if (op.type === 'replace_range') {
              if (
                !Number.isInteger(op.start) ||
                !Number.isInteger(op.end) ||
                op.start < 0 ||
                op.end < op.start ||
                op.end > session._text.length
              ) {
                throw new DocumentError('CORRUPTED_INPUT', `Invalid replace_range bounds [${op.start}, ${op.end}].`, {
                  recoverable: true,
                });
              }
              nextText = `${session._text.slice(0, op.start)}${op.replacement}${session._text.slice(op.end)}`;
            }

            const opWarnings: string[] = [];
            if (session.format === 'xml') {
              const check = validateSafeXml(nextText);
              if (check.securityBlocked) {
                throw new DocumentError('CORRUPTED_INPUT', check.error ?? 'Unsafe XML rejected.');
              }
              if (!check.wellFormed && check.error) opWarnings.push(check.error);
            } else if (session.format === 'json') {
              const check = validateJsonText(nextText);
              if (!check.valid && check.error) opWarnings.push(check.error);
            }

            const encoded = encoder.encode(nextText);
            if (encoded.byteLength > MAX_EXTENDED_BYTES) {
              throw new DocumentError('RESOURCE_LIMIT_EXCEEDED', 'Document exceeds safety size limit.');
            }
            session.undoStack.push({ text: session._text, version: session._version });
            session.redoStack.length = 0;
            session._text = nextText;
            session._unitCount = Math.max(1, nextText.split(/\r?\n/).length);
            session._version = await buildFileVersion(encoded, session._version.revision + 1);
            session._dirty = true;
            return {
              applied: true,
              description: `Applied ${op.type}`,
              version: session._version,
              warnings: opWarnings,
            };
          },
          async undo(): Promise<boolean> {
            session.assertOpen();
            const prev = session.undoStack.pop();
            if (!prev) return false;
            session.redoStack.push({ text: session._text, version: session._version });
            session._text = prev.text;
            session._version = prev.version;
            session._dirty = session.undoStack.length > 0;
            return true;
          },
          async redo(): Promise<boolean> {
            session.assertOpen();
            const next = session.redoStack.pop();
            if (!next) return false;
            session.undoStack.push({ text: session._text, version: session._version });
            session._text = next.text;
            session._version = next.version;
            session._dirty = true;
            return true;
          },
        }
      : null;

    this.exporter = {
      supportedFormats: this.capabilities.supportedExportFormats,
      async export(targetFormat: DocumentFormat, options?: ExportOptions): Promise<ConversionResult> {
        session.assertOpen();
        options?.cancellationToken?.throwIfCancelled();
        if (!session.capabilities.supportedExportFormats.includes(targetFormat)) {
          throw new DocumentError(
            'CAPABILITY_UNSUPPORTED',
            `Cannot export ${session.format.toUpperCase()} to "${targetFormat}".`
          );
        }
        const title = options?.title ?? session._title;

        // Identity export (original bytes when unmodified)
        if (targetFormat === session.format) {
          const outBytes =
            session._dirty && session.format === 'rtf'
              ? serializeRtfBytes({
                  title,
                  paragraphs: session._text.split('\n').map((line) => ({ runs: [{ text: line }] })),
                  warnings: [],
                  unsupportedFeatures: [],
                })
              : session._dirty
                ? encoder.encode(session._text)
                : session._rawBytes.slice();
          return {
            sourceFormat: session.format,
            targetFormat,
            mimeType: FORMAT_MIME_TYPES[targetFormat],
            bytes: outBytes,
            suggestedFileName: session.source.displayName,
            unitCount: session._unitCount,
            truncatedUnits: [],
            warnings: session._dirty && session.format === 'rtf'
              ? ['Re-saved RTF contains simplified paragraph formatting.']
              : [],
          };
        }

        if (targetFormat === 'txt') {
          const txt = session.format === 'xml' ? extractXmlPlainText(session._text) : session._text;
          return {
            sourceFormat: session.format,
            targetFormat: 'txt',
            mimeType: FORMAT_MIME_TYPES.txt,
            bytes: encoder.encode(txt),
            suggestedFileName: replaceExtension(session.source.displayName, 'txt'),
            unitCount: session._unitCount,
            truncatedUnits: [],
            warnings: [...session._warnings],
          };
        }

        if (targetFormat === 'csv') {
          let csv = '';
          const warns = [...session._warnings];
          if (session.format === 'ods' && session._parsedOds) {
            const sheet = session._parsedOds.sheets[0];
            csv = sheet ? exportOdsSheetToCsv(sheet) : '';
            if (session._parsedOds.sheets.length > 1) {
              warns.push(`Exported first sheet "${sheet?.name ?? 'Sheet1'}" of ${session._parsedOds.sheets.length}.`);
            }
          } else if (session.format === 'json') {
            csv = jsonArrayToCsv(session._text);
          } else if (session.format === 'tsv') {
            csv = tsvToCsv(session._text);
          }
          return {
            sourceFormat: session.format,
            targetFormat: 'csv',
            mimeType: FORMAT_MIME_TYPES.csv,
            bytes: encoder.encode(csv),
            suggestedFileName: replaceExtension(session.source.displayName, 'csv'),
            unitCount: csv ? csv.split(/\r?\n/).length : 0,
            truncatedUnits: [],
            warnings: warns,
          };
        }

        if (targetFormat === 'pdf') {
          reportProgress(options?.onProgress, 0.4, `Exporting ${session.format.toUpperCase()} to PDF`);
          let res: { bytes: Uint8Array; pageCount: number };
          if (session.format === 'rtf' && session._parsedRtf && !session._dirty) {
            res = await exportRtfToPdf(session._parsedRtf, { title });
          } else if (session.format === 'odt' && session._parsedOdt) {
            res = await exportOdtToPdf(session._parsedOdt, { title });
          } else if (session.format === 'ods' && session._parsedOds) {
            res = await exportOdsToPdf(session._parsedOds, { title });
          } else if (session.format === 'odp' && session._parsedOdp) {
            res = await exportOdpToPdf(session._parsedOdp, { title });
          } else if (session.format === 'epub' && session._parsedEpub) {
            res = await exportEpubToPdf(session._parsedEpub, { title });
          } else {
            res = await renderMonospaceTextToPdf({ title, text: session._text });
          }
          reportProgress(options?.onProgress, 1, 'Conversion complete');
          return {
            sourceFormat: session.format,
            targetFormat: 'pdf',
            mimeType: FORMAT_MIME_TYPES.pdf,
            bytes: res.bytes,
            suggestedFileName: replaceExtension(session.source.displayName, 'pdf'),
            unitCount: res.pageCount,
            truncatedUnits: [],
            warnings: [...session._warnings],
          };
        }

        throw new DocumentError(
          'CAPABILITY_UNSUPPORTED',
          `Export from ${session.format.toUpperCase()} to ${targetFormat.toUpperCase()} is not supported.`
        );
      },
    };
  }

  public get version(): FileVersion {
    return this._version;
  }
  public get isDirty(): boolean {
    return this._dirty;
  }
  public get isClosed(): boolean {
    return this._closed;
  }
  public get unitCount(): number {
    return this._unitCount;
  }

  private assertOpen(): void {
    if (this._closed) {
      throw new DocumentError('SESSION_CLOSED', `Extended session "${this.sessionId}" is closed.`);
    }
  }

  public async preview(request: DocumentPreviewRequest = {}): Promise<DocumentPreviewResult> {
    this.assertOpen();
    request.cancellationToken?.throwIfCancelled();
    return {
      format: this.format,
      title: this._title,
      unitCount: this._unitCount,
      unitIndex: Math.max(0, Math.min(request.unitIndex ?? 0, Math.max(0, this._unitCount - 1))),
      textSnippet: this._text.slice(0, request.maxChars ?? 1200),
      metadata: { ...this._metadata },
      warnings: [...this._warnings],
    };
  }

  public async search(query: string, options: DocumentSearchOptions = {}): Promise<DocumentSearchHit[]> {
    this.assertOpen();
    options.cancellationToken?.throwIfCancelled();
    const q = options.caseSensitive ? query : query.toLowerCase();
    if (!q) return [];
    const lines = this._text.split(/\r?\n/);
    const hits: DocumentSearchHit[] = [];
    const maxHits = options.maxHits ?? 200;

    for (let i = 0; i < lines.length && hits.length < maxHits; i++) {
      const hay = options.caseSensitive ? lines[i]! : lines[i]!.toLowerCase();
      let idx = 0;
      while (idx < hay.length && hits.length < maxHits) {
        const found = hay.indexOf(q, idx);
        if (found === -1) break;
        hits.push({
          unitIndex: i,
          offset: found,
          length: q.length,
          snippet: lines[i]!.slice(Math.max(0, found - 24), found + q.length + 24),
        });
        idx = found + Math.max(1, q.length);
      }
    }
    return hits;
  }

  public async save(options: DocumentSaveOptions = {}): Promise<DocumentSaveResult> {
    this.assertOpen();
    options.cancellationToken?.throwIfCancelled();
    if (!this.permissions.canWrite) {
      throw new DocumentError('PERMISSION_DENIED', `${this.format.toUpperCase()} session is read-only.`);
    }
    if (!this._dirty) {
      return {
        status: 'saved_no_changes',
        version: this._version,
        targetUri: this.source.uri,
        warnings: [],
      };
    }
    const bytes =
      this.format === 'rtf'
        ? serializeRtfBytes({
            title: this._title,
            paragraphs: this._text.split('\n').map((line) => ({ runs: [{ text: line }] })),
            warnings: [],
            unsupportedFeatures: [],
          })
        : encoder.encode(this._text);
    const result = await saveWithConflictHandling(this.source, bytes, this._baseVersion, options);
    if (result.status === 'saved') {
      this._rawBytes = bytes.slice();
      this._version = result.version;
      this._baseVersion = result.version;
      this._dirty = false;
      this.undoStack.length = 0;
      this.redoStack.length = 0;
    }
    return result;
  }

  public releaseMemory(): void {
    // Bounded decoded strings only.
  }

  public async close(): Promise<void> {
    this._closed = true;
    this.undoStack.length = 0;
    this.redoStack.length = 0;
    this._rawBytes = new Uint8Array(0);
  }
}

export class ExtendedDocumentAdapter implements DocumentAdapter {
  public readonly adapterId = 'pdfcraft-extended-adapter';
  public readonly supportedFormats: readonly DocumentFormat[] = EXTENDED_FORMATS;
  private sessionSeq = 1;

  public detect(bytes: Uint8Array, fileName?: string, mimeType?: string): FormatDetectionResult | null {
    const res = detectDocumentFormat(bytes, fileName, mimeType);
    if (!res) return null;
    return this.supportedFormats.includes(res.format) ? res : null;
  }

  public capabilitiesFor(format: DocumentFormat): DocumentCapabilities {
    if (!this.supportedFormats.includes(format)) {
      throw new DocumentError('UNSUPPORTED_FORMAT', `ExtendedDocumentAdapter does not handle "${format}".`);
    }
    return getCapabilitiesForFormat(format);
  }

  public async open(source: DocumentSource, options: OpenDocumentOptions = {}): Promise<DocumentSession> {
    options.cancellationToken?.throwIfCancelled();
    const bytes = await source.readBytes(options.cancellationToken);
    if (bytes.byteLength === 0) {
      throw new DocumentError('CORRUPTED_INPUT', `"${source.displayName}" is empty (0 bytes).`);
    }
    if (bytes.byteLength > MAX_EXTENDED_BYTES) {
      throw new DocumentError('RESOURCE_LIMIT_EXCEEDED', `"${source.displayName}" exceeds the 50 MB size limit.`);
    }
    const detection = this.detect(bytes, source.displayName, source.mimeTypeHint);
    if (!detection) {
      throw new DocumentError('UNSUPPORTED_FORMAT', `Cannot identify extended format for "${source.displayName}".`);
    }
    const format = detection.format as ExtendedFormat;
    const version = await source.getVersion();

    try {
      if (format === 'rtf') {
        const parsed = parseRtfBytes(bytes, source.displayName);
        return new ExtendedDocumentSession({
          sessionId: `ext-${this.sessionSeq++}`,
          source,
          format,
          rawBytes: bytes,
          text: extractRtfPlainText(parsed),
          title: parsed.title,
          unitCount: parsed.paragraphs.length,
          metadata: { paragraphs: parsed.paragraphs.length },
          warnings: [...parsed.warnings],
          parsedRtf: parsed,
          version,
          readOnly: options.readOnly ?? false,
        });
      }
      if (format === 'odt') {
        const parsed = await parseOdtBytes(bytes, source.displayName);
        return new ExtendedDocumentSession({
          sessionId: `ext-${this.sessionSeq++}`,
          source,
          format,
          rawBytes: bytes,
          text: extractOdtPlainText(parsed),
          title: parsed.metadata.title,
          unitCount: Math.max(1, parsed.blocks.length),
          metadata: { blocks: parsed.blocks.length, hasMacros: parsed.hasMacros },
          warnings: [...parsed.warnings],
          parsedOdt: parsed,
          version,
          readOnly: true,
        });
      }
      if (format === 'ods') {
        const parsed = await parseOdsBytes(bytes, source.displayName);
        return new ExtendedDocumentSession({
          sessionId: `ext-${this.sessionSeq++}`,
          source,
          format,
          rawBytes: bytes,
          text: extractOdsPlainText(parsed),
          title: parsed.metadata.title,
          unitCount: Math.max(1, parsed.sheets.length),
          metadata: { sheets: parsed.sheets.length, hasMacros: parsed.hasMacros },
          warnings: [...parsed.warnings],
          parsedOds: parsed,
          version,
          readOnly: true,
        });
      }
      if (format === 'odp') {
        const parsed = await parseOdpBytes(bytes, source.displayName);
        return new ExtendedDocumentSession({
          sessionId: `ext-${this.sessionSeq++}`,
          source,
          format,
          rawBytes: bytes,
          text: extractOdpPlainText(parsed),
          title: parsed.metadata.title,
          unitCount: Math.max(1, parsed.slides.length),
          metadata: { slides: parsed.slides.length, hasMacros: parsed.hasMacros },
          warnings: [...parsed.warnings],
          parsedOdp: parsed,
          version,
          readOnly: true,
        });
      }
      if (format === 'epub') {
        const parsed = await parseEpubBytes(bytes, source.displayName);
        return new ExtendedDocumentSession({
          sessionId: `ext-${this.sessionSeq++}`,
          source,
          format,
          rawBytes: bytes,
          text: extractEpubPlainText(parsed),
          title: parsed.metadata.title,
          unitCount: Math.max(1, parsed.chapters.length),
          metadata: {
            chapters: parsed.chapters.length,
            author: parsed.metadata.creator ?? '',
            language: parsed.metadata.language ?? '',
          },
          warnings: [...parsed.warnings],
          parsedEpub: parsed,
          version,
          readOnly: true,
        });
      }
      if (format === 'xml') {
        const text = decoder.decode(bytes);
        const check = validateSafeXml(text);
        if (check.securityBlocked) {
          throw new DocumentError('CORRUPTED_INPUT', check.error ?? 'Blocked unsafe XML.', { recoverable: false });
        }
        return new ExtendedDocumentSession({
          sessionId: `ext-${this.sessionSeq++}`,
          source,
          format,
          rawBytes: bytes,
          text,
          title: source.displayName,
          unitCount: Math.max(1, text.split(/\r?\n/).length),
          metadata: {
            rootTag: check.rootTag ?? '',
            elements: check.elementCount,
            wellFormed: check.wellFormed,
          },
          warnings: !check.wellFormed && check.error ? [check.error] : [],
          version,
          readOnly: options.readOnly ?? false,
        });
      }
      if (format === 'json') {
        const text = decoder.decode(bytes);
        const check = validateJsonText(text);
        return new ExtendedDocumentSession({
          sessionId: `ext-${this.sessionSeq++}`,
          source,
          format,
          rawBytes: bytes,
          text,
          title: source.displayName,
          unitCount: Math.max(1, text.split(/\r?\n/).length),
          metadata: {
            valid: check.valid,
            kind: check.kind,
            topLevelCount: check.topLevelCount,
            maxDepth: check.maxDepth,
          },
          warnings: !check.valid && check.error ? [check.error] : [],
          version,
          readOnly: options.readOnly ?? false,
        });
      }
      // TSV
      const text = decoder.decode(bytes);
      const rows = parseTsvRows(text);
      return new ExtendedDocumentSession({
        sessionId: `ext-${this.sessionSeq++}`,
        source,
        format: 'tsv',
        rawBytes: bytes,
        text,
        title: source.displayName,
        unitCount: Math.max(1, rows.length),
        metadata: { rows: rows.length, cols: rows[0]?.length ?? 0 },
        warnings: [],
        version,
        readOnly: options.readOnly ?? false,
      });
    } catch (err) {
      if (err instanceof DocumentError) throw err;
      throw new DocumentError(
        'CORRUPTED_INPUT',
        err instanceof Error ? err.message : `Failed to parse ${format.toUpperCase()} document.`,
        { recoverable: false, cause: err }
      );
    }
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
