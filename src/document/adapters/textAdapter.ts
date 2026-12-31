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

export type TextFamilyFormat = 'txt' | 'csv' | 'markdown' | 'html';

export type TextToPdfConverter = (
  title: string,
  plainText: string,
  token?: CancellationToken
) => Promise<{ bytes: Uint8Array; pageCount: number }>;

function escapeHtml(raw: string): string {
  return raw
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

function markdownToSimpleHtml(md: string, title: string): string {
  const lines = md.split(/\r?\n/).map((line) => {
    if (line.startsWith('### ')) return `<h3>${escapeHtml(line.slice(4))}</h3>`;
    if (line.startsWith('## ')) return `<h2>${escapeHtml(line.slice(3))}</h2>`;
    if (line.startsWith('# ')) return `<h1>${escapeHtml(line.slice(2))}</h1>`;
    if (line.trim() === '') return '';
    return `<p>${escapeHtml(line)}</p>`;
  });
  return `<!doctype html><html><head><meta charset="utf-8"><title>${escapeHtml(title)}</title></head><body>${lines.join('\n')}</body></html>`;
}

function stripHtmlTags(html: string): string {
  // Never executes scripts; removes script/style blocks and tags strictly as plain text.
  return html
    .replace(/<script[\s\S]*?<\/script>/gi, ' ')
    .replace(/<style[\s\S]*?<\/style>/gi, ' ')
    .replace(/<[^>]+>/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

const MAX_TEXT_BYTES = 25 * 1024 * 1024;
const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8', { fatal: false });

class TextDocumentSession implements DocumentSession {
  public readonly sessionId: string;
  public readonly source: DocumentSource;
  public readonly format: TextFamilyFormat;
  public readonly capabilities: DocumentCapabilities;
  public readonly permissions: DocumentPermissions;
  public readonly editor: DocumentEditor | null;
  public readonly exporter: DocumentExporter;

  private readonly pdfConverter?: TextToPdfConverter;
  private _text: string;
  private _version: FileVersion;
  private _baseVersion: FileVersion;
  private _dirty = false;
  private _closed = false;
  private readonly undoStack: Array<{ text: string; version: FileVersion }> = [];
  private readonly redoStack: Array<{ text: string; version: FileVersion }> = [];

  constructor(params: {
    sessionId: string;
    source: DocumentSource;
    format: TextFamilyFormat;
    text: string;
    version: FileVersion;
    readOnly: boolean;
    pdfConverter?: TextToPdfConverter;
  }) {
    this.sessionId = params.sessionId;
    this.source = params.source;
    this.format = params.format;
    this.capabilities = getCapabilitiesForFormat(params.format);
    this._text = params.text;
    this._version = params.version;
    this._baseVersion = params.version;
    this.pdfConverter = params.pdfConverter;

    this.permissions = {
      ...params.source.permissions,
      canWrite: params.source.permissions.canWrite && !params.readOnly,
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
                `Operation "${op.type}" is not supported on ${session.format.toUpperCase()} documents.`
              );
            }
            let nextText: string;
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
                throw new DocumentError(
                  'CORRUPTED_INPUT',
                  `Invalid replace_range bounds [${op.start}, ${op.end}] for text length ${session._text.length}.`,
                  { recoverable: true }
                );
              }
              nextText = `${session._text.slice(0, op.start)}${op.replacement}${session._text.slice(op.end)}`;
            } else {
              nextText = session._text;
            }

            const encoded = encoder.encode(nextText);
            if (encoded.byteLength > MAX_TEXT_BYTES) {
              throw new DocumentError('RESOURCE_LIMIT_EXCEEDED', 'Document exceeds the 25 MB text limit.');
            }
            session.undoStack.push({ text: session._text, version: session._version });
            session.redoStack.length = 0;
            session._text = nextText;
            session._version = await buildFileVersion(encoded, session._version.revision + 1);
            session._dirty = true;
            return {
              applied: true,
              description: `Applied ${op.type}`,
              version: session._version,
              warnings: [],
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
        const title = options?.title ?? session.source.displayName;
        if (targetFormat === 'pdf') {
          if (!session.pdfConverter) {
            throw new DocumentError(
              'CAPABILITY_UNSUPPORTED',
              'No PDF converter bridge is configured for text documents.'
            );
          }
          reportProgress(options?.onProgress, 0.3, 'Converting text to PDF');
          const plain = session.format === 'html' ? stripHtmlTags(session._text) : session._text;
          const pdf = await session.pdfConverter(title, plain, options?.cancellationToken);
          reportProgress(options?.onProgress, 1, 'Conversion complete');
          return {
            sourceFormat: session.format,
            targetFormat: 'pdf',
            mimeType: FORMAT_MIME_TYPES.pdf,
            bytes: pdf.bytes,
            suggestedFileName: replaceExtension(session.source.displayName, 'pdf'),
            unitCount: pdf.pageCount,
            truncatedUnits: [],
            warnings: session.format === 'html' ? ['Scripts and external styles/images were stripped for offline safety.'] : [],
          };
        }
        if (targetFormat === 'html' && session.format === 'markdown') {
          const out = encoder.encode(markdownToSimpleHtml(session._text, title));
          return {
            sourceFormat: 'markdown',
            targetFormat: 'html',
            mimeType: FORMAT_MIME_TYPES.html,
            bytes: out,
            suggestedFileName: replaceExtension(session.source.displayName, 'html'),
            truncatedUnits: [],
            warnings: [],
          };
        }
        const outText =
          targetFormat === 'txt' && session.format === 'html' ? stripHtmlTags(session._text) : session._text;
        return {
          sourceFormat: session.format,
          targetFormat,
          mimeType: FORMAT_MIME_TYPES[targetFormat],
          bytes: encoder.encode(outText),
          suggestedFileName: replaceExtension(session.source.displayName, targetFormat),
          unitCount: session.unitCount,
          truncatedUnits: [],
          warnings: [],
        };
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
    return this._text.length === 0 ? 0 : this._text.split(/\r?\n/).length;
  }

  private assertOpen(): void {
    if (this._closed) {
      throw new DocumentError('SESSION_CLOSED', `Text session "${this.sessionId}" is closed.`);
    }
  }

  public async preview(request: DocumentPreviewRequest = {}): Promise<DocumentPreviewResult> {
    this.assertOpen();
    request.cancellationToken?.throwIfCancelled();
    const lines = this._text.split(/\r?\n/);
    const start = Math.max(0, Math.min(request.unitIndex ?? 0, Math.max(0, lines.length - 1)));
    const raw = lines.slice(start, start + 40).join('\n');
    const snippet = this.format === 'html' ? stripHtmlTags(raw) : raw;
    return {
      format: this.format,
      title: this.source.displayName,
      unitCount: lines.length,
      unitIndex: start,
      textSnippet: snippet.slice(0, request.maxChars ?? 600),
      metadata: {
        lineCount: lines.length,
        charCount: this._text.length,
        scriptsExecuted: false,
      },
      warnings: this.format === 'html' ? ['HTML preview strips scripts and blocks external resource loads.'] : [],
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
      options.cancellationToken?.throwIfCancelled();
      const hay = options.caseSensitive ? lines[i] : lines[i].toLowerCase();
      let idx = 0;
      while (idx < hay.length && hits.length < maxHits) {
        const found = hay.indexOf(q, idx);
        if (found === -1) break;
        if (options.wholeWords) {
          const before = found === 0 ? '' : lines[i][found - 1];
          const after = found + q.length >= lines[i].length ? '' : lines[i][found + q.length];
          if (/\w/.test(before) || /\w/.test(after)) {
            idx = found + 1;
            continue;
          }
        }
        hits.push({
          unitIndex: i,
          offset: found,
          length: q.length,
          snippet: lines[i].slice(Math.max(0, found - 24), found + q.length + 24),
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
      throw new DocumentError('PERMISSION_DENIED', `Text session "${this.source.displayName}" is read-only.`);
    }
    if (!this._dirty) {
      return {
        status: 'saved_no_changes',
        version: this._version,
        targetUri: this.source.uri,
        warnings: [],
      };
    }
    const bytes = encoder.encode(this._text);
    const result = await saveWithConflictHandling(this.source, bytes, this._baseVersion, options);
    if (result.status === 'saved') {
      this._version = result.version;
      this._baseVersion = result.version;
      this._dirty = false;
      this.undoStack.length = 0;
      this.redoStack.length = 0;
    }
    return result;
  }

  public releaseMemory(): void {
    // Text sessions hold only bounded UTF-8 strings; nothing cached outside editor state.
  }

  public async close(): Promise<void> {
    this._closed = true;
    this.undoStack.length = 0;
    this.redoStack.length = 0;
  }
}

export class TextDocumentAdapter implements DocumentAdapter {
  public readonly adapterId = 'pdfcraft-text-adapter';
  public readonly supportedFormats: readonly DocumentFormat[] = ['txt', 'csv', 'markdown', 'html'];
  private readonly pdfConverter?: TextToPdfConverter;
  private sessionSeq = 1;

  constructor(pdfConverter?: TextToPdfConverter) {
    this.pdfConverter = pdfConverter;
  }

  public detect(bytes: Uint8Array, fileName?: string, mimeType?: string): FormatDetectionResult | null {
    const res = detectDocumentFormat(bytes, fileName, mimeType);
    if (!res) return null;
    return this.supportedFormats.includes(res.format) ? res : null;
  }

  public capabilitiesFor(format: DocumentFormat): DocumentCapabilities {
    if (!this.supportedFormats.includes(format)) {
      throw new DocumentError('UNSUPPORTED_FORMAT', `TextDocumentAdapter does not handle "${format}".`);
    }
    return getCapabilitiesForFormat(format);
  }

  public async open(source: DocumentSource, options: OpenDocumentOptions = {}): Promise<DocumentSession> {
    options.cancellationToken?.throwIfCancelled();
    const bytes = await source.readBytes(options.cancellationToken);
    if (bytes.byteLength > MAX_TEXT_BYTES) {
      throw new DocumentError('RESOURCE_LIMIT_EXCEEDED', `"${source.displayName}" exceeds the 25 MB text limit.`);
    }
    const detection = this.detect(bytes, source.displayName, source.mimeTypeHint);
    if (!detection) {
      throw new DocumentError('UNSUPPORTED_FORMAT', `Cannot identify text format for "${source.displayName}".`);
    }
    const text = decoder.decode(bytes);
    const version = await source.getVersion();
    return new TextDocumentSession({
      sessionId: `text-session-${this.sessionSeq++}`,
      source,
      format: detection.format as TextFamilyFormat,
      text,
      version,
      readOnly: options.readOnly ?? false,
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
