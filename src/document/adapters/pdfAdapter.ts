import { getCapabilitiesForFormat } from '../capabilities.ts';
import {
  FORMAT_MIME_TYPES,
  buildFileVersion,
  detectDocumentFormat,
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
  type TempFileManager,
} from '../types.ts';

export interface PdfBridgeOpenInfo {
  readonly handleId: number;
  readonly pageCount: number;
  readonly title: string;
  readonly encrypted: boolean;
  readonly allowsPrinting: boolean;
  readonly allowsCopying: boolean;
  readonly allowsAnnotations: boolean;
}

/**
 * Abstract PDF engine contract.
 * - On **Android**, implemented by `core:bridge` wrapping Rust `MobileSession` (UniFFI).
 * - On **Web**, implemented by `webPdfBridge.ts` wrapping `src/lib/pdfEngine.ts`.
 * - In **Unit/Integration Tests**, implemented by a deterministic fake/in-memory bridge.
 */
export interface PdfEngineBridge {
  readonly engineName: string;
  open(bytes: Uint8Array, password?: string, token?: CancellationToken): Promise<PdfBridgeOpenInfo>;
  extractPageText(handleId: number, pageIndex: number, token?: CancellationToken): Promise<string>;
  search(
    handleId: number,
    query: string,
    options?: DocumentSearchOptions
  ): Promise<DocumentSearchHit[]>;
  applyEdit(
    handleId: number,
    operation: DocumentEditOperation,
    token?: CancellationToken
  ): Promise<{ bytes: Uint8Array; pageCount: number; description: string }>;
  save(handleId: number, token?: CancellationToken): Promise<Uint8Array>;
  releaseMemory(handleId: number): void;
  close(handleId: number): Promise<void>;
}

/**
 * Guard helper mirroring Rust `catch_unwind` — converts unexpected native throws
 * into recoverable `DocumentError('ENGINE_PANIC', ...)` unless already typed.
 */
async function guardBridgeCall<T>(fn: () => Promise<T>): Promise<T> {
  try {
    return await fn();
  } catch (err) {
    if (err instanceof DocumentError) throw err;
    throw new DocumentError(
      'ENGINE_PANIC',
      'The PDF engine failed unexpectedly while processing this document.',
      { detail: err instanceof Error ? err.message : String(err), cause: err }
    );
  }
}

class PdfDocumentSession implements DocumentSession {
  public readonly sessionId: string;
  public readonly source: DocumentSource;
  public readonly format: DocumentFormat = 'pdf';
  public readonly capabilities: DocumentCapabilities = getCapabilitiesForFormat('pdf');
  public readonly permissions: DocumentPermissions;
  public readonly editor: DocumentEditor | null;
  public readonly exporter: DocumentExporter;

  private readonly bridge: PdfEngineBridge;
  private readonly handleId: number;
  private readonly tempFiles?: TempFileManager;
  private readonly title: string;
  private readonly encrypted: boolean;
  private _version: FileVersion;
  private _baseVersion: FileVersion;
  private _bytes: Uint8Array;
  private _pageCount: number;
  private _dirty = false;
  private _closed = false;

  private readonly undoStack: Array<{ bytes: Uint8Array; pageCount: number; version: FileVersion }> = [];
  private readonly redoStack: Array<{ bytes: Uint8Array; pageCount: number; version: FileVersion }> = [];
  private readonly maxUndoDepth = 15;
  private readonly maxUndoBytes = 32 * 1024 * 1024; // 32 MiB byte budget
  private undoBytesTotal = 0;

  private pushUndo(snapshot: { bytes: Uint8Array; pageCount: number; version: FileVersion }): void {
    // Always keep at least one snapshot only if it fits within twice the per-stack budget.
    if (snapshot.bytes.byteLength > this.maxUndoBytes) {
      this.undoStack.length = 0;
      this.undoBytesTotal = 0;
      return;
    }
    this.undoStack.push(snapshot);
    this.undoBytesTotal += snapshot.bytes.byteLength;
    while (
      this.undoStack.length > this.maxUndoDepth ||
      this.undoBytesTotal > this.maxUndoBytes
    ) {
      const dropped = this.undoStack.shift();
      if (dropped) {
        this.undoBytesTotal = Math.max(0, this.undoBytesTotal - dropped.bytes.byteLength);
      }
    }
  }

  constructor(params: {
    sessionId: string;
    source: DocumentSource;
    bridge: PdfEngineBridge;
    info: PdfBridgeOpenInfo;
    bytes: Uint8Array;
    version: FileVersion;
    readOnly: boolean;
    tempFiles?: TempFileManager;
  }) {
    this.sessionId = params.sessionId;
    this.source = params.source;
    this.bridge = params.bridge;
    this.handleId = params.info.handleId;
    this.title = params.info.title || params.source.displayName;
    this.encrypted = params.info.encrypted;
    this._bytes = params.bytes.slice();
    this._pageCount = params.info.pageCount;
    this._version = params.version;
    this._baseVersion = params.version;
    this.tempFiles = params.tempFiles;

    this.permissions = {
      canRead: params.source.permissions.canRead,
      canWrite: params.source.permissions.canWrite && !params.readOnly,
      canDelete: params.source.permissions.canDelete && !params.readOnly,
      canPrint: params.source.permissions.canPrint && params.info.allowsPrinting,
      canCopy: params.source.permissions.canCopy && params.info.allowsCopying,
      canModifyAnnotations: params.source.permissions.canModifyAnnotations && params.info.allowsAnnotations && !params.readOnly,
      isUserOwned: params.source.permissions.isUserOwned,
    };

    const session = this;
    this.editor = this.permissions.canWrite || this.permissions.canModifyAnnotations
      ? {
          get canUndo() {
            return session.undoStack.length > 0;
          },
          get canRedo() {
            return session.redoStack.length > 0;
          },
          canApply(op: DocumentEditOperation): boolean {
            if (session._closed) return false;
            if (op.type === 'add_comment' || op.type === 'add_highlight') {
              return session.permissions.canModifyAnnotations;
            }
            if (op.type === 'rotate_page' || op.type === 'delete_page') {
              return session.permissions.canWrite;
            }
            return false;
          },
          async apply(op: DocumentEditOperation, token?: CancellationToken): Promise<EditOutcome> {
            session.assertOpen();
            token?.throwIfCancelled();
            if (!this.canApply(op)) {
              throw new DocumentError(
                'CAPABILITY_UNSUPPORTED',
                `Edit operation "${op.type}" is not permitted or unsupported on this PDF session.`
              );
            }
            const prevSnapshot = {
              bytes: session._bytes.slice(),
              pageCount: session._pageCount,
              version: session._version,
            };
            const res = await guardBridgeCall(() => session.bridge.applyEdit(session.handleId, op, token));
            session.pushUndo(prevSnapshot);
            session.redoStack.length = 0;
            session._bytes = res.bytes.slice();
            session._pageCount = res.pageCount;
            session._version = await buildFileVersion(session._bytes, session._version.revision + 1);
            session._dirty = true;
            return {
              applied: true,
              description: res.description,
              version: session._version,
              warnings: [],
            };
          },
          async undo(): Promise<boolean> {
            session.assertOpen();
            const prev = session.undoStack.pop();
            if (!prev) return false;
            session.undoBytesTotal = Math.max(0, session.undoBytesTotal - prev.bytes.byteLength);
            if (session.redoStack.length >= session.maxUndoDepth) {
              session.redoStack.shift();
            }
            session.redoStack.push({
              bytes: session._bytes.slice(),
              pageCount: session._pageCount,
              version: session._version,
            });
            session._bytes = prev.bytes;
            session._pageCount = prev.pageCount;
            session._version = prev.version;
            session._dirty = session.undoStack.length > 0;
            return true;
          },
          async redo(): Promise<boolean> {
            session.assertOpen();
            const next = session.redoStack.pop();
            if (!next) return false;
            session.pushUndo({
              bytes: session._bytes.slice(),
              pageCount: session._pageCount,
              version: session._version,
            });
            session._bytes = next.bytes;
            session._pageCount = next.pageCount;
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
        if (targetFormat !== 'pdf') {
          throw new DocumentError(
            'CAPABILITY_UNSUPPORTED',
            `PDF bridge "${session.bridge.engineName}" does not support exporting to "${targetFormat}".`
          );
        }
        reportProgress(options?.onProgress, 0.4, 'Serializing PDF');
        const outBytes = await guardBridgeCall(() =>
          session.bridge.save(session.handleId, options?.cancellationToken)
        );
        reportProgress(options?.onProgress, 1, 'Export complete');
        return {
          sourceFormat: 'pdf',
          targetFormat: 'pdf',
          mimeType: FORMAT_MIME_TYPES.pdf,
          bytes: outBytes,
          suggestedFileName: session.source.displayName,
          unitCount: session._pageCount,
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
    return this._pageCount;
  }

  private assertOpen(): void {
    if (this._closed) {
      throw new DocumentError('SESSION_CLOSED', `PDF session "${this.sessionId}" is already closed.`);
    }
  }

  public async preview(request: DocumentPreviewRequest = {}): Promise<DocumentPreviewResult> {
    this.assertOpen();
    request.cancellationToken?.throwIfCancelled();
    const pageIndex = Math.max(0, Math.min(request.unitIndex ?? 0, Math.max(0, this._pageCount - 1)));
    const text = this._pageCount > 0
      ? await guardBridgeCall(() => this.bridge.extractPageText(this.handleId, pageIndex, request.cancellationToken))
      : '';
    const maxChars = request.maxChars ?? 600;
    return {
      format: 'pdf',
      title: this.title,
      unitCount: this._pageCount,
      unitIndex: pageIndex,
      textSnippet: text.slice(0, maxChars),
      metadata: {
        engine: this.bridge.engineName,
        encrypted: this.encrypted,
        allowsPrinting: this.permissions.canPrint,
        allowsCopying: this.permissions.canCopy,
      },
      warnings: [],
    };
  }

  public async search(query: string, options: DocumentSearchOptions = {}): Promise<DocumentSearchHit[]> {
    this.assertOpen();
    options.cancellationToken?.throwIfCancelled();
    if (!query.trim()) return [];
    const hits = await guardBridgeCall(() => this.bridge.search(this.handleId, query, options));
    return options.maxHits ? hits.slice(0, options.maxHits) : hits;
  }

  public async save(options: DocumentSaveOptions = {}): Promise<DocumentSaveResult> {
    this.assertOpen();
    options.cancellationToken?.throwIfCancelled();
    if (!this.permissions.canWrite && !this.permissions.canModifyAnnotations) {
      throw new DocumentError('PERMISSION_DENIED', `PDF session "${this.source.displayName}" is read-only.`);
    }
    if (!this._dirty) {
      return {
        status: 'saved_no_changes',
        version: this._version,
        targetUri: this.source.uri,
        warnings: [],
      };
    }
    const bytes = await guardBridgeCall(() => this.bridge.save(this.handleId, options.cancellationToken));
    const result = await saveWithConflictHandling(this.source, bytes, this._baseVersion, options);
    if (result.status === 'saved') {
      this._version = result.version;
      this._baseVersion = result.version;
      this._bytes = bytes.slice();
      this._dirty = false;
      this.undoStack.length = 0;
      this.redoStack.length = 0;
      this.undoBytesTotal = 0;
    }
    return result;
  }

  public getUndoDepth(): number {
    return this.undoStack.length;
  }

  public getRetainedUndoBytes(): number {
    return this.undoBytesTotal;
  }

  public releaseMemory(): void {
    if (!this._closed) {
      this.redoStack.length = 0;
      while (this.undoStack.length > 3) {
        const dropped = this.undoStack.shift();
        if (dropped) {
          this.undoBytesTotal = Math.max(0, this.undoBytesTotal - dropped.bytes.byteLength);
        }
      }
      this.bridge.releaseMemory(this.handleId);
    }
  }

  public async close(): Promise<void> {
    if (this._closed) return;
    this._closed = true;
    this.undoStack.length = 0;
    this.redoStack.length = 0;
    this.undoBytesTotal = 0;
    this._bytes = new Uint8Array(0);
    this.tempFiles?.releaseAllForSession(this.sessionId);
    await guardBridgeCall(() => this.bridge.close(this.handleId));
  }
}

export class PdfDocumentAdapter implements DocumentAdapter {
  public readonly adapterId = 'pdfcraft-pdf-adapter';
  public readonly supportedFormats: readonly DocumentFormat[] = ['pdf'];
  private readonly bridge: PdfEngineBridge;
  private sessionSeq = 1;

  constructor(bridge: PdfEngineBridge) {
    this.bridge = bridge;
  }

  public detect(bytes: Uint8Array, fileName?: string, mimeType?: string): FormatDetectionResult | null {
    const res = detectDocumentFormat(bytes, fileName, mimeType);
    return res?.format === 'pdf' ? res : null;
  }

  public capabilitiesFor(format: DocumentFormat): DocumentCapabilities {
    if (format !== 'pdf') {
      throw new DocumentError('UNSUPPORTED_FORMAT', `PdfDocumentAdapter does not handle "${format}".`);
    }
    return getCapabilitiesForFormat('pdf');
  }

  public async open(source: DocumentSource, options: OpenDocumentOptions = {}): Promise<DocumentSession> {
    options.cancellationToken?.throwIfCancelled();
    if (!source.permissions.canRead) {
      throw new DocumentError('PERMISSION_DENIED', `Cannot read "${source.displayName}".`);
    }
    reportProgress(options.onProgress, 0.2, 'Reading PDF bytes');
    const bytes = await source.readBytes(options.cancellationToken);
    const detection = this.detect(bytes, source.displayName, source.mimeTypeHint);
    if (!detection) {
      throw new DocumentError('CORRUPTED_INPUT', `"${source.displayName}" is not a valid PDF document.`);
    }

    const sessionId = `pdf-session-${this.sessionSeq++}`;
    let tempEntryId: string | undefined;
    if (detection.maybeEncrypted && options.password && options.tempFiles) {
      // Track sensitive temporary copy if the platform needs an unlocked staging file.
      const tmp = options.tempFiles.create({
        sessionId,
        prefix: 'unlocked-pdf',
        extension: 'pdf',
        mimeType: FORMAT_MIME_TYPES.pdf,
        bytes,
        sensitive: true,
      });
      tempEntryId = tmp.id;
    }

    try {
      reportProgress(options.onProgress, 0.6, `Opening via ${this.bridge.engineName}`);
      const info = await guardBridgeCall(() =>
        this.bridge.open(bytes, options.password, options.cancellationToken)
      );
      const version = await source.getVersion();
      reportProgress(options.onProgress, 1, 'Ready');
      return new PdfDocumentSession({
        sessionId,
        source,
        bridge: this.bridge,
        info,
        bytes,
        version,
        readOnly: options.readOnly ?? false,
        tempFiles: options.tempFiles,
      });
    } catch (err) {
      if (tempEntryId && options.tempFiles) {
        options.tempFiles.release(tempEntryId);
      }
      throw err;
    }
  }

  public async convert(request: ConversionRequest): Promise<ConversionResult> {
    throw new DocumentError(
      'CAPABILITY_UNSUPPORTED',
      `PDF adapter does not convert PDF to "${request.targetFormat}" in this baseline build.`
    );
  }
}
